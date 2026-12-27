//! `opendb self-update [--rollback]` and `opendb uninstall [--purge] [--yes]`, which the launcher of the PHP version
//! handled. They change the files opendb runs from, so they run before the application starts: without its database,
//! and without creating anything in the folder of the data that `uninstall --purge` removes. `opendb desktop [--yes]`
//! runs so too: the app it starts runs the server, which would wait for this command to end.

use std::fs::{self, File};
use std::io;
#[cfg(not(windows))]
use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use super::{Installation, desktop};
use crate::lang::Locale;

const RELEASES: &str = "https://github.com/audmbag/opendb/releases";

#[derive(Debug, PartialEq, Eq)]
pub enum Maintenance {
    SelfUpdate { rollback: bool },
    Uninstall { purge: bool, confirmed: bool },
    Desktop { confirmed: bool },
}

impl Maintenance {
    /// The maintenance the arguments ask for, or `None` for a command of the application: `--help` included, which
    /// the application answers.
    pub fn parse(arguments: &[String]) -> Option<Result<Self, UnknownOption>> {
        let (command, options) = arguments.split_first()?;

        if options.iter().any(|option| option == "--help" || option == "-h") {
            return None;
        }

        let unknown = |option: &String, usage| {
            Err(UnknownOption {
                option: option.clone(),
                usage,
            })
        };

        match command.as_str() {
            "self-update" => Some(match options {
                [] => Ok(Self::SelfUpdate { rollback: false }),
                [option] if option == "--rollback" => Ok(Self::SelfUpdate { rollback: true }),
                [.., option] => unknown(option, "opendb self-update [--rollback]"),
            }),
            "uninstall" => {
                let mut purge = false;
                let mut confirmed = false;

                for option in options {
                    match option.as_str() {
                        "--purge" => purge = true,
                        "--yes" | "-y" => confirmed = true,
                        _ => return Some(unknown(option, "opendb uninstall [--purge] [--yes]")),
                    }
                }

                Some(Ok(Self::Uninstall { purge, confirmed }))
            }
            "desktop" => Some(match options {
                [] => Ok(Self::Desktop { confirmed: false }),
                [option] if option == "--yes" || option == "-y" => Ok(Self::Desktop { confirmed: true }),
                [.., option] => unknown(option, "opendb desktop [--yes]"),
            }),
            _ => None,
        }
    }

    pub fn run(self, installation: Option<&Installation>, locale: Locale) -> ExitCode {
        let result = match self {
            Self::SelfUpdate { rollback } => {
                installed(installation, locale).and_then(|(installation, install_directory)| {
                    let _lock = installation.lock_updates()?;
                    let code = if rollback {
                        roll_back(installation, install_directory, locale)?
                    } else {
                        update(install_directory)?
                    };

                    if code == ExitCode::SUCCESS {
                        retarget(installation, install_directory, rollback, locale)?;
                    }

                    Ok(code)
                })
            }
            Self::Uninstall { purge, confirmed } => {
                installed(installation, locale).and_then(|(installation, install_directory)| {
                    let code = uninstall(installation, install_directory, purge, confirmed, locale)?;

                    // The data stay when the person does not confirm.
                    if purge && !installation.home.exists() {
                        for folder in desktop::forget() {
                            let folder = folder.display().to_string();
                            println!(
                                "{}",
                                locale.message("console.installation.desktop_data_removed", &[("directory", &folder)])
                            );
                        }
                    }

                    Ok(code)
                })
            }
            // The app installed is of the version of the computer, which this opendb may not be yet.
            Self::Desktop { confirmed } => {
                let version = installation
                    .and_then(Installation::target)
                    .map_or_else(|| env!("CARGO_PKG_VERSION").to_owned(), |target| target.version);

                desktop::open(&version, confirmed, locale)
            }
        };

        result.unwrap_or_else(|error| fail(error.to_string()))
    }
}

/// The installation and the folder the installers put it in: the commands that change it need both.
fn installed(installation: Option<&Installation>, locale: Locale) -> io::Result<(&Installation, &Path)> {
    installation
        .and_then(|installation| Some((installation, installation.install_directory()?)))
        .ok_or_else(|| {
            let directory = std::env::current_exe()
                .ok()
                .and_then(|executable| executable.parent().map(Path::to_path_buf))
                .unwrap_or_default();

            io::Error::other(locale.message(
                "console.installation.not_installed",
                &[("directory", &directory.display().to_string())],
            ))
        })
}

/// An option the maintenance command doesn't know, with the usage of the command.
#[derive(Debug, PartialEq, Eq)]
pub struct UnknownOption {
    option: String,
    usage: &'static str,
}

impl UnknownOption {
    pub fn message(&self, locale: Locale) -> String {
        locale.message(
            "console.installation.unknown_option",
            &[("option", &self.option), ("usage", self.usage)],
        )
    }
}

pub fn releases() -> String {
    std::env::var("OPENDB_RELEASES_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .map_or_else(|| RELEASES.to_owned(), |url| url.trim_end_matches('/').to_owned())
}

/// Install the latest version with the installer of the latest release, which keeps this one as the previous one.
fn update(install_directory: &Path) -> io::Result<ExitCode> {
    Ok(exit_code(installer(install_directory, None).status()?))
}

/// Install a given version, for an opendb that moves to the version of the computer. What the installer says goes to
/// the errors, so that an MCP client reading the output of the command sees none of it, or nowhere when `quiet`, for
/// the desktop app that brings the command along.
pub fn install_version(
    installation: &Installation,
    install_directory: &Path,
    version: &str,
    quiet: bool,
) -> io::Result<()> {
    let _lock = installation.lock_updates()?;

    // Another opendb may have installed it while this one waited for the lock.
    if installed_version(install_directory).as_deref() == Some(version) {
        return Ok(());
    }

    let mut command = installer(install_directory, Some(version));
    if quiet {
        command.stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;

            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
    } else {
        command.stdout(Stdio::from(io::stderr()));
    }

    let status = command.status()?;
    if installed_version(install_directory).as_deref() == Some(version) {
        Ok(())
    } else {
        Err(io::Error::other(format!("{status}")))
    }
}

/// The version the installers point `current` to.
fn installed_version(install_directory: &Path) -> Option<String> {
    let version = fs::read_to_string(install_directory.join("current").join("VERSION")).ok()?;

    Some(version.trim().to_owned())
}

/// Make the version now installed the one of the computer, so that the desktop app follows it: pinned after a
/// rollback, until the next update.
fn retarget(installation: &Installation, install_directory: &Path, pinned: bool, locale: Locale) -> io::Result<()> {
    let Some(version) = installed_version(install_directory) else {
        return Ok(());
    };

    installation.set_target(&version, pinned)?;

    if desktop::is_installed() {
        println!(
            "{}",
            locale.message("console.installation.desktop_follows", &[("version", &version)])
        );
    }

    Ok(())
}

/// The installer of a version, or of the latest one, which keeps the version in place as the previous one. It is
/// downloaded whole before it runs: cut short, it would stop halfway through.
#[cfg(not(windows))]
fn installer(install_directory: &Path, version: Option<&str>) -> Command {
    let script = r#"script=$(curl -fsSL "$1" 2> /dev/null || wget -qO- "$1") || { echo "$1" >&2; exit 1; }
printf '%s\n' "$script" | OPENDB_INSTALL_DIR="$2" sh"#;
    let mut command = Command::new("sh");
    super::outside_appimage(&mut command)
        .args(["-c", script, "sh"])
        .arg(installer_url(version, "install.sh"))
        .arg(install_directory);
    if let Some(version) = version {
        command.env("OPENDB_VERSION", format!("v{version}"));
    }

    command
}

#[cfg(windows)]
fn installer(install_directory: &Path, version: Option<&str>) -> Command {
    let mut command = Command::new("powershell");
    command
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "$r = Invoke-WebRequest -UseBasicParsing $env:OPENDB_INSTALLER_URL; \
             iex ([Text.Encoding]::UTF8.GetString($r.RawContentStream.ToArray()))",
        ])
        .env("OPENDB_INSTALLER_URL", installer_url(version, "install.ps1"))
        .env("OPENDB_INSTALL_DIR", install_directory);
    if let Some(version) = version {
        command.env("OPENDB_VERSION", format!("v{version}"));
    }

    command
}

fn installer_url(version: Option<&str>, name: &str) -> String {
    match version {
        Some(version) => format!("{}/download/v{version}/{name}", releases()),
        None => format!("{}/latest/download/{name}", releases()),
    }
}

/// Go back to the previous version, which becomes the next one.
#[cfg(not(windows))]
fn roll_back(installation: &Installation, install_directory: &Path, locale: Locale) -> io::Result<ExitCode> {
    let current = install_directory.join("current");
    let previous = install_directory.join("previous");
    let Some(back) = fs::read_link(&previous).ok().filter(|back| back.is_dir()) else {
        return Ok(fail(locale.message("console.installation.no_previous", &[])));
    };
    let now = fs::read_link(&current).unwrap_or_else(|_| installation.directory.clone());

    replace_link(&previous, &now)?;
    replace_link(&current, &back)?;

    let version = fs::read_to_string(back.join("VERSION")).unwrap_or_default();
    println!(
        "{}",
        locale.message("console.installation.rolled_back", &[("version", version.trim())])
    );

    Ok(ExitCode::SUCCESS)
}

#[cfg(windows)]
fn roll_back(installation: &Installation, install_directory: &Path, _: Locale) -> io::Result<ExitCode> {
    own_installer(installation, install_directory, &[("OPENDB_ROLLBACK", "1")])
}

/// Point a link at another folder at once: a command started meanwhile finds either the old version or the new one.
#[cfg(not(windows))]
fn replace_link(link: &Path, target: &Path) -> io::Result<()> {
    let partial = link.with_extension("partial");
    let _ = fs::remove_file(&partial);
    std::os::unix::fs::symlink(target, &partial)?;

    fs::rename(partial, link)
}

/// Remove what the installer put in place, and nothing else: `OPENDB_INSTALL_DIR` may name a folder that holds other
/// files. The data stay unless `--purge` asks otherwise: they hold the key that decrypts the saved passwords.
#[cfg(not(windows))]
fn uninstall(
    installation: &Installation,
    install_directory: &Path,
    purge: bool,
    confirmed: bool,
    locale: Locale,
) -> io::Result<ExitCode> {
    if installation.is_running() {
        return Ok(fail(locale.message("console.installation.running", &[])));
    }

    let links = command_links(install_directory);
    let path = |path: &Path| path.display().to_string();

    println!(
        "{}",
        locale.message(
            "console.installation.uninstall_intro",
            &[("version", &installation.version)]
        )
    );
    println!(
        "{}",
        locale.message(
            "console.installation.uninstall_program",
            &[("directory", &path(install_directory))]
        )
    );
    for link in &links {
        println!(
            "{}",
            locale.message("console.installation.uninstall_command", &[("command", &path(link))])
        );
    }
    let data = if purge {
        "console.installation.uninstall_data"
    } else {
        "console.installation.uninstall_keeps_data"
    };
    println!("{}", locale.message(data, &[("directory", &path(&installation.home))]));

    if !confirmed && !confirm(locale)? {
        println!("{}", locale.message("console.installation.nothing_removed", &[]));

        return Ok(ExitCode::SUCCESS);
    }

    for link in &links {
        fs::remove_file(link)?;
    }
    for link in ["current", "previous"] {
        let _ = fs::remove_file(install_directory.join(link));
    }
    fs::remove_dir_all(install_directory.join("versions"))?;
    let _ = fs::remove_dir(install_directory);

    if purge && installation.home.exists() {
        fs::remove_dir_all(&installation.home)?;
    }

    println!("{}", locale.message("console.installation.uninstalled", &[]));
    println!("{}", locale.message("console.installation.mcp_clients", &[]));

    Ok(ExitCode::SUCCESS)
}

#[cfg(windows)]
fn uninstall(
    installation: &Installation,
    install_directory: &Path,
    purge: bool,
    confirmed: bool,
    locale: Locale,
) -> io::Result<ExitCode> {
    if installation.is_running() {
        return Ok(fail(locale.message("console.installation.running", &[])));
    }

    let flag = |set: bool| if set { "1" } else { "0" };

    own_installer(
        installation,
        install_directory,
        &[
            ("OPENDB_UNINSTALL", "1"),
            ("OPENDB_PURGE", flag(purge)),
            ("OPENDB_YES", flag(confirmed)),
        ],
    )
}

/// Run the `install.ps1` of this version, which knows the junctions and the `PATH` of Windows.
#[cfg(windows)]
fn own_installer(
    installation: &Installation,
    install_directory: &Path,
    variables: &[(&str, &str)],
) -> io::Result<ExitCode> {
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "iex ([IO.File]::ReadAllText($env:OPENDB_INSTALLER, [Text.Encoding]::UTF8))",
        ])
        .env("OPENDB_INSTALLER", installation.directory.join("install.ps1"))
        .env("OPENDB_ROOT", &installation.directory)
        .env("OPENDB_INSTALL_DIR", install_directory)
        .envs(variables.iter().copied())
        .status()?;

    Ok(exit_code(status))
}

/// The `opendb` commands the installer linked to this installation: the one of `OPENDB_BIN_DIR`, and any other one in
/// the `PATH` that leads to one of its versions.
#[cfg(not(windows))]
fn command_links(install_directory: &Path) -> Vec<PathBuf> {
    let bin_directory = std::env::var_os("OPENDB_BIN_DIR")
        .filter(|directory| !directory.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".local").join("bin")));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let versions = install_directory.join("versions");
    let mut links: Vec<PathBuf> = Vec::new();

    for directory in bin_directory.into_iter().chain(std::env::split_paths(&path)) {
        let link = directory.join("opendb");
        let leads_here = link.is_symlink() && fs::canonicalize(&link).is_ok_and(|target| target.starts_with(&versions));

        if leads_here && !links.contains(&link) {
            links.push(link);
        }
    }

    links
}

/// Ask the person at the terminal, who answers in their language or in English.
#[cfg(not(windows))]
fn confirm(locale: Locale) -> io::Result<bool> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::other(
            locale.message("console.installation.no_terminal", &[]),
        ));
    }

    print!("{}", locale.message("console.installation.confirm", &[]));
    io::stdout().flush()?;

    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;

    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "o" | "oui" | "y" | "yes"
    ))
}

impl Installation {
    /// The file every opendb started from the installation holds a shared lock on while it runs, beside the versions:
    /// the installers neither prune nor keep files there.
    fn running_lock(&self) -> Option<PathBuf> {
        self.install_directory()
            .map(|directory| directory.join("versions").join(".running"))
    }

    /// Mark this process as running from the installation until it ends, so that `opendb uninstall` waits for it.
    pub fn hold(&self) {
        static HELD: std::sync::OnceLock<File> = std::sync::OnceLock::new();

        let Some(path) = self.running_lock() else {
            return;
        };

        if let Ok(file) = open_lock(&path)
            && file.lock_shared().is_ok()
        {
            let _ = HELD.set(file);
        }
    }

    /// Whether another opendb runs from the installation: a server, a chat or the server of an MCP client.
    fn is_running(&self) -> bool {
        let Some(path) = self.running_lock() else {
            return false;
        };
        let Ok(file) = open_lock(&path) else {
            return false;
        };

        // Another error, such as a file system without locks, says nothing of the processes: it does not hold the
        // removal back forever.
        matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
    }
}

/// Windows locks only a file opened for reading or writing: opened to append, the lock always fails.
fn open_lock(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

pub(super) fn exit_code(status: std::process::ExitStatus) -> ExitCode {
    status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

fn fail(message: String) -> ExitCode {
    eprintln!("{message}");

    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Option<Result<Maintenance, UnknownOption>> {
        Maintenance::parse(&line.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn the_maintenance_commands_are_read_before_the_application_starts() {
        assert_eq!(
            parse("self-update"),
            Some(Ok(Maintenance::SelfUpdate { rollback: false }))
        );
        assert_eq!(
            parse("self-update --rollback"),
            Some(Ok(Maintenance::SelfUpdate { rollback: true }))
        );
        assert_eq!(
            parse("uninstall --purge -y"),
            Some(Ok(Maintenance::Uninstall {
                purge: true,
                confirmed: true
            }))
        );
        assert!(matches!(parse("uninstall --force"), Some(Err(_))));
        assert_eq!(parse("uninstall --help"), None);
        assert_eq!(parse("desktop"), Some(Ok(Maintenance::Desktop { confirmed: false })));
        assert_eq!(parse("desktop -y"), Some(Ok(Maintenance::Desktop { confirmed: true })));
        assert!(matches!(parse("desktop --purge"), Some(Err(_))));
        assert_eq!(parse("serve"), None);
    }

    #[test]
    fn an_unknown_option_shows_the_usage_of_the_command() {
        let Some(Err(error)) = parse("self-update --now") else {
            panic!("--now is not an option of self-update");
        };

        assert_eq!(
            error.message(Locale::English),
            "Unknown option: --now (opendb self-update [--rollback])."
        );
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_waits_for_the_processes_that_run_from_the_installation() {
        let root = std::env::temp_dir().join(format!("opendb-running-{}", laravel::str::ulid()));
        let installation = Installation {
            directory: root.join("versions").join("0.2.0"),
            home: root.join("home"),
            version: "0.2.0".to_owned(),
        };
        fs::create_dir_all(&installation.directory).unwrap();

        assert!(!installation.is_running());
        let lock = File::create(installation.running_lock().unwrap()).unwrap();
        lock.lock_shared().unwrap();
        assert!(installation.is_running());
        drop(lock);
        assert!(!installation.is_running());

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_rollback_swaps_the_current_version_and_the_previous_one() {
        let root = std::env::temp_dir().join(format!("opendb-rollback-{}", laravel::str::ulid()));
        let versions = root.join("versions");
        for version in ["0.2.0", "0.2.1"] {
            fs::create_dir_all(versions.join(version)).unwrap();
            fs::write(versions.join(version).join("VERSION"), version).unwrap();
        }
        std::os::unix::fs::symlink(versions.join("0.2.1"), root.join("current")).unwrap();
        std::os::unix::fs::symlink(versions.join("0.2.0"), root.join("previous")).unwrap();
        let installation = Installation {
            directory: versions.join("0.2.1"),
            home: root.join("home"),
            version: "0.2.1".to_owned(),
        };

        assert_eq!(
            roll_back(&installation, &root, Locale::English).unwrap(),
            ExitCode::SUCCESS
        );

        assert_eq!(fs::read_link(root.join("current")).unwrap(), versions.join("0.2.0"));
        assert_eq!(fs::read_link(root.join("previous")).unwrap(), versions.join("0.2.1"));

        fs::remove_dir_all(root).unwrap();
    }
}
