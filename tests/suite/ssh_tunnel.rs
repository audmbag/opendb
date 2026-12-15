use std::path::PathBuf;
use std::sync::Arc;

use app::config::ssh::Ssh;
use app::models::User;
use app::ssh::{SshAuth, SshSettings, TunnelError, Tunnels};
use laravel::Application;
use laravel::testing::prelude::*;
use russh::Channel;
use russh::keys::ssh_key::certificate::{self, CertType};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::{Certificate, LineEnding};
use russh::keys::{HashAlg, PrivateKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const USER: &str = "opendb";
const PASSWORD: &str = "secret";

/// No server is known yet: the user's `known_hosts` does not exist, and opendb's own list is empty. The user has no
/// SSH agent, and an SSH configuration of their own, which a test writes.
fn ssh_app() -> Application {
    let folder = std::env::temp_dir().join(format!("opendb-ssh-{}", laravel::str::ulid()));

    app::testing::configure()
        .with_env(
            "OPENDB_SSH_KNOWN_HOSTS",
            folder.join("user_known_hosts").to_string_lossy().into_owned(),
        )
        .with_env(
            "OPENDB_SSH_TRUSTED_HOSTS",
            folder.join("known_hosts").to_string_lossy().into_owned(),
        )
        .with_env(
            "OPENDB_SSH_CONFIG",
            folder.join("config").to_string_lossy().into_owned(),
        )
        .with_env("SSH_AUTH_SOCK", "")
        .create()
}

fn write_ssh_config(config: &str) {
    let file = laravel::config()
        .section::<Ssh>()
        .config_file()
        .expect("the tests set an SSH configuration");

    std::fs::create_dir_all(file.parent().expect("the file is in a folder")).expect("the folder is writable");
    std::fs::write(file, config).expect("the folder is writable");
}

fn key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

fn fingerprint(key: &PrivateKey) -> String {
    key.public_key().fingerprint(HashAlg::Sha256).to_string()
}

/// The user's key, in a file of its own.
fn id_file() -> PathBuf {
    key_file(&key(2))
}

fn key_file(key: &PrivateKey) -> PathBuf {
    let path = std::env::temp_dir().join(format!("opendb-id-{}", laravel::str::ulid()));

    std::fs::write(
        &path,
        key.to_openssh(LineEnding::LF).expect("the key encodes").as_bytes(),
    )
    .expect("the temporary folder is writable");

    path
}

/// The authority whose certificates the SSH server accepts.
fn certificate_authority() -> PrivateKey {
    key(6)
}

/// A certificate of the authority for the key, to sign in as `opendb`.
fn certificate(key: &PrivateKey) -> Certificate {
    let mut builder = certificate::Builder::new([7; 16], key.public_key().key_data().clone(), 0, u64::MAX)
        .expect("the validity is valid");

    builder
        .cert_type(CertType::User)
        .and_then(|builder| builder.key_id("opendb-test"))
        .and_then(|builder| builder.valid_principal(USER))
        .expect("the certificate is valid");
    builder.sign(&certificate_authority()).expect("the authority signs")
}

/// A server that answers each line with the same line, as the database behind the SSH server.
async fn echo_server() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port is free");
    let port = listener.local_addr().expect("the port is bound").port();

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut reader, mut writer) = socket.split();
                let _ = tokio::io::copy(&mut reader, &mut writer).await;
            });
        }
    });

    port
}

/// An SSH server that lets in `opendb` with its password, its key or a certificate of the authority, and forwards
/// connections where it is asked.
async fn ssh_server() -> u16 {
    ssh_server_with_key(key(1)).await
}

async fn ssh_server_with_key(host_key: PrivateKey) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port is free");
    let port = listener.local_addr().expect("the port is bound").port();
    let config = Arc::new(server::Config {
        keys: vec![host_key],
        auth_rejection_time: std::time::Duration::ZERO,
        ..Default::default()
    });

    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let config = Arc::clone(&config);

            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, socket, SshServer).await {
                    let _ = session.await;
                }
            });
        }
    });

    port
}

struct SshServer;

impl server::Handler for SshServer {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == USER && password == PASSWORD {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey(&mut self, user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        Ok(if user == USER && *key.public_key == *self::key(2).public_key() {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_openssh_certificate(&mut self, user: &str, certificate: &Certificate) -> Result<Auth, Self::Error> {
        let authority = certificate_authority().public_key().fingerprint(HashAlg::Sha256);
        let valid = certificate.validate([&authority]).is_ok()
            && certificate.valid_principals().iter().any(|principal| principal == user);

        Ok(if user == USER && valid {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _origin: &str,
        _origin_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Ok(mut target) = TcpStream::connect((host, u16::try_from(port).unwrap_or(0))).await else {
            return Ok(());
        };

        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
        });

        Ok(())
    }
}

fn with_password(port: u16, password: &str) -> SshSettings {
    SshSettings {
        host: "127.0.0.1".to_owned(),
        port: Some(port),
        user: USER.to_owned(),
        auth: SshAuth::Password,
        id_file: None,
        passphrase: None,
        password: Some(password.to_owned()),
    }
}

async fn echo_through(local_port: u16) -> String {
    let mut socket = TcpStream::connect(("127.0.0.1", local_port))
        .await
        .expect("the tunnel listens");
    let mut answer = [0; 4];

    socket.write_all(b"ping").await.expect("the tunnel accepts data");
    socket.read_exact(&mut answer).await.expect("the tunnel answers");

    String::from_utf8_lossy(&answer).into_owned()
}

#[laravel::test(app = ssh_app)]
async fn a_server_met_for_the_first_time_is_trusted_only_by_its_fingerprint(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let ssh = with_password(ssh_server().await, PASSWORD);
    let echo = echo_server().await;

    let refused = tunnels.forward(&ssh, "127.0.0.1", echo, None).await;
    assert!(
        matches!(&refused, Err(TunnelError::UnknownHostKey { fingerprint, .. }) if *fingerprint == self::fingerprint(&key(1))),
        "{refused:?}"
    );

    let wrong = tunnels.forward(&ssh, "127.0.0.1", echo, Some("SHA256:another")).await;
    assert!(matches!(wrong, Err(TunnelError::UnknownHostKey { .. })));

    let port = tunnels
        .forward(&ssh, "127.0.0.1", echo, Some(&fingerprint(&key(1))))
        .await
        .expect("the trusted server opens the tunnel");
    assert_eq!(echo_through(port).await, "ping");

    // The server is remembered: another tunnel to it needs no fingerprint.
    let other = tunnels.forward(&ssh, "127.0.0.1", echo_server().await, None).await;
    assert!(other.is_ok(), "{other:?}");

    Ok(())
}

#[laravel::test(app = ssh_app)]
async fn the_tunnel_signs_in_with_a_key_file_and_is_reused(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let ssh = SshSettings {
        auth: SshAuth::Key,
        id_file: Some(id_file().to_string_lossy().into_owned()),
        password: None,
        ..with_password(ssh_server().await, PASSWORD)
    };
    let echo = echo_server().await;
    let trusted = fingerprint(&key(1));

    let port = tunnels
        .forward(&ssh, "127.0.0.1", echo, Some(&trusted))
        .await
        .expect("the key signs in");
    assert_eq!(echo_through(port).await, "ping");
    assert_eq!(echo_through(port).await, "ping");

    let again = tunnels
        .forward(&ssh, "127.0.0.1", echo, None)
        .await
        .expect("the tunnel is open");
    assert_eq!(again, port);

    Ok(())
}

#[laravel::test(app = ssh_app)]
async fn the_tunnel_signs_in_with_the_certificate_beside_the_key(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    // The server knows only the authority: the key alone is refused.
    let key = key(5);
    let id_file = key_file(&key);
    let ssh = SshSettings {
        auth: SshAuth::Key,
        id_file: Some(id_file.to_string_lossy().into_owned()),
        password: None,
        ..with_password(ssh_server().await, PASSWORD)
    };
    let echo = echo_server().await;
    let trusted = fingerprint(&self::key(1));

    let refused = tunnels.forward(&ssh, "127.0.0.1", echo, Some(&trusted)).await;
    assert!(matches!(&refused, Err(TunnelError::Failed(message)) if message.contains("Permission denied")));

    let mut certificate_file = id_file.into_os_string();
    certificate_file.push("-cert.pub");
    std::fs::write(&certificate_file, certificate(&key).to_openssh()?)?;

    let port = tunnels
        .forward(&ssh, "127.0.0.1", echo, Some(&trusted))
        .await
        .expect("the certificate signs in");
    assert_eq!(echo_through(port).await, "ping");

    Ok(())
}

#[laravel::test(app = ssh_app)]
async fn a_proxy_jump_of_the_ssh_configuration_leads_to_the_server(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let jump = ssh_server_with_key(key(3)).await;
    let server = ssh_server().await;

    write_ssh_config(&format!(
        "Host database-server\n  HostName 127.0.0.1\n  Port {server}\n  ProxyJump bastion\n\n\
         Host bastion\n  HostName 127.0.0.1\n  Port {jump}\n  User {USER}\n  IdentityFile {}\n",
        id_file().display()
    ));

    let ssh = SshSettings {
        host: "database-server".to_owned(),
        port: None,
        ..with_password(0, PASSWORD)
    };
    let echo = echo_server().await;

    // Each server met for the first time is trusted in turn, the jump host first.
    let unknown_jump = tunnels.forward(&ssh, "127.0.0.1", echo, None).await;
    assert!(
        matches!(&unknown_jump, Err(TunnelError::UnknownHostKey { server, fingerprint })
            if *server == format!("127.0.0.1:{jump}") && *fingerprint == self::fingerprint(&key(3))),
        "{unknown_jump:?}"
    );

    let unknown_server = tunnels
        .forward(&ssh, "127.0.0.1", echo, Some(&fingerprint(&key(3))))
        .await;
    assert!(
        matches!(&unknown_server, Err(TunnelError::UnknownHostKey { server: name, fingerprint })
            if *name == format!("127.0.0.1:{server}") && *fingerprint == self::fingerprint(&key(1))),
        "{unknown_server:?}"
    );

    let port = tunnels
        .forward(&ssh, "127.0.0.1", echo, Some(&fingerprint(&key(1))))
        .await
        .expect("both servers are trusted");
    assert_eq!(echo_through(port).await, "ping");

    Ok(())
}

#[laravel::test(app = ssh_app)]
async fn a_jump_host_written_in_full_signs_in_with_the_key_of_the_form(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let jump = ssh_server().await;
    let server = ssh_server().await;

    write_ssh_config(&format!(
        "Host database-server\n  HostName 127.0.0.1\n  ProxyJump ssh://{USER}@127.0.0.1:{jump}\n"
    ));

    let ssh = SshSettings {
        host: "database-server".to_owned(),
        auth: SshAuth::Key,
        id_file: Some(id_file().to_string_lossy().into_owned()),
        password: None,
        ..with_password(server, PASSWORD)
    };

    let port = tunnels
        .forward(&ssh, "127.0.0.1", echo_server().await, Some(&fingerprint(&key(1))))
        .await
        .expect("the key of the form opens both servers");
    assert_eq!(echo_through(port).await, "ping");

    Ok(())
}

#[laravel::test(app = ssh_app)]
async fn a_refused_password_is_the_reason_of_the_failure(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let ssh = with_password(ssh_server().await, "wrong");

    let refused = tunnels
        .forward(&ssh, "127.0.0.1", echo_server().await, Some(&fingerprint(&key(1))))
        .await;

    assert!(
        matches!(&refused, Err(TunnelError::Failed(message)) if message.contains("Permission denied")),
        "{refused:?}"
    );

    Ok(())
}

#[laravel::test(app = ssh_app)]
async fn the_connection_test_asks_to_trust_an_unknown_server(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let port = ssh_server().await;

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(json!({
            "driver_id": "pgsql",
            "host": "127.0.0.1",
            "port": "5432",
            "username": "postgres",
            "password": "secret",
            "database": "shop",
            "ssh": { "host": "127.0.0.1", "port": port.to_string(), "user": USER, "auth": "password", "password": PASSWORD },
        }))
        .await
        .assert_ok()
        .assert_json_path("success", false)
        .assert_json_path("hostKey", fingerprint(&key(1)))
        .assert_json_path("hostKeyServer", format!("127.0.0.1:{port}"));

    Ok(())
}

#[laravel::test(app = ssh_app)]
async fn the_ssh_server_needs_what_its_way_to_sign_in_asks_for(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let connection = |ssh: serde_json::Value| {
        json!({
            "driver_id": "pgsql",
            "host": "127.0.0.1",
            "port": "5432",
            "username": "postgres",
            "password": "secret",
            "database": "shop",
            "ssh": ssh,
        })
    };

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .header("accept", "application/json")
        .json(connection(json!({ "auth": "key" })))
        .await
        .assert_unprocessable()
        .assert_invalid(&["ssh.host", "ssh.user", "ssh.id_file"]);

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .header("accept", "application/json")
        .json(connection(
            json!({ "host": "server", "user": USER, "auth": "password" }),
        ))
        .await
        .assert_unprocessable()
        .assert_invalid(&["ssh.password"]);

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .header("accept", "application/json")
        .json(connection(
            json!({ "host": "server", "user": USER, "auth": "key", "id_file": "/missing/id_ed25519" }),
        ))
        .await
        .assert_unprocessable()
        .assert_invalid(&["ssh.id_file"]);

    Ok(())
}
