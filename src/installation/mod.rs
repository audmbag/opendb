//! An installed opendb: the binary that `install.sh` or `install.ps1` unpacked beside its `VERSION`, `public` and
//! `resources` folders. It reads no `.env`, so a project's own `.env` in the folder it starts from never configures
//! it, and keeps its data in `~/.opendb` under names of its own: the database of the PHP version, which may lie in the
//! same folder, stays as it is.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::crypt::{Cipher, Encrypter};
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use laravel::foundation::ApplicationBuilder;

use crate::lang::Locale;

mod alignment;
pub mod desktop;
mod launch;
pub mod maintenance;

pub use alignment::{Alignment, Target};
pub use launch::{STOP_WITH_INPUT, launch};
pub use maintenance::releases;

/// The installation the process runs from, once `main` has found it.
static CURRENT: OnceLock<Installation> = OnceLock::new();

/// The name of the default connection, which opendb's own data uses.
const CONNECTION: &str = "sqlite";

#[derive(Debug, Clone)]
pub struct Installation {
    /// The folder of the binary, with `VERSION`, `public` and `resources`: the base path of the application.
    pub directory: PathBuf,
    /// The folder of the data: `~/.opendb`, or `OPENDB_HOME` when set.
    pub home: PathBuf,
    /// The version of the binary, as its `VERSION` file gives it.
    pub version: String,
}

impl Installation {
    /// The installation of this binary, or `None` when it runs from the sources, without a `VERSION` file beside it.
    pub fn detect() -> Option<Self> {
        // The path that started the binary may be a link, such as `~/.local/bin/opendb` on macOS, or go through the
        // `current` junction of Windows: the version is the folder it leads to.
        let executable = without_verbatim_prefix(std::env::current_exe().ok()?.canonicalize().ok()?);
        let directory = executable.parent()?.to_path_buf();
        let version = fs::read_to_string(directory.join("VERSION")).ok()?.trim().to_owned();

        Self::at(directory, version)
    }

    /// The installation of the desktop app, whose installers keep `public` and `resources` in a folder of their own,
    /// apart from its binary. It is of the version of this code, which the app is built with.
    pub fn of_desktop(resources: PathBuf) -> Option<Self> {
        Self::at(resources, env!("CARGO_PKG_VERSION").to_owned())
    }

    fn at(directory: PathBuf, version: String) -> Option<Self> {
        let home = std::env::var_os("OPENDB_HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".opendb")))?;

        Some(Self {
            directory,
            home,
            version,
        })
    }

    /// The installation the process runs from, when it is an installed opendb.
    pub fn current() -> Option<&'static Self> {
        CURRENT.get()
    }

    /// Remember this installation as the one the process runs from.
    pub fn activate(self) -> &'static Self {
        CURRENT.get_or_init(|| self)
    }

    pub fn database(&self) -> PathBuf {
        self.home.join("opendb.sqlite")
    }

    pub fn logs(&self) -> PathBuf {
        self.home.join("logs")
    }

    fn key_file(&self) -> PathBuf {
        self.home.join("opendb.key")
    }

    fn migrated_file(&self) -> PathBuf {
        self.home.join("opendb.migrated")
    }

    /// The folder `install.sh` and `install.ps1` install into, which keeps each version in `versions/<version>`.
    pub fn install_directory(&self) -> Option<&Path> {
        let versions = self.directory.parent()?;

        (versions.file_name() == Some(OsStr::new("versions")))
            .then(|| versions.parent())
            .flatten()
    }

    /// The command that starts opendb whatever its version, for an MCP client: the binary of `current`, which the
    /// installers move to each new version, or this very binary when it was not installed by them. The desktop app run
    /// as an AppImage is the AppImage itself: its binary lies in a folder mounted for as long as the app runs.
    pub fn command(&self) -> PathBuf {
        if let Some(app_image) = std::env::var_os("APPIMAGE").filter(|path| !path.is_empty()) {
            return PathBuf::from(app_image);
        }

        let executable = std::env::current_exe().unwrap_or_else(|_| self.directory.join("opendb"));
        let name = executable.file_name().unwrap_or(OsStr::new("opendb"));

        self.install_directory()
            .map(|directory| directory.join("current").join(name))
            .filter(|command| command.exists())
            .unwrap_or(executable)
    }

    /// Create the folder of the data the first time, and return the key of the application, which it keeps there.
    pub fn prepare(&self) -> io::Result<String> {
        create_private_directory(&self.home)?;
        create_private_directory(&self.logs())?;

        let mut file = match OpenOptions::new().write(true).create_new(true).open(self.key_file()) {
            Ok(mut file) => {
                restrict(&self.key_file())?;
                let key = Encrypter::generate_key(Cipher::Aes256Cbc);
                file.write_all(key.as_bytes())?;
                return Ok(key);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => File::open(self.key_file())?,
            Err(error) => return Err(error),
        };

        let mut key = String::new();
        file.read_to_string(&mut key)?;

        Ok(key.trim().to_owned())
    }

    /// Configure the application for this installation: no `.env`, the values of an installed opendb, and the variables
    /// of the process that are its own. `port` is the one `opendb serve` found free, when it chose it.
    pub fn configure(&self, builder: ApplicationBuilder, key: &str, port: Option<u16>) -> ApplicationBuilder {
        let process: Vec<(String, String)> = std::env::vars()
            .filter(|(name, _)| is_variable_of_opendb(name))
            .collect();
        let is_set = |name: &str| process.iter().any(|(variable, _)| variable == name);
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let port = port_argument(&arguments)
            .or_else(|| port.map(|port| port.to_string()))
            .unwrap_or_else(|| DEFAULT_PORT.to_string());
        let url = format!("http://127.0.0.1:{port}");
        let path = |path: PathBuf| path.display().to_string();
        // As in `.env.example`, sessions and the cache live in the database: they last through a restart, and the cache
        // is shared by the server and the console.
        let defaults = [
            ("APP_NAME", "opendb".to_owned()),
            ("APP_ENV", "production".to_owned()),
            ("APP_DEBUG", "false".to_owned()),
            ("APP_KEY", key.to_owned()),
            ("APP_URL", url),
            ("SERVER_PORT", port),
            ("APP_BASE_PATH", path(self.directory.clone())),
            ("DB_CONNECTION", CONNECTION.to_owned()),
            ("LOG_CHANNEL", "daily".to_owned()),
            ("SESSION_DRIVER", "database".to_owned()),
            ("CACHE_STORE", "database".to_owned()),
            ("QUEUE_CONNECTION", "sync".to_owned()),
            ("OPENDB_MCP_LOG", path(self.logs().join("mcp.log"))),
            (
                "OPENDB_SSH_TRUSTED_HOSTS",
                path(self.home.join("ssh").join("known_hosts")),
            ),
        ];
        let mut env: Env = process.iter().cloned().collect();
        env.set(
            defaults
                .into_iter()
                .filter(|(name, _)| !is_set(name))
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        );

        let database = self.database();
        let logs = self.logs();

        builder.replace_env(env).with_config(move |config, _| {
            config.logging.path = logs;

            let options = SqliteConnectOptions::new()
                .filename(database)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal);

            config.database.default = CONNECTION.to_owned();
            config
                .database
                .connections
                .insert(CONNECTION.to_owned(), ConnectionConfig::sqlite(options));
        })
    }

    /// Run the migrations of this version once, before its first command: another opendb started at the same time
    /// waits for them.
    pub fn migrate(&self) -> io::Result<()> {
        if self.is_migrated() {
            return Ok(());
        }

        let lock = File::create(self.home.join("opendb.lock"))?;
        lock.lock()?;

        if !self.is_migrated() {
            let executable = std::env::current_exe()?;
            let output = Command::new(executable)
                .args(["migrate", "--force"])
                .env(MIGRATING, "1")
                .output()?;

            if !output.status.success() {
                return Err(io::Error::other(
                    String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                ));
            }

            fs::write(self.migrated_file(), &self.version)?;
        }

        lock.unlock()
    }

    fn is_migrated(&self) -> bool {
        fs::read_to_string(self.migrated_file()).is_ok_and(|version| version.trim() == self.version)
    }
}

/// Whether an installed opendb reads the variable: one of its own, or the agent of SSH. A program started from a project
/// of Laravel, such as an MCP client run by Bun, hands the `.env` of the project down: its `LOG_CHANNEL` would keep
/// opendb from starting, and its `APP_KEY` or `DATABASE_URL` would have opendb use the key and the database of the
/// project as its own.
fn is_variable_of_opendb(name: &str) -> bool {
    name.starts_with("OPENDB_") || name == "SSH_AUTH_SOCK"
}

/// Whether the user may run the command in an installed opendb: one of those `opendb app:help` lists. The commands of
/// Laravel, such as `migrate:fresh` or `key:generate`, would erase or rewrite what opendb keeps.
pub fn is_command_of_opendb(command: &str) -> bool {
    let key = format!("console.commands.{}.description", command.replace([':', '-'], "_"));

    Locale::English.message(&key, &[]) != key || (command == "migrate" && std::env::var_os(MIGRATING).is_some())
}

/// The variable that lets an installed opendb run its own migrations.
pub(crate) const MIGRATING: &str = "OPENDB_MIGRATING";

/// Windows gives a canonical path as `\\?\C:\…`, which the about page and the configuration of MCP clients would show.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        Some(path) if cfg!(windows) && !path.starts_with(r"UNC\") => PathBuf::from(path),
        _ => path,
    }
}

/// The port `opendb serve` listens on when it is free and none is asked for.
pub(crate) const DEFAULT_PORT: u16 = 8000;

/// The port that `serve --port <port>` asks for, which the links of the application must use.
pub(crate) fn port_argument(arguments: &[String]) -> Option<String> {
    serve_option(arguments, "--port")
}

/// The address that `serve --host <address>` asks for.
pub(crate) fn host_argument(arguments: &[String]) -> Option<String> {
    serve_option(arguments, "--host")
}

fn serve_option(arguments: &[String], name: &str) -> Option<String> {
    if arguments.first().map(String::as_str) != Some("serve") {
        return None;
    }

    arguments.iter().enumerate().find_map(|(index, argument)| {
        argument
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
            .map(str::to_owned)
            .or_else(|| (argument == name).then(|| arguments.get(index + 1).cloned()).flatten())
    })
}

fn create_private_directory(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }

    fs::create_dir_all(path)?;
    restrict(path)
}

/// Keep a file or folder of the data to its owner: it holds the key of the application and the credentials of the
/// databases.
fn restrict(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let mode = if path.is_dir() { 0o700 } else { 0o600 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = path;

    Ok(())
}

/// Give a program of the system the environment it would have outside the AppImage of the desktop app. The launcher of
/// the AppImage puts the folders of the app first, its libraries among them: with those, `curl` or `gio` load libraries
/// older than their own and fail.
pub fn outside_appimage(command: &mut Command) -> &mut Command {
    let Some(appdir) = std::env::var_os("APPIMAGE").and(std::env::var_os("APPDIR")) else {
        return command;
    };

    for (name, value) in without_folders_of(Path::new(&appdir), std::env::vars_os()) {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }

    command
}

/// The variables that name folders inside `appdir`, without those folders: `None` when no other is left.
fn without_folders_of(
    appdir: &Path,
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, Option<OsString>)> {
    variables
        .into_iter()
        .filter_map(|(name, value)| {
            let paths: Vec<PathBuf> = std::env::split_paths(&value).collect();
            if !paths.iter().any(|path| path.starts_with(appdir)) {
                return None;
            }

            let kept: Vec<PathBuf> = paths
                .into_iter()
                .filter(|path| !path.as_os_str().is_empty() && !path.starts_with(appdir))
                .collect();
            let value = if kept.is_empty() {
                None
            } else {
                std::env::join_paths(kept).ok()
            };

            Some((name, value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installation() -> Installation {
        let root = std::env::temp_dir().join(format!("opendb-installation-{}", laravel::str::ulid()));

        Installation {
            directory: root.join("versions").join("0.2.0"),
            home: root.join("home"),
            version: "0.2.0".to_owned(),
        }
    }

    fn arguments(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_key_is_created_once_and_kept_to_its_owner() {
        let installation = installation();

        let key = installation.prepare().unwrap();

        assert!(key.starts_with("base64:"));
        assert_eq!(installation.prepare().unwrap(), key);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(installation.key_file()), 0o600);
            assert_eq!(mode(installation.home.clone()), 0o700);
        }

        fs::remove_dir_all(installation.home.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_installers_keep_each_version_in_their_versions_folder() {
        let installation = installation();
        let root = installation.home.parent().unwrap().to_path_buf();

        assert_eq!(installation.install_directory(), Some(root.as_path()));

        let elsewhere = Installation {
            directory: root.join("opendb"),
            ..installation
        };
        assert_eq!(elsewhere.install_directory(), None);
    }

    #[test]
    fn a_version_is_migrated_once() {
        let installation = installation();
        installation.prepare().unwrap();

        assert!(!installation.is_migrated());
        fs::write(installation.migrated_file(), "0.1.0").unwrap();
        assert!(!installation.is_migrated());
        fs::write(installation.migrated_file(), "0.2.0\n").unwrap();
        assert!(installation.is_migrated());

        fs::remove_dir_all(installation.home.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_links_follow_the_port_that_serve_asks_for() {
        assert_eq!(port_argument(&arguments("serve --port 9000")).as_deref(), Some("9000"));
        assert_eq!(
            port_argument(&arguments("serve --host 127.0.0.1 --port=9001")).as_deref(),
            Some("9001")
        );
        assert_eq!(port_argument(&arguments("serve")), None);
        assert_eq!(port_argument(&arguments("chat --port 9000")), None);
        assert_eq!(port_argument(&arguments("serve --portal 9000")), None);
        assert_eq!(
            host_argument(&arguments("serve --host 0.0.0.0 --port 9000")).as_deref(),
            Some("0.0.0.0")
        );
        assert_eq!(host_argument(&arguments("serve --host=::1")).as_deref(), Some("::1"));
    }

    #[test]
    fn an_installed_opendb_leaves_the_variables_of_a_project_aside() {
        for name in ["OPENDB_HOME", "OPENDB_MCP_TOKEN", "SSH_AUTH_SOCK"] {
            assert!(is_variable_of_opendb(name), "{name}");
        }
        for name in ["APP_KEY", "LOG_CHANNEL", "DATABASE_URL", "DB_CONNECTION", "SERVER_PORT"] {
            assert!(!is_variable_of_opendb(name), "{name}");
        }
    }

    #[test]
    fn an_installed_opendb_runs_its_own_commands_only() {
        for command in [
            "serve",
            "chat",
            "mcp:serve",
            "app:help",
            "help",
            "self-update",
            "uninstall",
        ] {
            assert!(is_command_of_opendb(command), "{command}");
        }
        for command in ["migrate:fresh", "key:generate", "db:seed", "route:list"] {
            assert!(!is_command_of_opendb(command), "{command}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn the_programs_of_the_system_leave_the_folders_of_the_appimage_behind() {
        let variable = |name: &str, value: &str| (OsString::from(name), OsString::from(value));
        let changed = without_folders_of(
            Path::new("/tmp/.mount_opendb"),
            [
                variable("PATH", "/tmp/.mount_opendb/usr/bin/:/usr/local/bin:/usr/bin"),
                variable(
                    "LD_LIBRARY_PATH",
                    "/tmp/.mount_opendb/usr/lib/:/tmp/.mount_opendb//usr/lib/x86_64-linux-gnu/",
                ),
                variable("PYTHONPATH", "/tmp/.mount_opendb/usr/share/pyshared/:"),
                variable("GTK_THEME", "Adwaita:dark"),
                variable("HOME", "/home/someone"),
            ],
        );

        assert_eq!(
            changed,
            [
                (OsString::from("PATH"), Some(OsString::from("/usr/local/bin:/usr/bin"))),
                (OsString::from("LD_LIBRARY_PATH"), None),
                (OsString::from("PYTHONPATH"), None),
            ]
        );
    }
}
