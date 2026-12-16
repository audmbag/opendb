use std::process::ExitCode;

use app::installation::Installation;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    let command = std::env::args().nth(1);

    match command.as_deref() {
        Some("--version" | "-V") => {
            println!("opendb {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        // Laravel would serve the application: opendb lists its own commands instead, as `opendb serve` starts the
        // server.
        None => return help(),
        Some(_) => {}
    }

    let Some(installation) = Installation::detect() else {
        // An MCP client starts opendb from its own folder: Laravel reads `.env`, and SQLite its relative path, from the
        // folder the application starts in.
        if let Some(base_path) = std::env::var_os("APP_BASE_PATH").filter(|path| !path.is_empty()) {
            let _ = std::env::set_current_dir(base_path);
        }

        return app::configure().run();
    };

    let installation = installation.activate();
    let key = match installation.prepare() {
        Ok(key) => key,
        Err(error) => return fail(&format!("{} cannot be written: {error}", installation.home.display())),
    };

    if !command.as_deref().is_some_and(|command| command.starts_with("migrate"))
        && let Err(error) = installation.migrate()
    {
        return fail(&format!("the database of opendb could not be migrated: {error}"));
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

fn fail(message: &str) -> ExitCode {
    eprintln!("opendb: {message}");

    ExitCode::FAILURE
}
