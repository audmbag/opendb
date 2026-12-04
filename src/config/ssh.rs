use std::path::PathBuf;

use laravel::config::Section;

/// Which SSH servers the tunnels trust.
#[derive(Debug, Clone, Section)]
pub struct Ssh {
    /// The servers the user trusts for every SSH client: `~/.ssh/known_hosts` unless set. Only read.
    #[env("OPENDB_SSH_KNOWN_HOSTS")]
    pub known_hosts: Option<String>,
    /// The servers the user trusted in opendb, when it first met them: in the application's storage unless set.
    #[env("OPENDB_SSH_TRUSTED_HOSTS")]
    pub trusted_hosts: Option<String>,
}

impl Ssh {
    pub fn known_hosts(&self) -> Option<PathBuf> {
        self.known_hosts
            .as_ref()
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".ssh").join("known_hosts")))
    }

    pub fn trusted_hosts(&self) -> PathBuf {
        self.trusted_hosts.as_ref().map_or_else(
            || laravel::config().app.storage_path("app/ssh/known_hosts"),
            PathBuf::from,
        )
    }
}
