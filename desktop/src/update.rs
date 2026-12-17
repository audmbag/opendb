//! The updates of the app: the latest release is downloaded while the app runs, then installed when it ends, so that
//! the next start is the new version and no work is cut short.

use std::sync::Mutex;

use tauri::{AppHandle, Manager as _};
use tauri_plugin_updater::{Update, UpdaterExt as _};

struct Pending(Mutex<Option<(Update, Vec<u8>)>>);

/// Download the latest version in the background, when there is one.
pub fn prepare(app: &AppHandle) {
    if tauri::is_dev() {
        return;
    }

    let app = app.clone();

    tauri::async_runtime::spawn(async move {
        let Ok(updater) = app.updater() else {
            return;
        };
        let Ok(Some(update)) = updater.check().await else {
            return;
        };
        let Ok(bytes) = update.download(|_, _| {}, || {}).await else {
            return;
        };

        app.manage(Pending(Mutex::new(Some((update, bytes)))));
    });
}

/// Install the version downloaded while the app ran, if any. On Windows, the installer takes over and the app ends.
pub fn install(app: &AppHandle) {
    let Some(pending) = app.try_state::<Pending>() else {
        return;
    };
    let pending = pending.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();

    if let Some((update, bytes)) = pending {
        let _ = update.install(bytes);
    }
}
