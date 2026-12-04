//! The clonings under way, that the page follows each second and may cancel.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::container::singleton;
use serde::Serialize;

/// A cloning whose page stopped asking for its progress was left: it stops.
const ABANDONED_AFTER: Duration = Duration::from_secs(150);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Preparing,
    Schema,
    Tables,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressState {
    pub phase: Phase,
    pub table: Option<String>,
    pub table_position: usize,
    pub table_count: usize,
    pub table_rows: u64,
    pub table_expected_rows: Option<i64>,
    pub cancelling: bool,
}

pub struct CloningProgress {
    state: Mutex<ProgressState>,
    cancelled: AtomicBool,
    polled_at: Mutex<Instant>,
}

impl CloningProgress {
    fn new() -> Self {
        Self {
            state: Mutex::new(ProgressState {
                phase: Phase::Preparing,
                table: None,
                table_position: 0,
                table_count: 0,
                table_rows: 0,
                table_expected_rows: None,
                cancelling: false,
            }),
            cancelled: AtomicBool::new(false),
            polled_at: Mutex::new(Instant::now()),
        }
    }

    /// A progress that nobody follows, for a cloning run outside of a page.
    pub fn detached() -> Self {
        Self::new()
    }

    fn update(&self, change: impl FnOnce(&mut ProgressState)) {
        if let Ok(mut state) = self.state.lock() {
            change(&mut state);
        }
    }

    pub fn phase_started(&self, phase: Phase) {
        self.update(|state| state.phase = phase);
    }

    pub fn table_started(&self, table: &str, position: usize, count: usize, expected_rows: Option<i64>) {
        self.update(|state| {
            state.phase = Phase::Tables;
            state.table = Some(table.to_owned());
            state.table_position = position;
            state.table_count = count;
            state.table_rows = 0;
            state.table_expected_rows = expected_rows;
        });
    }

    pub fn rows_copied(&self, rows: u64) {
        self.update(|state| state.table_rows = rows);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.update(|state| state.cancelling = true);
    }

    /// Whether the cloning must stop: cancelled, or its page gone.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
            || self
                .polled_at
                .lock()
                .is_ok_and(|polled_at| polled_at.elapsed() > ABANDONED_AFTER)
    }

    fn poll(&self) -> Option<ProgressState> {
        if let Ok(mut polled_at) = self.polled_at.lock() {
            *polled_at = Instant::now();
        }

        self.state.lock().ok().map(|state| state.clone())
    }
}

#[derive(Default)]
pub struct Clonings {
    running: Mutex<HashMap<String, Arc<CloningProgress>>>,
}

#[singleton]
async fn clonings() -> laravel::Result<Clonings> {
    Ok(Clonings::default())
}

impl Clonings {
    /// Follow a new cloning under the id the page chose; it is forgotten when the guard is dropped.
    pub fn start(&self, id: &str) -> Running<'_> {
        let progress = Arc::new(CloningProgress::new());

        if let Ok(mut running) = self.running.lock() {
            running.insert(id.to_owned(), Arc::clone(&progress));
        }

        Running {
            clonings: self,
            id: id.to_owned(),
            progress,
        }
    }

    pub fn poll(&self, id: &str) -> Option<ProgressState> {
        self.find(id)?.poll()
    }

    pub fn cancel(&self, id: &str) {
        if let Some(progress) = self.find(id) {
            progress.cancel();
        }
    }

    fn find(&self, id: &str) -> Option<Arc<CloningProgress>> {
        self.running.lock().ok()?.get(id).cloned()
    }
}

/// A cloning under way, forgotten once it ends, however it ends.
pub struct Running<'a> {
    clonings: &'a Clonings,
    id: String,
    pub progress: Arc<CloningProgress>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Ok(mut running) = self.clonings.running.lock() {
            running.remove(&self.id);
        }
    }
}
