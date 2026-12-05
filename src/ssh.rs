//! The tunnels to the databases reached through an SSH server: a local port forwarded to the database, each
//! connection to it going through a channel of one SSH session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::config::Section;
use laravel::container::singleton;
use laravel::db;
use laravel::prelude::*;
use russh::client::{self, Handle};
use russh::keys::agent::client::AgentClient;
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::config::ssh::Ssh;

/// How long a tunnel stays open once no connection goes through it.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the SSH server has to answer, so that an unreachable host fails quickly.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How the tunnel signs in to the SSH server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum SshAuth {
    /// The keys of the user's SSH agent, which keeps their passphrases.
    Agent,
    /// A private key file, with its passphrase if it has one.
    Key,
    Password,
}

/// The SSH server in front of a database, as its connection form saves it. The host may be an alias of
/// `~/.ssh/config`, whose host name and `ProxyCommand` apply.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, db::Json)]
pub struct SshSettings {
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    pub auth: SshAuth,
    pub id_file: Option<String>,
    pub passphrase: Option<String>,
    pub password: Option<String>,
}

impl SshSettings {
    /// Whether both sign in to the same server as the same user, the same way: with the same key file for a key.
    pub fn is_same_sign_in(&self, other: &SshSettings) -> bool {
        self.host.eq_ignore_ascii_case(&other.host)
            && self.port.unwrap_or(22) == other.port.unwrap_or(22)
            && self.user == other.user
            && self.auth == other.auth
            && (self.auth != SshAuth::Key || self.id_file == other.id_file)
    }
}

/// Why a tunnel could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum TunnelError {
    /// The server is met for the first time: the user may trust its key, by its fingerprint.
    #[error("The authenticity of the SSH server can't be established: its key fingerprint is {fingerprint}.")]
    UnknownHostKey { fingerprint: String },
    /// The reason the server or the network gave, shown as is.
    #[error("{0}")]
    Failed(String),
}

impl TunnelError {
    fn failed(error: impl ToString) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The open tunnels, one for each database and SSH server, shared by every request.
pub struct Tunnels {
    open: Arc<tokio::sync::Mutex<HashMap<TunnelKey, Arc<Tunnel>>>>,
    known_hosts: Option<PathBuf>,
    trusted_hosts: PathBuf,
}

#[singleton]
async fn tunnels(ssh: Section<Ssh>) -> laravel::Result<Tunnels> {
    Ok(Tunnels {
        open: Arc::default(),
        known_hosts: ssh.known_hosts(),
        trusted_hosts: ssh.trusted_hosts(),
    })
}

type TunnelKey = (SshSettings, String, u16);

impl Tunnels {
    /// The local port forwarded to `host:port` through the SSH server, opening the tunnel unless it is open already.
    /// A server met for the first time is trusted only if the user accepted its key's fingerprint, `trusted_key`.
    pub async fn forward(
        &self,
        ssh: &SshSettings,
        host: &str,
        port: u16,
        trusted_key: Option<&str>,
    ) -> Result<u16, TunnelError> {
        let key = (ssh.clone(), host.to_owned(), port);
        let mut open = self.open.lock().await;

        if let Some(tunnel) = open.get(&key).filter(|tunnel| !tunnel.session.is_closed()) {
            tunnel.activity.touch();

            return Ok(tunnel.port);
        }

        let server = Server {
            host: String::new(),
            port: 0,
            known_hosts: self.known_hosts.clone(),
            trusted_hosts: self.trusted_hosts.clone(),
            trusted_key: trusted_key.map(ToOwned::to_owned),
        };
        let tunnel = Arc::new(Tunnel::open(ssh, server, host, port).await?);

        open.insert(key.clone(), Arc::clone(&tunnel));
        tokio::spawn(close_when_idle(Arc::clone(&self.open), key, Arc::clone(&tunnel)));

        Ok(tunnel.port)
    }
}

/// Close the tunnel once no connection went through it for a while, or once its server left.
async fn close_when_idle(
    open: Arc<tokio::sync::Mutex<HashMap<TunnelKey, Arc<Tunnel>>>>,
    key: TunnelKey,
    tunnel: Arc<Tunnel>,
) {
    loop {
        tokio::time::sleep(IDLE_TIMEOUT / 2).await;

        let mut tunnels = open.lock().await;

        if !tunnel.session.is_closed() && !tunnel.activity.is_idle() {
            continue;
        }

        if tunnels.get(&key).is_some_and(|current| Arc::ptr_eq(current, &tunnel)) {
            tunnels.remove(&key);
        }

        drop(tunnels);
        tunnel.close().await;

        return;
    }
}

struct Tunnel {
    port: u16,
    session: Arc<Handle<Server>>,
    activity: Arc<Activity>,
    listener: JoinHandle<()>,
}

/// The connections going through a tunnel, and when the last one ended.
struct Activity {
    connections: AtomicUsize,
    last_used: Mutex<Instant>,
}

impl Activity {
    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Instant::now();
    }

    fn is_idle(&self) -> bool {
        let last_used = *self.last_used.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        self.connections.load(Ordering::SeqCst) == 0 && last_used.elapsed() >= IDLE_TIMEOUT
    }
}

/// Counts a connection for as long as it goes through the tunnel.
struct InUse(Arc<Activity>);

impl InUse {
    fn new(activity: &Arc<Activity>) -> Self {
        activity.connections.fetch_add(1, Ordering::SeqCst);

        Self(Arc::clone(activity))
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.0.touch();
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Tunnel {
    async fn open(ssh: &SshSettings, server: Server, host: &str, port: u16) -> Result<Self, TunnelError> {
        let session = Arc::new(connect(ssh, server).await?);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(TunnelError::failed)?;
        let local_port = listener.local_addr().map_err(TunnelError::failed)?.port();
        let activity = Arc::new(Activity {
            connections: AtomicUsize::new(0),
            last_used: Mutex::new(Instant::now()),
        });

        let listener = tokio::spawn({
            let session = Arc::clone(&session);
            let activity = Arc::clone(&activity);
            let host = host.to_owned();

            async move {
                while let Ok((mut socket, origin)) = listener.accept().await {
                    let session = Arc::clone(&session);
                    let in_use = InUse::new(&activity);
                    let host = host.clone();

                    tokio::spawn(async move {
                        let channel = session
                            .channel_open_direct_tcpip(
                                host,
                                u32::from(port),
                                origin.ip().to_string(),
                                u32::from(origin.port()),
                            )
                            .await;

                        if let Ok(channel) = channel {
                            let mut stream = channel.into_stream();
                            let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                        }

                        drop(in_use);
                    });
                }
            }
        });

        Ok(Self {
            port: local_port,
            session,
            activity,
            listener,
        })
    }

    async fn close(&self) {
        self.listener.abort();
        let _ = self
            .session
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
    }
}

/// Reach the SSH server with the settings of the form, over those of `~/.ssh/config` for the same host.
async fn connect(ssh: &SshSettings, mut server: Server) -> Result<Handle<Server>, TunnelError> {
    let mut config = russh_config::parse_home(&ssh.host).unwrap_or_else(|_| russh_config::Config::default(&ssh.host));

    if let Some(port) = ssh.port {
        config.host_config.port = Some(port);
    }

    config.user = Some(ssh.user.clone());
    server.host = config.host().to_owned();
    server.port = config.port();

    let timed_out = || {
        TunnelError::Failed(format!(
            "ssh: connect to host {} port {}: Connection timed out",
            config.host(),
            config.port()
        ))
    };

    let mut session = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let stream = config.stream().await.map_err(TunnelError::failed)?;
        let client_config = Arc::new(client::Config {
            nodelay: true,
            keepalive_interval: Some(Duration::from_secs(30)),
            ..Default::default()
        });

        client::connect_stream(client_config, stream, server)
            .await
            .map_err(|error| match error {
                ServerError::UnknownHostKey(fingerprint) => TunnelError::UnknownHostKey { fingerprint },
                error => TunnelError::failed(error),
            })
    })
    .await
    .map_err(|_| timed_out())??;

    let user = config.user();
    let signed_in = match ssh.auth {
        SshAuth::Password => session
            .authenticate_password(&user, ssh.password.clone().unwrap_or_default())
            .await
            .map_err(TunnelError::failed)?
            .success(),
        SshAuth::Key => {
            let id_file = ssh.id_file.as_deref().unwrap_or_default();
            let key = keys::load_secret_key(id_file, ssh.passphrase.as_deref())
                .map_err(|error| TunnelError::Failed(format!("{id_file}: {error}")))?;
            let hash = session
                .best_supported_rsa_hash()
                .await
                .map_err(TunnelError::failed)?
                .flatten();

            session
                .authenticate_publickey(&user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
                .map_err(TunnelError::failed)?
                .success()
        }
        SshAuth::Agent => sign_in_with_agent(&mut session, &user).await?,
    };

    if !signed_in {
        return Err(TunnelError::Failed(format!(
            "{user}@{}: Permission denied.",
            config.host()
        )));
    }

    Ok(session)
}

/// Try each key of the SSH agent in turn, as `ssh` does.
async fn sign_in_with_agent(session: &mut Handle<Server>, user: &str) -> Result<bool, TunnelError> {
    let mut agent = agent().await?;
    let identities = agent.request_identities().await.map_err(TunnelError::failed)?;
    let hash = session
        .best_supported_rsa_hash()
        .await
        .map_err(TunnelError::failed)?
        .flatten();

    for identity in identities {
        let keys::agent::AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let signed_in = session
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
            .map_err(TunnelError::failed)?;

        if signed_in.success() {
            return Ok(true);
        }
    }

    Ok(false)
}

#[cfg(unix)]
async fn agent() -> Result<AgentClient<Box<dyn keys::agent::client::AgentStream + Send + Unpin>>, TunnelError> {
    AgentClient::connect_env()
        .await
        .map(AgentClient::dynamic)
        .map_err(|error| TunnelError::Failed(format!("SSH agent: {error}")))
}

/// The agent of OpenSSH for Windows, or else Pageant.
#[cfg(windows)]
async fn agent() -> Result<AgentClient<Box<dyn keys::agent::client::AgentStream + Send + Unpin>>, TunnelError> {
    match AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
        Ok(agent) => Ok(agent.dynamic()),
        Err(_) => AgentClient::connect_pageant()
            .await
            .map(AgentClient::dynamic)
            .map_err(|error| TunnelError::Failed(format!("SSH agent: {error}"))),
    }
}

/// The SSH server, trusted when `~/.ssh/known_hosts` or opendb's own list holds its key, or when the user accepted
/// its fingerprint: opendb then remembers it. A key that changed is never trusted.
struct Server {
    host: String,
    port: u16,
    known_hosts: Option<PathBuf>,
    trusted_hosts: PathBuf,
    trusted_key: Option<String>,
}

#[derive(Debug, thiserror::Error)]
enum ServerError {
    #[error(transparent)]
    Ssh(#[from] russh::Error),
    #[error("unknown host key {0}")]
    UnknownHostKey(String),
    #[error("Host key verification failed: {0}")]
    HostKey(String),
}

impl Server {
    fn knows(&self, key: &PublicKey) -> Result<bool, ServerError> {
        for list in self.known_hosts.iter().chain([&self.trusted_hosts]) {
            if !list.is_file() {
                continue;
            }

            match keys::check_known_hosts_path(&self.host, self.port, key, list) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(keys::Error::KeyChanged { line }) => {
                    return Err(ServerError::HostKey(format!(
                        "the key of {} changed since line {line} of {}. It may be an attack, or the server was \
                         reinstalled: check with its administrator.",
                        self.host,
                        list.display()
                    )));
                }
                Err(error) => return Err(ServerError::HostKey(format!("{}: {error}", list.display()))),
            }
        }

        Ok(false)
    }
}

impl client::Handler for Server {
    type Error = ServerError;

    async fn check_server_key(&mut self, server_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = server_key else {
            return Err(ServerError::HostKey(format!("{} sent a certificate", self.host)));
        };

        if self.knows(key)? {
            return Ok(true);
        }

        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();

        if self.trusted_key.as_deref() != Some(fingerprint.as_str()) {
            return Err(ServerError::UnknownHostKey(fingerprint));
        }

        keys::known_hosts::learn_known_hosts_path(&self.host, self.port, key, &self.trusted_hosts)
            .map_err(|error| ServerError::HostKey(format!("{}: {error}", self.trusted_hosts.display())))?;

        Ok(true)
    }
}
