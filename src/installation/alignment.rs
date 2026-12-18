//! The version of opendb on this computer. The command `opendb` and the desktop app share their data, so they always
//! run the same version: `opendb.version`, beside the data, names it. Whichever of them starts at another version moves
//! to it first, and a newer one that starts raises it, so that the other follows. Only `opendb self-update --rollback`
//! lowers it, and pins it until the next `opendb self-update`: meanwhile, neither counts as newer and the app does not
//! update itself.

use std::cmp::Ordering;
use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use super::{Installation, create_private_directory};

/// How often a running opendb looks at the version of the computer.
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// The version of the computer, and whether a rollback pinned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub version: String,
    pub pinned: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Alignment {
    /// This opendb is of the version of the computer.
    Aligned,
    /// This opendb is newer, or the computer has no version yet: it becomes the version of the computer.
    Newer,
    /// This opendb must first move to the version of the computer.
    MoveTo(String),
}

pub fn alignment(own: &str, target: Option<&Target>) -> Alignment {
    match target {
        None => Alignment::Newer,
        Some(target) if target.version == own => Alignment::Aligned,
        Some(target) if !target.pinned && compare(own, &target.version) == Ordering::Greater => Alignment::Newer,
        Some(target) => Alignment::MoveTo(target.version.clone()),
    }
}

impl Installation {
    fn target_file(&self) -> PathBuf {
        self.home.join("opendb.version")
    }

    fn command_file(&self) -> PathBuf {
        self.home.join("opendb.command")
    }

    pub fn target(&self) -> Option<Target> {
        let content = fs::read_to_string(self.target_file()).ok()?;
        let mut lines = content.lines().map(str::trim);
        let version = lines.next().filter(|version| !version.is_empty())?.to_owned();

        Some(Target {
            version,
            pinned: lines.any(|line| line == "pinned"),
        })
    }

    /// Make a version the one of the computer, at once: an opendb that reads it meanwhile finds the old one or the new.
    pub fn set_target(&self, version: &str, pinned: bool) -> io::Result<()> {
        create_private_directory(&self.home)?;

        let partial = self.target_file().with_extension("partial");
        let content = if pinned {
            format!("{version}\npinned\n")
        } else {
            format!("{version}\n")
        };
        fs::write(&partial, content)?;

        fs::rename(partial, self.target_file())
    }

    pub fn alignment(&self) -> Alignment {
        alignment(&self.version, self.target().as_ref())
    }

    /// Call `moved` once, from a thread of its own, when the version of the computer moves away from this one.
    pub fn watch_target(&self, moved: impl FnOnce(String) + Send + 'static) {
        let installation = self.clone();

        std::thread::spawn(move || {
            loop {
                std::thread::sleep(WATCH_INTERVAL);

                if let Alignment::MoveTo(version) = installation.alignment() {
                    moved(version);
                    return;
                }
            }
        });
    }

    /// Remember where the installers put the command, for the desktop app to bring it along when it updates.
    pub fn remember_command(&self) {
        let Some(directory) = self.install_directory() else {
            return;
        };
        let directory = directory.display().to_string();

        if fs::read_to_string(self.command_file()).ok().as_deref() != Some(directory.as_str()) {
            let _ = fs::write(self.command_file(), directory);
        }
    }

    /// The folder of the command, when it is installed and the desktop app should bring it to another version. A command
    /// that has not run since it learned to record its folder, as 0.2.0-beta.2 never does, is looked for where the
    /// installers put it by default.
    pub fn command_to_align(&self, version: &str) -> Option<PathBuf> {
        let directory = fs::read_to_string(self.command_file())
            .ok()
            .map(|directory| PathBuf::from(directory.trim()))
            .or_else(default_install_directory)?;
        let installed = fs::read_to_string(directory.join("current").join("VERSION")).ok()?;

        (installed.trim() != version).then_some(directory)
    }

    /// Hold the lock that lets one opendb at a time change the installed versions, until the file it returns closes.
    pub fn lock_updates(&self) -> io::Result<File> {
        create_private_directory(&self.home)?;

        let lock = File::create(self.home.join("opendb.update.lock"))?;
        lock.lock()?;

        Ok(lock)
    }
}

/// Where `install.sh` and `install.ps1` install the command, unless `OPENDB_INSTALL_DIR` says otherwise.
fn default_install_directory() -> Option<PathBuf> {
    if let Some(directory) = std::env::var_os("OPENDB_INSTALL_DIR").filter(|directory| !directory.is_empty()) {
        return Some(PathBuf::from(directory));
    }

    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|folder| PathBuf::from(folder).join("opendb"))
    } else {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join("share").join("opendb"))
    }
}

/// Compare two versions as semantic versioning does: `0.2.0-beta.10` is newer than `0.2.0-beta.9`, and `0.2.0` than
/// both.
pub fn compare(left: &str, right: &str) -> Ordering {
    let (left_core, left_pre) = parts(left);
    let (right_core, right_pre) = parts(right);

    left_core.cmp(&right_core).then_with(|| match (left_pre, right_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => left.cmp(&right),
    })
}

/// A part of a prerelease: a number comes before any text, as semantic versioning orders them.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Identifier {
    Number(u64),
    Text(String),
}

fn parts(version: &str) -> (Vec<u64>, Option<Vec<Identifier>>) {
    let version = version.trim().trim_start_matches('v');
    let version = version.split_once('+').map_or(version, |(version, _)| version);
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(core, pre)| (core, Some(pre)));

    let core = core.split('.').map(|number| number.parse().unwrap_or(0)).collect();
    let pre = pre.map(|pre| {
        pre.split('.')
            .map(|part| {
                part.parse()
                    .map_or_else(|_| Identifier::Text(part.to_owned()), Identifier::Number)
            })
            .collect()
    });

    (core, pre)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installation(version: &str) -> Installation {
        let root = std::env::temp_dir().join(format!("opendb-alignment-{}", laravel::str::ulid()));

        Installation {
            directory: root.join("versions").join(version),
            home: root.join("home"),
            version: version.to_owned(),
        }
    }

    fn target(version: &str, pinned: bool) -> Target {
        Target {
            version: version.to_owned(),
            pinned,
        }
    }

    #[test]
    fn versions_compare_as_semantic_versioning_orders_them() {
        assert_eq!(compare("0.2.0-beta.10", "0.2.0-beta.9"), Ordering::Greater);
        assert_eq!(compare("0.2.0", "0.2.0-beta.9"), Ordering::Greater);
        assert_eq!(compare("0.2.0-alpha.3", "0.2.0-beta.1"), Ordering::Less);
        assert_eq!(compare("0.10.0", "0.9.4"), Ordering::Greater);
        assert_eq!(compare("0.2.0-beta", "0.2.0-beta.1"), Ordering::Less);
        assert_eq!(compare("v0.2.0", "0.2.0"), Ordering::Equal);
    }

    #[test]
    fn an_older_opendb_moves_to_the_version_of_the_computer_and_a_newer_one_raises_it() {
        assert_eq!(alignment("0.2.0", None), Alignment::Newer);
        assert_eq!(alignment("0.2.0", Some(&target("0.2.0", false))), Alignment::Aligned);
        assert_eq!(alignment("0.2.1", Some(&target("0.2.0", false))), Alignment::Newer);
        assert_eq!(
            alignment("0.2.0", Some(&target("0.2.1", false))),
            Alignment::MoveTo("0.2.1".to_owned())
        );
    }

    #[test]
    fn a_rollback_brings_even_a_newer_opendb_back_to_its_version() {
        assert_eq!(
            alignment("0.2.1", Some(&target("0.2.0", true))),
            Alignment::MoveTo("0.2.0".to_owned())
        );
        assert_eq!(alignment("0.2.0", Some(&target("0.2.0", true))), Alignment::Aligned);
    }

    #[test]
    fn the_version_of_the_computer_is_kept_beside_the_data() {
        let installation = installation("0.2.0");

        assert_eq!(installation.target(), None);
        installation.set_target("0.2.1", true).unwrap();
        assert_eq!(installation.target(), Some(target("0.2.1", true)));
        installation.set_target("0.2.2", false).unwrap();
        assert_eq!(installation.target(), Some(target("0.2.2", false)));
        assert_eq!(installation.alignment(), Alignment::MoveTo("0.2.2".to_owned()));

        fs::remove_dir_all(installation.home.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_app_finds_the_command_to_bring_along_only_at_another_version() {
        let installation = installation("0.2.1");
        let command = installation.install_directory().unwrap().to_path_buf();
        fs::create_dir_all(command.join("current")).unwrap();
        fs::write(command.join("current").join("VERSION"), "0.2.0\n").unwrap();
        create_private_directory(&installation.home).unwrap();

        assert_eq!(installation.command_to_align("0.2.1"), None);
        installation.remember_command();
        assert_eq!(installation.command_to_align("0.2.1"), Some(command.clone()));
        assert_eq!(installation.command_to_align("0.2.0"), None);

        fs::remove_dir_all(command).unwrap();
    }
}
