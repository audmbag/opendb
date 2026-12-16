use std::process::ExitCode;

use app::installation::maintenance::Maintenance;
use app::installation::{self, Installation};
use app::lang::Locale;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let locale = Locale::of_system();

    if matches!(arguments.first().map(String::as_str), Some("--version" | "-V")) {
        println!("opendb {}", env!("CARGO_PKG_VERSION"));

        return ExitCode::SUCCESS;
    }

    // Laravel would serve the application: opendb lists its own commands instead, as `opendb serve` starts the server.
    let Some(command) = arguments.iter().find(|argument| !argument.starts_with('-')) else {
        return help();
    };

    let installation = Installation::detect();

    if let Some(maintenance) = Maintenance::parse(&arguments) {
        return match maintenance {
            Ok(maintenance) => maintenance.run(installation.as_ref(), locale),
            Err(unknown) => fail(unknown.message(locale)),
        };
    }

    let Some(installation) = installation else {
        // An MCP client starts opendb from its own folder: Laravel reads `.env`, and SQLite its relative path, from the
        // folder the application starts in.
        if let Some(base_path) = std::env::var_os("APP_BASE_PATH").filter(|path| !path.is_empty()) {
            let _ = std::env::set_current_dir(base_path);
        }

        return app::configure().run();
    };

    if !installation::is_command_of_opendb(command) {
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

    installation.configure(app::configure(), &key).run()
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

fn fail(message: String) -> ExitCode {
    eprintln!("{message}");

    ExitCode::FAILURE
}
