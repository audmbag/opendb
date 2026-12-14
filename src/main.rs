use std::process::ExitCode;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    // An MCP client starts opendb from its own folder: Laravel reads `.env`, and SQLite its relative path, from the folder
    // the application starts in.
    if let Some(base_path) = std::env::var_os("APP_BASE_PATH").filter(|path| !path.is_empty()) {
        let _ = std::env::set_current_dir(base_path);
    }

    app::configure().run()
}
