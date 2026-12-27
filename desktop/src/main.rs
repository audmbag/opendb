//! opendb as a desktop app: a window on the server of opendb, which the app starts on this computer and stops with it.
//! Started with a command, the app is opendb itself: it runs its migrations so, and the clients of its MCP server
//! start it with `mcp:serve`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod server;
mod update;
mod window;

use std::process::ExitCode;

use app::installation::{Alignment, Installation, launch, maintenance};
use tauri::{Manager as _, RunEvent};
use tauri_plugin_window_state::StateFlags;

use crate::server::Server;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let context = tauri::generate_context!();
    let installation = installation(&context);

    if !arguments.is_empty() {
        return launch(&arguments, installation);
    }

    let server = Server::new(installation.clone());
    let at_exit = installation.clone();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window(window::LABEL) {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        // Its script would send the links that open a new window through IPC, which the pages of the server may not
        // use: the window sends them to the browser itself.
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        // The window never has the bar of the system on Linux and Windows: an older state must not bring it back. It
        // shows itself, once it is ready.
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(StateFlags::all() - StateFlags::DECORATIONS - StateFlags::VISIBLE)
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            window::trust(app.handle(), &server.origin())?;
            let window = window::open(app.handle(), server.origin())?;
            app.manage(server);

            // The app runs the version of the computer, which the command `opendb` shares, or none.
            if let Some(installation) = &installation {
                match installation.alignment() {
                    Alignment::MoveTo(version) => {
                        update::move_to(app.handle(), window, version);
                        return Ok(());
                    }
                    Alignment::Newer => installation.set_target(&installation.version, false)?,
                    Alignment::Aligned => {}
                }

                bring_command_along(installation.clone());

                let handle = app.handle().clone();
                let watched = window.clone();
                installation.watch_target(move |version| update::move_to(&handle, watched, version));
            }

            app.state::<Server>().start(window);
            update::prepare(app.handle(), installation.as_ref());
            update::forget_installers(app.handle());

            Ok(())
        })
        .build(context);

    let app = match app {
        Ok(app) => app,
        Err(error) => {
            eprintln!("{error}");

            return ExitCode::FAILURE;
        }
    };

    let code = app.run_return(move |app, event| {
        if let RunEvent::Exit = event {
            app.state::<Server>().stop();
            update::install(app, at_exit.as_ref());
        }
    });

    if code == update::START_AGAIN {
        update::start_again();

        return ExitCode::SUCCESS;
    }

    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Bring the command `opendb`, when it is installed, to the version of the app, in the background: an MCP client that
/// starts it then finds it ready.
fn bring_command_along(installation: Installation) {
    std::thread::spawn(move || {
        if let Some(directory) = installation.command_to_align(&installation.version) {
            let _ = maintenance::install_version(&installation, &directory, &installation.version, true);
        }
    });
}

/// The installation of the app, whose installers keep its resources apart from its binary. A development build runs
/// from the sources, as `cargo run` does.
fn installation(context: &tauri::Context) -> Option<Installation> {
    if tauri::is_dev() {
        return None;
    }

    let resources = tauri::utils::platform::resource_dir(context.package_info(), &tauri::Env::default()).ok()?;

    Installation::of_desktop(resources)
}
