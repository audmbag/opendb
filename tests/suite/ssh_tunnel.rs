use std::path::PathBuf;
use std::sync::Arc;

use app::models::User;
use app::ssh::{SshAuth, SshSettings, TunnelError, Tunnels};
use laravel::Application;
use laravel::testing::prelude::*;
use russh::Channel;
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{HashAlg, PrivateKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const USER: &str = "opendb";
const PASSWORD: &str = "secret";

/// No server is known yet: the user's `known_hosts` does not exist, and opendb's own list is empty.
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
        .create()
}

fn key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

fn fingerprint(key: &PrivateKey) -> String {
    key.public_key().fingerprint(HashAlg::Sha256).to_string()
}

/// The user's key, in a file of its own.
fn id_file() -> PathBuf {
    let path = std::env::temp_dir().join(format!("opendb-id-{}", laravel::str::ulid()));

    std::fs::write(
        &path,
        key(2).to_openssh(LineEnding::LF).expect("the key encodes").as_bytes(),
    )
    .expect("the temporary folder is writable");

    path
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

/// An SSH server that lets in `opendb` with its password or its key, and forwards connections where it is asked.
async fn ssh_server() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port is free");
    let port = listener.local_addr().expect("the port is bound").port();
    let config = Arc::new(server::Config {
        keys: vec![key(1)],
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
        matches!(&refused, Err(TunnelError::UnknownHostKey { fingerprint }) if *fingerprint == self::fingerprint(&key(1))),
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
        .assert_json_path("hostKey", fingerprint(&key(1)));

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
