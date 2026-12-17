//! The server of opendb that the window shows: this very binary started with `serve`, in a process of its own, so that
//! it runs as `opendb serve` does. It stops when its standard input closes, which the app does when it ends, and the
//! system when the app crashes.

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead as _, BufReader};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app::installation::{Installation, STOP_WITH_INPUT};
use app::lang::Locale;
use tauri::{Url, WebviewWindow};

/// The lines of its errors the server keeps, to show why it stopped.
const KEPT_LINES: usize = 40;

pub struct Server {
    installation: Option<Installation>,
    port: u16,
    process: Arc<Mutex<Option<Child>>>,
    input: Mutex<Option<ChildStdin>>,
}

impl Server {
    pub fn new(installation: Option<Installation>) -> Self {
        let port = port(installation.as_ref());

        Self {
            installation,
            port,
            process: Arc::new(Mutex::new(None)),
            input: Mutex::new(None),
        }
    }

    pub fn origin(&self) -> Url {
        Url::parse(&format!("http://127.0.0.1:{}/", self.port)).expect("the address of the server is a URL")
    }

    /// Start the server, then show it in the window once it answers, or why it stopped.
    pub fn start(&self, window: WebviewWindow) {
        let locale = Locale::of_system();
        let errors = Arc::new(Mutex::new(VecDeque::new()));
        let mut process = match self.spawn() {
            Ok(process) => process,
            Err(error) => {
                std::thread::spawn(move || show_failure(&window, locale, &error.to_string()));
                return;
            }
        };

        if let Some(stderr) = process.stderr.take() {
            let errors = Arc::clone(&errors);

            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut errors = errors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if errors.len() == KEPT_LINES {
                        errors.pop_front();
                    }
                    errors.push_back(line);
                }
            });
        }

        *self.input.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = process.stdin.take();
        *self.process.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(process);

        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let origin = self.origin();
        let port_file = self.port_file();
        let process = Arc::clone(&self.process);

        std::thread::spawn(move || {
            loop {
                if TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_ok() {
                    if let Some(file) = port_file {
                        let _ = fs::write(file, address.port().to_string());
                    }
                    let _ = window.navigate(origin);
                    return;
                }

                let stopped = process
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_mut()
                    .is_none_or(|child| !matches!(child.try_wait(), Ok(None)));
                if stopped {
                    // The last lines may still be on their way from the pipe.
                    std::thread::sleep(Duration::from_millis(200));
                    let errors = errors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    let details = errors.iter().cloned().collect::<Vec<_>>().join("\n");
                    show_failure(&window, locale, &details);
                    return;
                }

                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }

    /// Stop the server: it ends once its input closes, and is killed if it is still running a few seconds later.
    pub fn stop(&self) {
        drop(
            self.input
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take(),
        );

        let Some(mut process) = self
            .process
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(5);

        while Instant::now() < deadline {
            if !matches!(process.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let _ = process.kill();
        let _ = process.wait();
    }

    fn spawn(&self) -> std::io::Result<Child> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["serve", "--host", "127.0.0.1", "--port", &self.port.to_string()])
            .env(STOP_WITH_INPUT, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        // From the sources, the server reads the `.env` and the database of the repository, as `cargo run` does.
        if self.installation.is_none() {
            command.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;

            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        command.spawn()
    }

    /// The file that keeps the port from one start to the next: the pages keep their preferences per address. It lies
    /// with the data, which the server creates, so that they are created as it does, kept to their owner.
    fn port_file(&self) -> Option<PathBuf> {
        self.installation
            .as_ref()
            .map(|installation| installation.home.join("desktop.port"))
    }
}

/// The port of the last start when it is still free, or a free one.
fn port(installation: Option<&Installation>) -> u16 {
    let remembered = installation
        .and_then(|installation| fs::read_to_string(installation.home.join("desktop.port")).ok())
        .and_then(|port| port.trim().parse::<u16>().ok())
        .filter(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok());

    remembered.unwrap_or_else(|| {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .map_or(8000, |address| address.port())
    })
}

/// Show why the server could not start, in place of the page that waits for it.
fn show_failure(window: &WebviewWindow, locale: Locale, details: &str) {
    crate::window::wait_for_splash();

    let message = locale.message("desktop.server_failed", &[]);
    let script = format!(
        "window.showFailure({}, {})",
        serde_json::Value::from(message),
        serde_json::Value::from(details)
    );

    let _ = window.eval(script);
}
