//! The commands that update and remove an installed opendb, and the one that opens its desktop app. `main` runs them
//! before the application starts, as they change the files it runs from or start the app that runs the server: they
//! are declared here for `opendb app:help` and `--help`. The first two reach this code only from a copy the installers
//! did not install.

use laravel::console::{Console, command};

use crate::lang::Locale;

/// Install the latest version of opendb.
#[command("self-update")]
pub async fn self_update(
    /// Go back to the previous version.
    #[arg(long)]
    rollback: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let _ = rollback;

    Ok(not_installed(console))
}

/// Remove opendb from this computer.
#[command("uninstall")]
pub async fn uninstall(
    /// Also remove your data: connections, conversations, settings and encryption key.
    #[arg(long)]
    purge: bool,
    /// Do not ask for confirmation.
    #[arg(long, short)]
    yes: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let _ = (purge, yes);

    Ok(not_installed(console))
}

/// Open the desktop app, after installing it if needed.
#[command("desktop")]
pub async fn desktop(
    /// Install the app without asking.
    #[arg(long, short)]
    yes: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    match crate::installation::desktop::open(env!("CARGO_PKG_VERSION"), yes, Locale::of_system()) {
        Ok(_) => Ok(0),
        Err(error) => {
            console.error(error.to_string());
            Ok(1)
        }
    }
}

fn not_installed(console: &mut Console) -> u8 {
    let directory = std::env::current_dir().unwrap_or_default().display().to_string();
    console.error(Locale::of_system().message("console.installation.not_installed", &[("directory", &directory)]));

    1
}
