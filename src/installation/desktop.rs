//! `opendb desktop [--yes]`: open the desktop app, after installing it when it is not, at the version of the computer.
//! It is installed for the user alone, without administrator rights: an AppImage on Linux, the app in the
//! Applications folder on macOS, and the installer of the app, run silently, on Windows.

use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use super::maintenance::releases;
use super::outside_appimage;
use crate::lang::Locale;

/// The name of the app, as its installers give it to the app and its folder.
const PRODUCT: &str = "opendb Desktop";

/// The name of the binary of the app.
const BINARY: &str = "opendb-desktop";

pub fn open(version: &str, confirmed: bool, locale: Locale) -> io::Result<ExitCode> {
    if let Some(app) = find() {
        return start(&app, locale);
    }

    let Some(asset) = asset() else {
        return Err(io::Error::other(
            locale.message("console.desktop.unsupported", &[("platform", &platform())]),
        ));
    };

    println!("{}", locale.message("console.desktop.not_installed", &[]));

    if !confirmed && !confirm(locale, version)? {
        println!("{}", locale.message("console.desktop.nothing_installed", &[]));

        return Ok(ExitCode::SUCCESS);
    }

    let url = format!("{}/download/v{version}/{asset}", releases());
    install(&url, locale)?;

    let app = find().ok_or_else(|| io::Error::other(locale.message("console.desktop.not_found", &[])))?;
    println!(
        "{}",
        locale.message("console.desktop.installed", &[("path", &app.display().to_string())])
    );

    start(&app, locale)
}

pub(super) fn is_installed() -> bool {
    find().is_some()
}

/// The identifier of the app, which names the folders its window keeps its state in.
const IDENTIFIER: &str = "tools.opendb.desktop";

/// Remove what the window of the app leaves behind once the app is uninstalled, the cookies of its pages among it, and
/// give what was removed. While the app is installed, it is its own.
pub(super) fn forget() -> Vec<PathBuf> {
    if is_installed() {
        return Vec::new();
    }

    #[cfg(windows)]
    forget_registry();

    state()
        .into_iter()
        .filter(|path| {
            let removed = if path.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            };

            removed.is_ok()
        })
        .collect()
}

/// Remove the key where the installer of the app keeps its folder and its language, then the one above it, named after
/// the publisher, once nothing is left in it.
#[cfg(windows)]
fn forget_registry() {
    const PUBLISHER: &str = r"HKEY_CURRENT_USER\Software\opendb";

    let reg = |arguments: &[&str]| Command::new("reg").args(arguments).stdin(Stdio::null()).output();

    let _ = reg(&["delete", &format!(r"{PUBLISHER}\{PRODUCT}"), "/f"]);

    let is_empty = reg(&["query", PUBLISHER]).is_ok_and(|output| {
        output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .all(|line| line.is_empty() || line.eq_ignore_ascii_case(PUBLISHER))
    });
    if is_empty {
        let _ = reg(&["delete", PUBLISHER, "/f"]);
    }
}

/// Where the system has the app keep its state: a folder of its own in several places and, on macOS, the file of its
/// cookies.
fn state() -> Vec<PathBuf> {
    let variable = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let home = |folder: &str| std::env::home_dir().map(|home| home.join(folder));

    let places = if cfg!(windows) {
        vec![variable("LOCALAPPDATA"), variable("APPDATA")]
    } else if cfg!(target_os = "macos") {
        vec![
            home("Library/Application Support"),
            home("Library/Caches"),
            home("Library/WebKit"),
        ]
    } else {
        vec![
            variable("XDG_DATA_HOME").or_else(|| home(".local/share")),
            variable("XDG_CONFIG_HOME").or_else(|| home(".config")),
            variable("XDG_CACHE_HOME").or_else(|| home(".cache")),
        ]
    };

    let cookies = home("Library/HTTPStorages")
        .filter(|_| cfg!(target_os = "macos"))
        .map(|place| place.join(format!("{IDENTIFIER}.binarycookies")));

    places
        .into_iter()
        .flatten()
        .map(|place| place.join(IDENTIFIER))
        .chain(cookies)
        .collect()
}

/// The app, where its installers and `opendb desktop` put it.
fn find() -> Option<PathBuf> {
    candidates().into_iter().find(|path| path.exists())
}

/// The platform, as the names of the archives of opendb give it, such as `linux-x86_64`.
fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Ask the person at the terminal, who answers in their language or in English: installing is what they asked for.
fn confirm(locale: Locale, version: &str) -> io::Result<bool> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::other(
            locale.message("console.installation.no_terminal", &[]),
        ));
    }

    print!("{}", locale.message("console.desktop.confirm", &[("version", version)]));
    io::stdout().flush()?;

    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;

    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "" | "o" | "oui" | "y" | "yes"
    ))
}

/// Start the app apart from the terminal, which may close while it runs.
fn start(app: &Path, locale: Locale) -> io::Result<ExitCode> {
    println!("{}", locale.message("console.desktop.opening", &[]));

    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg(app);
        command
    } else {
        let mut command = Command::new(app);
        outside_appimage(&mut command);
        command
    };
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    keep_output_to_itself();

    command.spawn()?;

    Ok(ExitCode::SUCCESS)
}

/// Keep the output of this command from the programs it starts from now on. Windows hands them every handle that may be
/// inherited, even when they are given none as their output: a script reading the output of `opendb desktop` would wait
/// for the app to close.
#[cfg(windows)]
fn keep_output_to_itself() {
    use std::os::windows::io::{AsRawHandle as _, RawHandle};

    const HANDLE_FLAG_INHERIT: u32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(object: RawHandle, mask: u32, flags: u32) -> i32;
    }

    for handle in [io::stdout().as_raw_handle(), io::stderr().as_raw_handle()] {
        // SAFETY: the handles of the output belong to this process until it ends, and only their inheritance changes.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Download a file, showing its progress, with the tools the installers use.
#[cfg(not(windows))]
fn download(url: &str, file: &Path) -> io::Result<()> {
    let script = r#"curl -fL --progress-bar -o "$2" "$1" || wget -q --show-progress -O "$2" "$1""#;
    let status = outside_appimage(&mut Command::new("sh"))
        .args(["-c", script, "sh", url])
        .arg(file)
        .status()?;

    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(url.to_owned()))
    }
}

#[cfg(windows)]
fn download(url: &str, file: &Path) -> io::Result<()> {
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "$ProgressPreference = 'SilentlyContinue'; \
             Invoke-WebRequest -UseBasicParsing -Uri $env:OPENDB_DOWNLOAD_URL -OutFile $env:OPENDB_DOWNLOAD_FILE",
        ])
        .env("OPENDB_DOWNLOAD_URL", url)
        .env("OPENDB_DOWNLOAD_FILE", file)
        .status()?;

    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(url.to_owned()))
    }
}

fn downloading(url: &str, locale: Locale) {
    println!("{}", locale.message("console.desktop.downloading", &[("url", url)]));
}

#[cfg(target_os = "linux")]
fn asset() -> Option<String> {
    Some(format!("opendb-desktop-{}.AppImage", platform()))
}

#[cfg(target_os = "linux")]
fn candidates() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();

    std::env::home_dir()
        .map(|home| home.join(".local").join("bin"))
        .into_iter()
        .chain(std::env::split_paths(&path))
        .map(|directory| directory.join(BINARY))
        .collect()
}

/// Put the AppImage in `~/.local/bin`, where the updates of the app replace it, and list it among the applications.
#[cfg(target_os = "linux")]
fn install(url: &str, locale: Locale) -> io::Result<()> {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    let home = std::env::home_dir().ok_or_else(|| io::Error::other("HOME"))?;
    let bin = home.join(".local").join("bin");
    let app = bin.join(BINARY);
    let partial = bin.join(format!(".{BINARY}.partial"));

    fs::create_dir_all(&bin)?;
    downloading(url, locale);
    download(url, &partial)?;
    fs::set_permissions(&partial, fs::Permissions::from_mode(0o755))?;
    fs::rename(&partial, &app)?;

    let share = home.join(".local").join("share");
    let icons = share.join("icons").join("hicolor").join("128x128").join("apps");
    let applications = share.join("applications");
    fs::create_dir_all(&icons)?;
    fs::create_dir_all(&applications)?;
    fs::write(
        icons.join(format!("{BINARY}.png")),
        include_bytes!("../../desktop/icons/128x128.png"),
    )?;
    fs::write(
        applications.join(format!("{BINARY}.desktop")),
        format!(
            "[Desktop Entry]\nType=Application\nName={PRODUCT}\nComment={}\nExec=\"{}\"\nIcon={BINARY}\n\
             Terminal=false\nCategories=Development;Database;\nStartupWMClass={BINARY}\n",
            locale.message("console.desktop.comment", &[]),
            app.display()
        ),
    )?;

    Ok(())
}

#[cfg(target_os = "macos")]
fn asset() -> Option<String> {
    Some(format!("opendb-desktop-{}.app.tar.gz", platform()))
}

#[cfg(target_os = "macos")]
fn candidates() -> Vec<PathBuf> {
    let app = format!("{PRODUCT}.app");

    [
        Some(PathBuf::from("/Applications")),
        std::env::home_dir().map(|home| home.join("Applications")),
    ]
    .into_iter()
    .flatten()
    .map(|directory| directory.join(&app))
    .collect()
}

/// Unpack the app in the Applications folder, or in the one of the user when it is not theirs to write in. Downloaded
/// so, without a browser, the app opens without the warning macOS shows for an app that is not notarized.
#[cfg(target_os = "macos")]
fn install(url: &str, locale: Locale) -> io::Result<()> {
    use std::fs;

    let archive = std::env::temp_dir().join(format!("{BINARY}.app.tar.gz"));
    downloading(url, locale);
    download(url, &archive)?;

    let shared = PathBuf::from("/Applications");
    let folder = if is_writable(&shared) {
        shared
    } else {
        let own = std::env::home_dir()
            .ok_or_else(|| io::Error::other("HOME"))?
            .join("Applications");
        fs::create_dir_all(&own)?;
        own
    };
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&folder)
        .status()?;
    let _ = fs::remove_file(&archive);

    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(folder.display().to_string()))
    }
}

#[cfg(target_os = "macos")]
fn is_writable(folder: &Path) -> bool {
    let probe = folder.join(format!(".{BINARY}.probe"));
    let writable = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(probe);

    writable
}

#[cfg(windows)]
fn asset() -> Option<String> {
    Some(format!("opendb-desktop-{}-setup.exe", platform()))
}

#[cfg(windows)]
fn candidates() -> Vec<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|folder| PathBuf::from(folder).join(PRODUCT).join(format!("{BINARY}.exe")))
        .into_iter()
        .collect()
}

/// Run the installer of the app silently: it installs it for the user, in their own folder, as the updates do.
#[cfg(windows)]
fn install(url: &str, locale: Locale) -> io::Result<()> {
    let installer = std::env::temp_dir().join(format!("{BINARY}-setup.exe"));
    downloading(url, locale);
    download(url, &installer)?;

    let status = Command::new(&installer).arg("/S").status()?;
    let _ = std::fs::remove_file(&installer);

    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(installer.display().to_string()))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn asset() -> Option<String> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn candidates() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn install(_: &str, _: Locale) -> io::Result<()> {
    Ok(())
}
