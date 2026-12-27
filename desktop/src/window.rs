//! The window of the app: the page that waits for the server, then the server itself. A link to another site opens in
//! the browser, and a downloaded file is saved where the person chooses.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use app::installation::outside_appimage;
use app::lang::Locale;
use tauri::ipc::CapabilityBuilder;
use tauri::webview::{Color, DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{
    AppHandle, Manager as _, PhysicalPosition, PhysicalSize, Runtime, Theme, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, Window,
};
use tauri_plugin_dialog::DialogExt as _;

pub const LABEL: &str = "main";

/// The menu the WebView shows on a right click is the one of a browser, such as reload or go back: it is kept only to
/// copy and paste, in a field or on a selected text. A menu of the page itself prevents it already.
const WITHOUT_PAGE_MENU: &str = r#"
addEventListener('contextmenu', (event) => {
    const field = event.target instanceof Element
        && event.target.closest('input, textarea, [contenteditable]:not([contenteditable="false"])');

    if (!field && !getSelection()?.toString()) {
        event.preventDefault();
    }
});
"#;

/// Whether the page that waits for the server has loaded: a script run before would be lost.
static SPLASH_LOADED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// The address of the page that waits for the server, which the window goes back to while the app updates itself. It
/// is read once the page has loaded: until then, the WebView of Windows says `about:blank`.
static SPLASH: OnceLock<Url> = OnceLock::new();

/// The background of the page that waits for the server, in a light theme and in a dark one.
const LIGHT: Color = Color(255, 255, 255, 255);
const DARK: Color = Color(10, 10, 10, 255);

pub fn open(app: &AppHandle, origin: Url) -> tauri::Result<WebviewWindow> {
    let inside = origin.clone();
    let downloads: Arc<Mutex<HashMap<Url, PathBuf>>> = Arc::default();

    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title("opendb")
        .inner_size(1280.0, 820.0)
        // Half of a screen of 1366 pixels enlarged to 125 %, where Windows docks the window.
        .min_inner_size(500.0, 400.0)
        .prevent_overflow()
        .center()
        // Shown once it has its place and its color: the WebView is white until its first page.
        .visible(false);
    // The pages draw the bar of the window and its buttons. On macOS, the buttons of the system stay, in a bar of
    // the color of the page.
    #[cfg(target_os = "macos")]
    let window = window
        .title_bar_style(tauri::TitleBarStyle::Transparent)
        .hidden_title(true);
    #[cfg(not(target_os = "macos"))]
    let window = window.decorations(false);
    // In development, the menu leads to the inspector.
    let window = if cfg!(debug_assertions) {
        window
    } else {
        window.initialization_script(WITHOUT_PAGE_MENU)
    };

    let window = window
        // The pages drag columns and drop files themselves.
        .disable_drag_drop_handler()
        .zoom_hotkeys_enabled(true)
        .on_page_load(move |_, payload| {
            if payload.event() == PageLoadEvent::Finished
                && !is_server(payload.url(), &origin)
                && payload.url().scheme() != "about"
            {
                let _ = SPLASH.set(payload.url().clone());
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
                    let name = unnumbered(destination);
                    let Ok(folder) = waiting_folder() else {
                        return false;
                    };
                    *destination = folder.join(&name);
                    downloads.insert(url, destination.clone());
                }
                DownloadEvent::Finished { url, path, success } => {
                    let Some(file) = downloads.remove(&url).or(path) else {
                        return true;
                    };
                    if success {
                        ask_where_to_save(&webview.window(), file);
                    } else {
                        forget(&file);
                    }
                }
                _ => {}
            }

            true
        })
        .build()?;

    let _ = keep_on_screen(&window);
    let background = match window.theme() {
        Ok(Theme::Dark) => DARK,
        _ => LIGHT,
    };
    let _ = window.set_background_color(Some(background));
    window.show()?;
    let _ = window.set_focus();

    Ok(window)
}

/// Bring a window restored larger than the screen back inside it, clear of the taskbar: the screen may have changed
/// since, or its scale.
fn keep_on_screen(window: &WebviewWindow) -> tauri::Result<()> {
    if window.is_maximized()? || window.is_fullscreen()? {
        return Ok(());
    }

    let Some(monitor) = window.current_monitor()? else {
        return Ok(());
    };
    let area = monitor.work_area();
    let size = window.inner_size()?;
    let width = size.width.min(area.size.width);
    let height = size.height.min(area.size.height);

    if (width, height) == (size.width, size.height) {
        return Ok(());
    }

    window.set_size(PhysicalSize::new(width, height))?;
    window.set_position(PhysicalPosition::new(
        area.position.x + (area.size.width - width).cast_signed() / 2,
        area.position.y + (area.size.height - height).cast_signed() / 2,
    ))
}

/// Let the pages of the server ask the app for what only it can do: the dialogs of the system to choose a file or a
/// folder, showing a file in its folder, the zoom of the page and the bar of the window. Nothing else, and no other
/// site. The page that waits for the server only has the bar of the window.
pub fn trust(app: &AppHandle, origin: &Url) -> tauri::Result<()> {
    app.add_capability(with_window_bar(CapabilityBuilder::new("splash").local(true)))?;

    app.add_capability(
        with_window_bar(CapabilityBuilder::new("server").remote(origin.origin().ascii_serialization()))
            .permission("dialog:allow-open")
            .permission("opener:allow-reveal-item-in-dir")
            .permission("core:webview:allow-set-webview-zoom"),
    )
}

/// What the bar a page draws for the window may do: move it, reduce, enlarge or close it, follow its size, and give it
/// the color of the page behind the buttons of macOS.
fn with_window_bar(capability: CapabilityBuilder) -> CapabilityBuilder {
    [
        "core:window:allow-start-dragging",
        "core:window:allow-internal-toggle-maximize",
        "core:window:allow-minimize",
        "core:window:allow-toggle-maximize",
        "core:window:allow-is-maximized",
        "core:window:allow-close",
        "core:window:allow-set-background-color",
        "core:event:allow-listen",
        "core:event:allow-unlisten",
    ]
    .into_iter()
    .fold(capability.window(LABEL), CapabilityBuilder::permission)
}

/// Say on the page that waits for the server what the app does meanwhile, going back to it if need be.
pub fn show_status(window: &WebviewWindow, message: &str) {
    back_to_splash(window);
    let _ = window.eval(format!("window.showStatus({})", serde_json::Value::from(message)));
}

/// Show why opendb could not start, in place of the page that waits for it.
pub fn show_failure(window: &WebviewWindow, message: &str, details: &str) {
    back_to_splash(window);
    let _ = window.eval(format!(
        "window.showFailure({}, {})",
        serde_json::Value::from(message),
        serde_json::Value::from(details)
    ));
}

fn back_to_splash(window: &WebviewWindow) {
    if let Some(splash) = SPLASH.get()
        && window.url().is_ok_and(|url| url != *splash)
    {
        *SPLASH_LOADED.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = false;
        let _ = window.navigate(splash.clone());
    }

    wait_for_splash();
}

/// Wait, for a few seconds at most, for the page that waits for the server to load.
fn wait_for_splash() {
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

/// Open a link to another site in the browser, and a link to write an email in the mail app. From the AppImage, the
/// browser must not inherit the libraries of the app.
fn open_outside(url: &Url) {
    if !matches!(url.scheme(), "http" | "https" | "mailto") {
        return;
    }

    if cfg!(target_os = "linux") && std::env::var_os("APPIMAGE").is_some() {
        if let Ok(mut opener) = outside_appimage(Command::new("xdg-open").arg(url.as_str())).spawn() {
            std::thread::spawn(move || opener.wait());
        }
    } else {
        let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
    }
}

/// The name the page gave the file. The WebView numbers it, as `name (1).zip`, when a file of that name is already in
/// the folder it meant to save it in; the dialog asks itself before it replaces a file.
fn unnumbered(destination: &Path) -> OsString {
    let Some(name) = destination.file_name() else {
        return "download".into();
    };
    let text = name.to_string_lossy();
    let (stem, extension) = text
        .rfind('.')
        .filter(|&dot| dot > 0)
        .map_or((&*text, ""), |dot| text.split_at(dot));

    let original = stem
        .strip_suffix(')')
        .and_then(|stem| stem.rsplit_once(" ("))
        .filter(|(_, number)| !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit()))
        .map(|(original, _)| format!("{original}{extension}"));

    match original {
        Some(original) if destination.with_file_name(&original).exists() => original.into(),
        _ => name.to_os_string(),
    }
}

/// A folder of its own for a file being downloaded, so that two files of the same name never meet before the person
/// says where to save them.
fn waiting_folder() -> std::io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let folder = std::env::temp_dir().join("opendb-downloads").join(format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&folder)?;

    Ok(folder)
}

/// Ask where to save a downloaded file, from the folder of downloads and under its name, then move it there.
fn ask_where_to_save<R: Runtime>(window: &Window<R>, file: PathBuf) {
    let mut dialog = window
        .dialog()
        .file()
        .set_parent(window)
        .set_title(Locale::of_system().message("desktop.save_as", &[]));
    if let Some(name) = file.file_name() {
        dialog = dialog.set_file_name(name.to_string_lossy());
    }
    if let Ok(folder) = window.path().download_dir() {
        dialog = dialog.set_directory(folder);
    }

    dialog.save_file(move |chosen| {
        if let Some(target) = chosen.and_then(|chosen| chosen.into_path().ok()) {
            // A rename cannot cross file systems, as from a temporary folder in memory to the home folder.
            if fs::rename(&file, &target).is_err() {
                let _ = fs::copy(&file, &target);
            }
        }
        forget(&file);
    });
}

/// Remove a downloaded file that is no longer needed, with the folder it waited in.
fn forget(file: &Path) {
    let _ = fs::remove_file(file);
    if let Some(folder) = file.parent() {
        let _ = fs::remove_dir(folder);
    }
}
