//! The window of the app: the page that waits for the server, then the server itself. What leaves it, a link to
//! another site or a file to download, goes where a browser would put it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager as _, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "main";

/// Whether the page that waits for the server has loaded: a script run before would be lost.
static SPLASH_LOADED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

pub fn open(app: &AppHandle, origin: Url) -> tauri::Result<WebviewWindow> {
    let inside = origin.clone();
    let downloads: Arc<Mutex<HashMap<Url, PathBuf>>> = Arc::default();

    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title("opendb")
        .inner_size(1280.0, 820.0)
        .min_inner_size(800.0, 560.0)
        .center()
        // The pages drag columns and drop files themselves.
        .disable_drag_drop_handler()
        .on_page_load(move |_, payload| {
            if payload.event() == PageLoadEvent::Finished && !is_server(payload.url(), &origin) {
                let (loaded, changed) = &SPLASH_LOADED;
                *loaded.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
                changed.notify_all();
            }
        })
        .on_navigation(move |url| {
            if is_server(url, &inside) || is_inside_the_app(url) {
                return true;
            }

            open_outside(url);
            false
        })
        .on_new_window(|url, _| {
            open_outside(&url);
            NewWindowResponse::Deny
        })
        .on_download(move |webview, event| {
            let mut downloads = downloads.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

            match event {
                DownloadEvent::Requested { url, destination } => {
                    let Ok(folder) = webview.path().download_dir() else {
                        return true;
                    };
                    let name = destination
                        .file_name()
                        .map_or_else(|| "download".into(), |name| name.to_os_string());
                    *destination = available_path(&folder, Path::new(&name));
                    downloads.insert(url, destination.clone());
                }
                DownloadEvent::Finished { url, path, success } => {
                    let path = downloads.remove(&url).or(path);
                    if success && let Some(path) = path {
                        let _ = tauri_plugin_opener::reveal_item_in_dir(path);
                    }
                }
                _ => {}
            }

            true
        })
        .build()
}

/// Wait, for a few seconds at most, for the page that waits for the server to load.
pub fn wait_for_splash() {
    let (loaded, changed) = &SPLASH_LOADED;
    let loaded = loaded.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = changed.wait_timeout_while(loaded, Duration::from_secs(5), |loaded| !*loaded);
}

fn is_server(url: &Url, origin: &Url) -> bool {
    url.origin() == origin.origin()
}

/// The page that waits for the server, which Tauri serves itself, and the pages a script makes, such as a download.
fn is_inside_the_app(url: &Url) -> bool {
    matches!(url.scheme(), "tauri" | "about" | "blob" | "data")
        || (url.scheme() == "http" && url.host_str() == Some("tauri.localhost"))
}

/// Open a link to another site in the browser, and a link to write an email in the mail app.
fn open_outside(url: &Url) {
    if matches!(url.scheme(), "http" | "https" | "mailto") {
        let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
    }
}

/// The path of the file in the folder, numbered as browsers do when a file of the same name is already there.
fn available_path(folder: &Path, name: &Path) -> PathBuf {
    let path = folder.join(name);
    if !path.exists() {
        return path;
    }

    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let extension = name
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();

    (1..)
        .map(|number| folder.join(format!("{stem} ({number}){extension}")))
        .find(|path| !path.exists())
        .expect("a free name exists")
}
