//! The updates of the app. The latest release is downloaded while the app runs, then installed when it ends, so that
//! the next start is the new version and no work is cut short. The app and the command `opendb` always run the version
//! of the computer: when the command moved it, the app moves to it before showing opendb, then restarts.

use std::sync::Mutex;

use app::installation::{Installation, releases};
use app::lang::Locale;
use tauri::{AppHandle, Manager as _, Url, WebviewWindow};
use tauri_plugin_updater::{Update, UpdaterExt as _};

use crate::server::Server;

struct Pending(Mutex<Option<(Update, Vec<u8>)>>);

/// The code the app ends with when, as an AppImage, it must start its new version itself: see [`start_again`].
pub const START_AGAIN: i32 = i32::MAX - 1;

/// Download the latest version in the background, when there is one, unless a rollback pinned the version of the
/// computer.
pub fn prepare(app: &AppHandle, installation: Option<&Installation>) {
    if tauri::is_dev() || is_pinned(installation) {
        return;
    }

    let app = app.clone();

    tauri::async_runtime::spawn(async move {
        // The person closed the app: the installer of Windows must not open it again.
        let Ok(updater) = app.updater_builder().restart_after_install(false).build() else {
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

/// Remove the installers of the past updates. On Windows, each one stays in the temporary folder, 25 MB at a time: it
/// still runs when the app ends, which cannot remove it then.
pub fn forget_installers(app: &AppHandle) {
    if !cfg!(windows) {
        return;
    }

    let prefix = format!("{}-", app.package_info().name);

    std::thread::spawn(move || {
        for entry in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
            let is_installer = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix(&prefix))
                .is_some_and(|rest| rest.contains("-updater-"));

            if is_installer {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    });
}

/// Install the version downloaded while the app ran, if any, unless a rollback pinned another version meanwhile. On
/// Windows, the installer takes over and the app ends.
pub fn install(app: &AppHandle, installation: Option<&Installation>) {
    let Some(pending) = app.try_state::<Pending>() else {
        return;
    };
    let pending = pending.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();

    if let Some((update, bytes)) = pending
        && !is_pinned(installation)
    {
        let _ = update.install(bytes);
    }
}

/// Move the app to the version of the computer, saying so in the window, then start it again: its server stops first.
/// When the version cannot be installed, the app says why and shows nothing else, for it must not run another one.
pub fn move_to(app: &AppHandle, window: WebviewWindow, version: String) {
    let app = app.clone();

    std::thread::spawn(move || {
        let locale = Locale::of_system();

        if let Some(server) = app.try_state::<Server>() {
            server.stop();
        }
        crate::window::show_status(&window, &locale.message("desktop.moving", &[("version", &version)]));

        match tauri::async_runtime::block_on(install_version(&app, &version)) {
            Ok(()) if std::env::var_os("APPIMAGE").is_some() => app.exit(START_AGAIN),
            Ok(()) => app.restart(),
            Err(error) => crate::window::show_failure(
                &window,
                &locale.message("desktop.move_failed", &[("version", &version)]),
                &error,
            ),
        }
    });
}

/// Start the new version of an AppImage, once the app has ended. The restart of Tauri would hand it the folders and the
/// descriptors of the old one, whose launcher then kept it mounted, with its deleted file, until the app ended.
#[cfg(target_os = "linux")]
pub fn start_again() {
    use std::os::unix::process::CommandExt as _;
    use std::process::Command;

    use app::installation::outside_appimage;

    let Some(appimage) = std::env::var_os("APPIMAGE") else {
        return;
    };
    let mut command = Command::new(appimage);

    // SAFETY: close_range only asks the kernel to close the descriptors on exec, which is safe between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::close_range(3, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC as libc::c_int);
            Ok(())
        });
    }

    let _ = outside_appimage(&mut command).spawn();
}

#[cfg(not(target_os = "linux"))]
pub fn start_again() {}

/// Install a given version of the app, older or newer, from the files its release lists for the updates. On Windows,
/// the installer ends the app and opens the new version.
async fn install_version(app: &AppHandle, version: &str) -> Result<(), String> {
    let endpoint = Url::parse(&format!("{}/download/v{version}/latest.json", releases())).map_err(|e| e.to_string())?;
    let update = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .and_then(|builder| {
            builder
                .version_comparator(|current, release| release.version != current)
                .build()
        })
        .map_err(|error| error.to_string())?
        .check()
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("opendb {version}"))?;

    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|error| error.to_string())
}

fn is_pinned(installation: Option<&Installation>) -> bool {
    installation
        .and_then(Installation::target)
        .is_some_and(|target| target.pinned)
}
