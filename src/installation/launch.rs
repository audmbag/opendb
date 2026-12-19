//! What the binaries of opendb do with their arguments: `opendb` itself, and the desktop app when it is started with a
//! command, as the migrations it runs and the clients of its MCP server start it.

use std::io::Read as _;
use std::net::TcpListener;
use std::process::{Command, ExitCode};

use super::maintenance::{self, Maintenance};
use super::{
    Alignment, DEFAULT_PORT, Installation, MIGRATING, host_argument, is_command_of_opendb, outside_appimage,
    port_argument,
};
use crate::lang::Locale;

/// The variable that makes `opendb serve` stop when its standard input closes: the desktop app starts its server so,
/// and the server ends with it, even when the app crashes. The commands the server starts, such as its migrations,
/// inherit the variable but not the input: they ignore it.
pub const STOP_WITH_INPUT: &str = "OPENDB_STOP_WITH_INPUT";

/// The version an opendb installed before starting itself again: still another one, it stops rather than loop.
const MOVED_TO: &str = "OPENDB_MOVED_TO";

/// The exit code of a command stopped because the version of the computer changed under it.
const VERSION_CHANGED: i32 = 75;

/// Run the command the arguments give, from the installation when there is one, or from the sources.
pub fn launch(arguments: &[String], installation: Option<Installation>) -> ExitCode {
    let locale = Locale::of_system();

    if matches!(arguments.first().map(String::as_str), Some("--version" | "-V")) {
        println!("opendb {}", env!("CARGO_PKG_VERSION"));

        return ExitCode::SUCCESS;
    }

    // Laravel would serve the application: opendb lists its own commands instead, as `opendb serve` starts the server.
    let Some(command) = arguments.iter().find(|argument| !argument.starts_with('-')) else {
        return help();
    };

    if let Some(maintenance) = Maintenance::parse(arguments) {
        return match maintenance {
            Ok(maintenance) => maintenance.run(installation.as_ref(), locale),
            Err(unknown) => fail(unknown.message(locale)),
        };
    }

    if command == "serve" && std::env::var_os(STOP_WITH_INPUT).is_some() {
        stop_with_input();
    }

    let Some(installation) = installation else {
        // An MCP client starts opendb from its own folder: Laravel reads `.env`, and SQLite its relative path, from the
        // folder the application starts in.
        if let Some(base_path) = std::env::var_os("APP_BASE_PATH").filter(|path| !path.is_empty()) {
            let _ = std::env::set_current_dir(base_path);
        }

        return crate::configure().run();
    };

    if !is_command_of_opendb(command) {
        return fail(locale.message("console.unknown_command", &[("command", command), ("help", "opendb")]));
    }

    let installation = installation.activate();
    installation.hold();

    let key = match installation.prepare() {
        Ok(key) => key,
        Err(error) => {
            let directory = installation.home.display().to_string();

            return fail(locale.message(
                "console.installation.home_unwritable",
                &[("directory", &directory), ("error", &error.to_string())],
            ));
        }
    };

    // The migrations an aligned opendb runs are of its version.
    if std::env::var_os(MIGRATING).is_none()
        && let Some(code) = align(installation, arguments, locale)
    {
        return code;
    }

    if command != "migrate"
        && let Err(error) = installation.migrate()
    {
        return fail(locale.message(
            "console.installation.migration_failed",
            &[("error", &error.to_string())],
        ));
    }

    let port = if command == "serve" {
        match serve_port(arguments, locale) {
            Ok(port) => Some(port),
            Err(code) => return code,
        }
    } else {
        None
    };

    installation.configure(crate::configure(), &key, port).run()
}

/// The port `opendb serve` listens on: the one asked for, which must be free, or else 8000, or the next free one after
/// it, as `php artisan serve` does.
fn serve_port(arguments: &[String], locale: Locale) -> Result<u16, ExitCode> {
    let host = host_argument(arguments)
        .or_else(|| std::env::var("SERVER_HOST").ok())
        .unwrap_or_else(|| "127.0.0.1".to_owned());
    let is_free = |port: u16| TcpListener::bind((host.as_str(), port)).is_ok();
    let asked = std::env::var("SERVER_PORT")
        .ok()
        .or_else(|| port_argument(arguments))
        .and_then(|port| port.parse::<u16>().ok());

    if let Some(port) = asked {
        if is_free(port) {
            return Ok(port);
        }

        let free = (port.saturating_add(1)..=port.saturating_add(100))
            .find(|port| is_free(*port))
            .map_or_else(|| "<port>".to_owned(), |port| port.to_string());

        return Err(fail(locale.message(
            "console.serve.port_in_use",
            &[("port", &port.to_string()), ("free", &free)],
        )));
    }

    let last = DEFAULT_PORT + 10;

    match (DEFAULT_PORT..=last).find(|port| is_free(*port)) {
        Some(DEFAULT_PORT) => Ok(DEFAULT_PORT),
        Some(port) => {
            println!(
                "{}",
                locale.message(
                    "console.serve.port_taken",
                    &[("taken", &DEFAULT_PORT.to_string()), ("port", &port.to_string())]
                )
            );
            Ok(port)
        }
        None => Err(fail(locale.message(
            "console.serve.no_free_port",
            &[("from", &DEFAULT_PORT.to_string()), ("to", &last.to_string())],
        ))),
    }
}

/// Bring this opendb to the version of the computer, which the desktop app shares, before it touches the data: `Some`
/// with the exit code when the command ran from another version, or could not.
fn align(installation: &Installation, arguments: &[String], locale: Locale) -> Option<ExitCode> {
    match installation.alignment() {
        Alignment::Aligned => {}
        Alignment::Newer => {
            if let Err(error) = installation.set_target(&installation.version, false) {
                let directory = installation.home.display().to_string();

                return Some(fail(locale.message(
                    "console.installation.home_unwritable",
                    &[("directory", &directory), ("error", &error.to_string())],
                )));
            }
        }
        Alignment::MoveTo(version) => return Some(move_to(installation, &version, arguments, locale)),
    }

    installation.remember_command();

    // The server of the desktop app ends with the app, which follows the version of the computer itself.
    if std::env::var_os(STOP_WITH_INPUT).is_none() {
        installation.watch_target(move |version| {
            eprintln!(
                "{}",
                locale.message("console.installation.version_changed", &[("version", &version)])
            );
            std::process::exit(VERSION_CHANGED);
        });
    }

    None
}

/// Install the version of the computer, then run the command again from it.
fn move_to(installation: &Installation, version: &str, arguments: &[String], locale: Locale) -> ExitCode {
    let Some(install_directory) = installation.install_directory() else {
        // The desktop app run as a command: the app updates itself once opened.
        return fail(locale.message("console.installation.open_the_app", &[("version", version)]));
    };
    let failed = |error: String| {
        fail(locale.message(
            "console.installation.move_failed",
            &[("from", &installation.version), ("version", version), ("error", &error)],
        ))
    };

    if std::env::var(MOVED_TO).is_ok_and(|moved| moved == version) {
        return failed(installation.version.clone());
    }

    eprintln!(
        "{}",
        locale.message(
            "console.installation.moving",
            &[("from", &installation.version), ("version", version)]
        )
    );

    if let Err(error) = maintenance::install_version(installation, install_directory, version, false) {
        return failed(error.to_string());
    }

    let name = std::env::current_exe()
        .ok()
        .and_then(|executable| executable.file_name().map(ToOwned::to_owned))
        .unwrap_or_else(|| "opendb".into());

    match outside_appimage(&mut Command::new(install_directory.join("current").join(name)))
        .args(arguments)
        .env(MOVED_TO, version)
        .status()
    {
        Ok(status) => maintenance::exit_code(status),
        Err(error) => failed(error.to_string()),
    }
}

/// List the commands of opendb, as `opendb app:help` does.
fn help() -> ExitCode {
    let status =
        std::env::current_exe().and_then(|executable| std::process::Command::new(executable).arg("app:help").status());

    match status {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// End the process once its standard input closes: the desktop app closes it when its window closes, and the system
/// when the app ends otherwise.
fn stop_with_input() {
    std::thread::spawn(|| {
        let mut input = std::io::stdin();
        let mut buffer = [0; 64];

        while matches!(input.read(&mut buffer), Ok(read) if read > 0) {}

        std::process::exit(0);
    });
}

fn fail(message: String) -> ExitCode {
    eprintln!("{message}");

    ExitCode::FAILURE
}
