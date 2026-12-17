//! What the binaries of opendb do with their arguments: `opendb` itself, and the desktop app when it is started with a
//! command, as the migrations it runs and the clients of its MCP server start it.

use std::io::Read as _;
use std::process::ExitCode;

use super::maintenance::Maintenance;
use super::{Installation, is_command_of_opendb};
use crate::lang::Locale;

/// The variable that makes `opendb serve` stop when its standard input closes: the desktop app starts its server so,
/// and the server ends with it, even when the app crashes. The commands the server starts, such as its migrations,
/// inherit the variable but not the input: they ignore it.
pub const STOP_WITH_INPUT: &str = "OPENDB_STOP_WITH_INPUT";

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
