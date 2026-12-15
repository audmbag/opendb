use std::path::PathBuf;

use laravel::config::Section;

/// Which SSH servers the tunnels trust, and what of the user's SSH setup they read.
#[derive(Debug, Clone, Section)]
pub struct Ssh {
    /// The servers the user trusts for every SSH client: `~/.ssh/known_hosts` unless set. Only read.
    #[env("OPENDB_SSH_KNOWN_HOSTS")]
    pub known_hosts: Option<String>,
    /// The servers the user trusted in opendb, when it first met them: in the application's storage unless set.
    #[env("OPENDB_SSH_TRUSTED_HOSTS")]
    pub trusted_hosts: Option<String>,
    /// The user's SSH client configuration, for its aliases, `ProxyCommand` and `ProxyJump`: `~/.ssh/config` unless
    /// set. Only read.
    #[env("OPENDB_SSH_CONFIG")]
    pub config: Option<String>,
    /// The socket of the user's SSH agent, on Linux and macOS. An empty value means no agent.
    #[env("SSH_AUTH_SOCK")]
    pub agent_socket: Option<String>,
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

    pub fn config_file(&self) -> Option<PathBuf> {
        self.config
            .as_ref()
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".ssh").join("config")))
    }

    pub fn agent_socket(&self) -> Option<PathBuf> {
        self.agent_socket
            .as_deref()
            .filter(|socket| !socket.is_empty())
            .map(PathBuf::from)
    }
}
