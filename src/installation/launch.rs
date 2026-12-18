//! What the binaries of opendb do with their arguments: `opendb` itself, and the desktop app when it is started with a
//! command, as the migrations it runs and the clients of its MCP server start it.

use std::io::Read as _;
use std::process::{Command, ExitCode};

use super::maintenance::{self, Maintenance};
use super::{Alignment, Installation, MIGRATING, is_command_of_opendb};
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

    installation.configure(crate::configure(), &key).run()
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

    match Command::new(install_directory.join("current").join(name))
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
