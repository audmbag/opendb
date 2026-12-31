//! The tunnels to the databases reached through an SSH server: a local port forwarded to the database, each
//! connection to it going through a channel of one SSH session. The server may be reached through jump hosts, as the
//! `ProxyJump` of `~/.ssh/config` says.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::config::Section;
use laravel::container::singleton;
use laravel::db;
use laravel::prelude::*;
use russh::client::{self, Handle};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::{self, Certificate, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::config::ssh::Ssh;

/// How long a tunnel stays open once no connection goes through it.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long each SSH server has to answer, so that an unreachable host fails quickly.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How many jump hosts the way to a server may go through, the jump hosts of the jump hosts included: a `ProxyJump`
/// that leads back to itself ends there.
const MAX_JUMPS: usize = 8;

/// The key files `ssh` tries when the configuration names none, in its order.
const DEFAULT_ID_FILES: [&str; 3] = ["id_rsa", "id_ecdsa", "id_ed25519"];

/// What to do when Windows runs no SSH agent: its service is installed, but disabled.
#[cfg(windows)]
const NO_AGENT: &str = "SSH agent: neither the agent of OpenSSH nor Pageant is running. To start the one of OpenSSH, \
run in PowerShell as an administrator: Set-Service ssh-agent -StartupType Automatic; Start-Service ssh-agent. Then add \
your key with ssh-add.";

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
/// `~/.ssh/config`, whose host name, `ProxyCommand` and `ProxyJump` apply.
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
    /// A server of the way is met for the first time: the user may trust its key, by its fingerprint.
    #[error("The authenticity of the SSH server {server} can't be established: its key fingerprint is {fingerprint}.")]
    UnknownHostKey { server: String, fingerprint: String },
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
    config_file: Option<PathBuf>,
    agent_socket: Option<PathBuf>,
}

#[singleton]
async fn tunnels(ssh: Section<Ssh>) -> laravel::Result<Tunnels> {
    Ok(Tunnels {
        open: Arc::default(),
        known_hosts: ssh.known_hosts(),
        trusted_hosts: ssh.trusted_hosts(),
        config_file: ssh.config_file(),
        agent_socket: ssh.agent_socket(),
    })
}

type TunnelKey = (SshSettings, String, u16);

impl Tunnels {
    /// The local port forwarded to `host:port` through the SSH server, opening the tunnel unless it is open already.
    /// A server met for the first time, the SSH server or one of its jump hosts, is trusted only if the user accepted
    /// its key's fingerprint, `trusted_key`.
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

        let way = Way {
            form: ssh,
            known_hosts: self.known_hosts.as_deref(),
            trusted_hosts: &self.trusted_hosts,
            trusted_key,
            config_file: self.config_file.as_deref(),
            agent_socket: self.agent_socket.as_deref(),
        };
        let tunnel = Arc::new(Tunnel::open(&way, host, port).await?);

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
    /// The sessions of the jump hosts the session goes through, from the last one: they end with it.
    jumps: Vec<Handle<Server>>,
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
    async fn open(way: &Way<'_>, host: &str, port: u16) -> Result<Self, TunnelError> {
        let (session, jumps) = way.connect().await?;
        let session = Arc::new(session);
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
            jumps,
            activity,
            listener,
        })
    }

    async fn close(&self) {
        self.listener.abort();

        for session in std::iter::once(self.session.as_ref()).chain(self.jumps.iter().rev()) {
            let _ = session.disconnect(russh::Disconnect::ByApplication, "", "en").await;
        }
    }
}

/// A connection to an SSH server, whatever carries it: TCP, a `ProxyCommand`, or a channel of a jump host.
trait Transport: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Transport for T {}

/// One jump host of a `ProxyJump`: `[user@]host[:port]`, or the same as an `ssh://` address.
#[derive(Debug, PartialEq, Eq)]
struct Jump {
    user: Option<String>,
    host: String,
    port: Option<u16>,
}

impl Jump {
    /// The jump hosts of a `ProxyJump`, in their order.
    fn list(proxy_jump: &str) -> Result<Vec<Self>, TunnelError> {
        proxy_jump
            .split(',')
            .map(str::trim)
            .filter(|jump| !jump.is_empty())
            .map(|jump| {
                Self::parse(jump).ok_or_else(|| TunnelError::Failed(format!("ProxyJump: invalid jump host {jump}")))
            })
            .collect()
    }

    fn parse(jump: &str) -> Option<Self> {
        let jump = jump.strip_prefix("ssh://").unwrap_or(jump);
        let (user, address) = match jump.rsplit_once('@') {
            Some((user, address)) => (Some(user.to_owned()).filter(|user| !user.is_empty()), address),
            None => (None, jump),
        };
        let (host, port) = match address.strip_prefix('[') {
            Some(bracketed) => {
                let (host, rest) = bracketed.split_once(']')?;

                (host, rest.strip_prefix(':'))
            }
            None if address.matches(':').count() == 1 => {
                let (host, port) = address.split_once(':')?;

                (host, Some(port))
            }
            None => (address, None),
        };
        let port = match port {
            Some(port) => Some(port.parse().ok()?),
            None => None,
        };

        (!host.is_empty()).then(|| Self {
            user,
            host: host.to_owned(),
            port,
        })
    }
}

/// What reaching the SSH server of a form needs: the user's SSH configuration and agent, and the servers trusted.
struct Way<'a> {
    form: &'a SshSettings,
    known_hosts: Option<&'a Path>,
    trusted_hosts: &'a Path,
    trusted_key: Option<&'a str>,
    config_file: Option<&'a Path>,
    #[cfg_attr(
        not(unix),
        expect(dead_code, reason = "Windows reaches its agent through a named pipe")
    )]
    agent_socket: Option<&'a Path>,
}

impl Way<'_> {
    /// The server of the form, signed in to as the form says, with the sessions of the jump hosts it goes through,
    /// from the first one. The form has the last word on the port and the user, over `~/.ssh/config`.
    async fn connect(&self) -> Result<(Handle<Server>, Vec<Handle<Server>>), TunnelError> {
        let mut config = self.config(&self.form.host);

        if let Some(port) = self.form.port {
            config.host_config.port = Some(port);
        }

        config.user = Some(self.form.user.clone());

        let mut jumps = Vec::new();
        let transport = self.transport(&config, &mut jumps, 0).await?;
        let mut session = self.handshake(&config, transport).await?;
        let user = config.user();
        let signed_in = match self.form.auth {
            SshAuth::Password => session
                .authenticate_password(&user, self.form.password.clone().unwrap_or_default())
                .await
                .map_err(TunnelError::failed)?
                .success(),
            SshAuth::Key => {
                let id_file = self.form.id_file.as_deref().unwrap_or_default();
                let key = keys::load_secret_key(id_file, self.form.passphrase.as_deref())
                    .map_err(|error| TunnelError::Failed(format!("{id_file}: {error}")))?;

                sign_in_with_key(&mut session, &user, key, Path::new(id_file)).await?
            }
            SshAuth::Agent => sign_in_with_agent(&mut session, &user, &mut self.agent().await?).await?,
        };

        if !signed_in {
            return Err(permission_denied(&user, &config));
        }

        Ok((session, jumps))
    }

    /// The settings of `~/.ssh/config` for the host, none when it has no such file or cannot read it.
    fn config(&self, host: &str) -> russh_config::Config {
        self.config_file
            .filter(|file| file.is_file())
            .and_then(|file| russh_config::parse_path(file, host).ok())
            .unwrap_or_else(|| russh_config::Config::default(host))
    }

    /// The way to the server: its `ProxyCommand`, else its jump hosts, else TCP. The sessions of the jump hosts are
    /// added to `jumps`; `depth` counts those already gone through.
    async fn transport(
        &self,
        config: &russh_config::Config,
        jumps: &mut Vec<Handle<Server>>,
        depth: usize,
    ) -> Result<Box<dyn Transport>, TunnelError> {
        let mut config = config.clone();
        let is_none = |value: &String| value.eq_ignore_ascii_case("none");

        config.host_config.proxy_command = config.host_config.proxy_command.filter(|command| !is_none(command));

        let proxy_jump = match config.host_config.proxy_command {
            Some(_) => None,
            None => config.host_config.proxy_jump.clone().filter(|jump| !is_none(jump)),
        };

        let Some(proxy_jump) = proxy_jump else {
            let stream = tokio::time::timeout(CONNECT_TIMEOUT, config.stream())
                .await
                .map_err(|_| timed_out(&config))?
                .map_err(TunnelError::failed)?;

            return Ok(Box::new(stream));
        };

        let hops = Jump::list(&proxy_jump)?;

        if depth + hops.len() > MAX_JUMPS {
            return Err(TunnelError::Failed(format!(
                "ProxyJump: more than {MAX_JUMPS} jump hosts to reach {}",
                config.host()
            )));
        }

        let mut session: Option<Handle<Server>> = None;

        for hop in &hops {
            let hop_config = self.jump_config(hop);
            let transport = match session.take() {
                None => Box::pin(self.transport(&hop_config, jumps, depth + hops.len())).await?,
                Some(previous) => {
                    let channel = open_channel(&previous, &hop_config).await?;

                    jumps.push(previous);
                    channel
                }
            };

            session = Some(self.sign_in_to_jump(&hop_config, transport).await?);
        }

        let last = session.ok_or_else(|| TunnelError::Failed("ProxyJump: no jump host".to_owned()))?;
        let channel = open_channel(&last, &config).await?;

        jumps.push(last);

        Ok(channel)
    }

    /// The settings of a jump host: those of `~/.ssh/config` for its name, its user and port coming first.
    fn jump_config(&self, jump: &Jump) -> russh_config::Config {
        let mut config = self.config(&jump.host);

        if let Some(port) = jump.port {
            config.host_config.port = Some(port);
        }

        if jump.user.is_some() {
            config.user.clone_from(&jump.user);
        }

        config
    }

    /// The SSH session, once the server proved it is a trusted one.
    async fn handshake(
        &self,
        config: &russh_config::Config,
        transport: Box<dyn Transport>,
    ) -> Result<Handle<Server>, TunnelError> {
        let server = Server {
            host: config.host().to_owned(),
            port: config.port(),
            known_hosts: self.known_hosts.map(Path::to_path_buf),
            trusted_hosts: self.trusted_hosts.to_path_buf(),
            trusted_key: self.trusted_key.map(ToOwned::to_owned),
        };
        let client_config = Arc::new(client::Config {
            nodelay: true,
            keepalive_interval: Some(Duration::from_secs(30)),
            ..Default::default()
        });

        tokio::time::timeout(
            CONNECT_TIMEOUT,
            client::connect_stream(client_config, transport, server),
        )
        .await
        .map_err(|_| timed_out(config))?
        .map_err(|error| match error {
            ServerError::UnknownHostKey { server, fingerprint } => TunnelError::UnknownHostKey { server, fingerprint },
            error => TunnelError::failed(error),
        })
    }

    /// Sign in to a jump host as `ssh` would without asking anything: with the keys of the agent, then the key files
    /// `~/.ssh/config` gives it, or the usual ones of `~/.ssh`, each with its certificate. The key of the form, when
    /// it has one, is tried last: the same key often opens both.
    async fn sign_in_to_jump(
        &self,
        config: &russh_config::Config,
        transport: Box<dyn Transport>,
    ) -> Result<Handle<Server>, TunnelError> {
        let mut session = self.handshake(config, transport).await?;
        let user = config.user();

        if let Ok(mut agent) = self.agent().await
            && sign_in_with_agent(&mut session, &user, &mut agent)
                .await
                .unwrap_or(false)
        {
            return Ok(session);
        }

        let id_files = config.host_config.identity_file.clone().unwrap_or_else(|| {
            std::env::home_dir()
                .map(|home| {
                    DEFAULT_ID_FILES
                        .iter()
                        .map(|name| home.join(".ssh").join(name))
                        .collect()
                })
                .unwrap_or_default()
        });
        let keys = id_files
            .into_iter()
            .filter_map(|id_file| Some((keys::load_secret_key(&id_file, None).ok()?, id_file)))
            .chain(
                self.form
                    .id_file
                    .as_deref()
                    .filter(|_| self.form.auth == SshAuth::Key)
                    .and_then(|id_file| {
                        let key = keys::load_secret_key(id_file, self.form.passphrase.as_deref()).ok()?;

                        Some((key, PathBuf::from(id_file)))
                    }),
            );

        for (key, id_file) in keys {
            if sign_in_with_key(&mut session, &user, key, &id_file).await? {
                return Ok(session);
            }
        }

        Err(permission_denied(&user, config))
    }

    #[cfg(unix)]
    async fn agent(
        &self,
    ) -> Result<AgentClient<Box<dyn keys::agent::client::AgentStream + Send + Unpin>>, TunnelError> {
        let socket = self
            .agent_socket
            .ok_or_else(|| TunnelError::Failed("SSH agent: SSH_AUTH_SOCK is not set".to_owned()))?;

        AgentClient::connect_uds(socket)
            .await
            .map(AgentClient::dynamic)
            .map_err(|error| TunnelError::Failed(format!("SSH agent: {error}")))
    }

    /// The agent of OpenSSH for Windows, or else Pageant.
    #[cfg(windows)]
    async fn agent(
        &self,
    ) -> Result<AgentClient<Box<dyn keys::agent::client::AgentStream + Send + Unpin>>, TunnelError> {
        match AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
            Ok(agent) => Ok(agent.dynamic()),
            // The connection to Pageant succeeds without it: only its first answer tells whether it runs.
            Err(_) => {
                let no_agent = |_| TunnelError::Failed(NO_AGENT.to_owned());
                let mut agent = AgentClient::connect_pageant().await.map_err(no_agent)?;
                agent.request_identities().await.map_err(no_agent)?;

                Ok(agent.dynamic())
            }
        }
    }
}

/// A channel of the session to the next server, as the transport of its own session.
async fn open_channel(
    session: &Handle<Server>,
    next: &russh_config::Config,
) -> Result<Box<dyn Transport>, TunnelError> {
    let channel = tokio::time::timeout(
        CONNECT_TIMEOUT,
        session.channel_open_direct_tcpip(next.host(), u32::from(next.port()), "127.0.0.1", 0),
    )
    .await
    .map_err(|_| timed_out(next))?
    .map_err(|error| TunnelError::Failed(format!("channel to {} port {}: {error}", next.host(), next.port())))?;

    Ok(Box::new(channel.into_stream()))
}

fn timed_out(config: &russh_config::Config) -> TunnelError {
    TunnelError::Failed(format!(
        "ssh: connect to host {} port {}: Connection timed out",
        config.host(),
        config.port()
    ))
}

fn permission_denied(user: &str, config: &russh_config::Config) -> TunnelError {
    TunnelError::Failed(format!("{user}@{}: Permission denied.", config.host()))
}

/// Sign in with a key, and first with its certificate when `<key file>-cert.pub` lies beside it, as `ssh` does.
async fn sign_in_with_key(
    session: &mut Handle<Server>,
    user: &str,
    key: PrivateKey,
    id_file: &Path,
) -> Result<bool, TunnelError> {
    let key = Arc::new(key);
    let hash = session
        .best_supported_rsa_hash()
        .await
        .map_err(TunnelError::failed)?
        .flatten();

    if let Some(certificate) = certificate_of(id_file, key.public_key()) {
        let signed_in = session
            .authenticate_openssh_cert(user, PrivateKeyWithHashAlg::new(Arc::clone(&key), hash), certificate)
            .await
            .map_err(TunnelError::failed)?;

        if signed_in.success() {
            return Ok(true);
        }
    }

    Ok(session
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(key, hash))
        .await
        .map_err(TunnelError::failed)?
        .success())
}

/// The certificate of the key, `<key file>-cert.pub`, when there is one and it certifies this very key.
fn certificate_of(id_file: &Path, key: &PublicKey) -> Option<Certificate> {
    let mut file = id_file.as_os_str().to_owned();

    file.push("-cert.pub");

    keys::load_openssh_certificate(PathBuf::from(file))
        .ok()
        .filter(|certificate| certificate.public_key() == key.key_data())
}

/// Try each key and certificate of the SSH agent in turn, as `ssh` does.
async fn sign_in_with_agent(
    session: &mut Handle<Server>,
    user: &str,
    agent: &mut AgentClient<Box<dyn keys::agent::client::AgentStream + Send + Unpin>>,
) -> Result<bool, TunnelError> {
    let identities = agent.request_identities().await.map_err(TunnelError::failed)?;
    let hash = session
        .best_supported_rsa_hash()
        .await
        .map_err(TunnelError::failed)?
        .flatten();

    for identity in identities {
        let signed_in = match identity {
            AgentIdentity::PublicKey { key, .. } => session.authenticate_publickey_with(user, key, hash, agent).await,
            AgentIdentity::Certificate { certificate, .. } => {
                session
                    .authenticate_certificate_with(user, certificate, hash, agent)
                    .await
            }
        }
        .map_err(TunnelError::failed)?;

        if signed_in.success() {
            return Ok(true);
        }
    }

    Ok(false)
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
    #[error("unknown host key {fingerprint} of {server}")]
    UnknownHostKey { server: String, fingerprint: String },
    #[error("Host key verification failed: {0}")]
    HostKey(String),
}

impl Server {
    /// The server as `ssh` names it: its host, followed by its port when it is not the usual one.
    fn name(&self) -> String {
        match self.port {
            22 => self.host.clone(),
            port if self.host.contains(':') => format!("[{}]:{port}", self.host),
            port => format!("{}:{port}", self.host),
        }
    }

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
            return Err(ServerError::UnknownHostKey {
                server: self.name(),
                fingerprint,
            });
        }

        keys::known_hosts::learn_known_hosts_path(&self.host, self.port, key, &self.trusted_hosts)
            .map_err(|error| ServerError::HostKey(format!("{}: {error}", self.trusted_hosts.display())))?;

        Ok(true)
    }
}
