//! SSH connections: host key verification, authentication, shells and commands.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::AgentClient;
use russh::keys::agent::AgentIdentity;
use russh::keys::known_hosts::{known_host_keys_path, learn_known_hosts_path};
use russh::keys::{
    load_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
};
use russh::{Channel, ChannelMsg, Disconnect};
use serde::Serialize;
use tokio::net::TcpStream;
use tokio::sync::Mutex;

use crate::cwd;
use crate::sftp;
use crate::hosts::{AuthMethod, Host};
use crate::{Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_TIMEOUT: Duration = Duration::from_secs(20);
const EXEC_TIMEOUT: Duration = Duration::from_secs(10);
const EXEC_OUTPUT_LIMIT: usize = 1 << 20;

/// An unknown host key the user has to decide on.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostKeyInfo {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
    /// The host already has a recorded key, but of another type.
    pub other_keys_known: bool,
}

pub type HostKeyPrompt =
    Arc<dyn Fn(HostKeyInfo) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

#[derive(Clone)]
pub struct HostKeyPolicy {
    /// Keys accepted through HoloShell are appended here.
    pub app_known_hosts: PathBuf,
    /// Also trusted, never modified (normally `~/.ssh/known_hosts`).
    pub user_known_hosts: Option<PathBuf>,
    pub prompt: HostKeyPrompt,
}

#[derive(Debug, PartialEq)]
enum KeyStatus {
    Trusted,
    Unknown { other_keys_known: bool },
}

fn check_key(policy: &HostKeyPolicy, host: &str, port: u16, key: &PublicKey) -> Result<KeyStatus> {
    let mut changed = None;
    let mut other_keys_known = false;
    let files = [
        Some(&policy.app_known_hosts),
        policy.user_known_hosts.as_ref(),
    ];
    for path in files.into_iter().flatten() {
        for (line, recorded) in known_host_keys_path(host, port, path)? {
            if recorded.key_data() == key.key_data() {
                return Ok(KeyStatus::Trusted);
            }
            if recorded.algorithm() == key.algorithm() {
                changed.get_or_insert((path.clone(), line));
            } else {
                other_keys_known = true;
            }
        }
    }
    match changed {
        Some((path, line)) => Err(Error::HostKeyChanged { path, line }),
        None => Ok(KeyStatus::Unknown { other_keys_known }),
    }
}

pub struct Verifier {
    host: String,
    port: u16,
    policy: HostKeyPolicy,
}

impl client::Handler for Verifier {
    type Error = Error;

    async fn check_server_key(&mut self, server_key: &PublicKeyOrCertificate) -> Result<bool> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = server_key else {
            return Err(Error::HostCertificateUnsupported);
        };
        let other_keys_known = match check_key(&self.policy, &self.host, self.port, key)? {
            KeyStatus::Trusted => return Ok(true),
            KeyStatus::Unknown { other_keys_known } => other_keys_known,
        };
        let accepted = (self.policy.prompt)(HostKeyInfo {
            host: self.host.clone(),
            port: self.port,
            algorithm: key.algorithm().to_string(),
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            other_keys_known,
        })
        .await;
        if !accepted {
            return Err(Error::HostKeyRejected);
        }
        learn_known_hosts_path(&self.host, self.port, key, &self.policy.app_known_hosts)?;
        Ok(true)
    }
}

/// How a command went that was run to its end.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Ran {
    pub stdout: String,
    pub stderr: String,
    /// `None` when it was stopped or the server did not say.
    pub status: Option<u32>,
    /// It wrote more than was kept.
    pub truncated: bool,
    /// It ran too long and was stopped.
    pub timed_out: bool,
}

pub struct Session {
    handle: Handle<Verifier>,
    pub(crate) sftp: Mutex<Option<sftp::Cached>>,
}

impl Session {
    /// `secret` is the password, or the passphrase of the private key.
    pub async fn connect(
        host: &Host,
        secret: Option<String>,
        policy: HostKeyPolicy,
    ) -> Result<Self> {
        let stream = tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect((host.address.as_str(), host.port)),
        )
        .await
        .map_err(|_| Error::Timeout)??;
        stream.set_nodelay(true)?;

        let mut config = client::Config::default();
        config.keepalive_interval = Some(Duration::from_secs(15));
        // The default 2 MiB window caps a download at 2 MiB per round trip.
        config.window_size = 16 * 1024 * 1024;
        config.maximum_packet_size = 65535;
        config.channel_buffer_size = 1024;
        let verifier = Verifier {
            host: host.address.clone(),
            port: host.port,
            policy,
        };
        // No timeout here: the handshake waits for the user to answer the
        // host key prompt, and the prompt carries its own deadline.
        let mut handle = client::connect_stream(Arc::new(config), stream, verifier).await?;

        let authenticated =
            tokio::time::timeout(AUTH_TIMEOUT, authenticate(&mut handle, host, secret))
                .await
                .map_err(|_| Error::Timeout)??;
        if !authenticated {
            return Err(Error::AuthFailed);
        }
        Ok(Self {
            handle,
            sftp: Mutex::new(None),
        })
    }

    /// Round trip time of an SSH request. The TCP handshake is not timed: a
    /// local proxy can complete it without reaching the server. Not part of
    /// `connect`, so that connecting does not wait for it.
    pub async fn ping(&self) -> Result<Duration> {
        let started = Instant::now();
        tokio::time::timeout(CONNECT_TIMEOUT, self.handle.send_ping())
            .await
            .map_err(|_| Error::Timeout)??;
        Ok(started.elapsed())
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub(crate) async fn open_channel(&self) -> Result<Channel<client::Msg>> {
        Ok(self.handle.channel_open_session().await?)
    }

    /// Opens an interactive login shell in a pseudo terminal.
    pub async fn shell(&self, cols: u32, rows: u32) -> Result<Channel<client::Msg>> {
        let channel = self.open_channel().await?;
        channel
            .request_pty(false, "xterm-256color", cols, rows, 0, 0, &[])
            .await?;
        channel.request_shell(false).await?;
        Ok(channel)
    }

    /// Runs a command and returns its standard output.
    pub async fn exec(&self, command: &str) -> Result<String> {
        let run = async {
            let mut channel = self.open_channel().await?;
            channel.exec(true, command).await?;
            let mut output = Vec::new();
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } => {
                        if output.len() + data.len() > EXEC_OUTPUT_LIMIT {
                            return Err(Error::Other("命令输出过大".into()));
                        }
                        output.extend_from_slice(&data);
                    }
                    ChannelMsg::Failure => {
                        return Err(Error::Other("服务器拒绝执行命令".into()));
                    }
                    _ => {}
                }
            }
            Ok(String::from_utf8_lossy(&output).into_owned())
        };
        tokio::time::timeout(EXEC_TIMEOUT, run)
            .await
            .map_err(|_| Error::Timeout)?
    }

    /// Runs a command to its end and tells how it went: what it wrote, cut
    /// at `limit` bytes, and the status it left with. One that runs past
    /// `within` is stopped.
    pub async fn run(&self, command: &str, limit: usize, within: Duration) -> Result<Ran> {
        let mut channel = self.open_channel().await?;
        channel.exec(true, command).await?;
        let mut ran = Ran::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut kept = 0;
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let message = match tokio::time::timeout_at(deadline, channel.wait()).await {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(_) => {
                    ran.timed_out = true;
                    // Without a terminal, closing the channel alone can leave it running.
                    let _ = channel.signal(russh::Sig::KILL).await;
                    let _ = channel.close().await;
                    break;
                }
            };
            let (into, data) = match message {
                ChannelMsg::Data { data } => (&mut out, data),
                ChannelMsg::ExtendedData { data, ext: 1 } => (&mut err, data),
                ChannelMsg::ExitStatus { exit_status } => {
                    ran.status = Some(exit_status);
                    continue;
                }
                ChannelMsg::Failure => {
                    return Err(Error::Other("服务器拒绝执行命令".into()));
                }
                _ => continue,
            };
            // Read on past the limit, so that the command is not held up.
            let take = data.len().min(limit - kept);
            ran.truncated |= take < data.len();
            into.extend_from_slice(&data[..take]);
            kept += take;
        }
        ran.stdout = String::from_utf8_lossy(&out).into_owned();
        ran.stderr = String::from_utf8_lossy(&err).into_owned();
        Ok(ran)
    }

    /// Working directories of this connection's shells, oldest first. `None`
    /// on servers without `/proc`.
    pub async fn shell_directories(&self) -> Result<Option<Vec<String>>> {
        Ok(cwd::parse(&self.exec(&cwd::command()).await?))
    }

    pub async fn disconnect(&self) -> Result<()> {
        self.handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await?;
        Ok(())
    }
}

async fn authenticate(
    handle: &mut Handle<Verifier>,
    host: &Host,
    secret: Option<String>,
) -> Result<bool> {
    let user = host.username.as_str();
    match &host.auth {
        AuthMethod::Password => {
            let password = secret.ok_or_else(|| Error::Other("尚未保存密码".into()))?;
            if handle
                .authenticate_password(user, password.as_str())
                .await?
                .success()
            {
                return Ok(true);
            }
            keyboard_interactive(handle, user, &password).await
        }
        AuthMethod::Key { path } => {
            let key = load_secret_key(expand_home(path), secret.as_deref())?;
            let hash = if key.algorithm().is_rsa() {
                handle.best_supported_rsa_hash().await?.flatten()
            } else {
                None
            };
            let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
            Ok(handle.authenticate_publickey(user, key).await?.success())
        }
        AuthMethod::Agent => agent_auth(handle, user).await,
    }
}

/// Some servers only accept passwords through keyboard-interactive. The
/// password is given to a single hidden prompt and nothing else.
async fn keyboard_interactive(
    handle: &mut Handle<Verifier>,
    user: &str,
    password: &str,
) -> Result<bool> {
    let mut response = handle
        .authenticate_keyboard_interactive_start(user, None::<String>)
        .await?;
    let mut answered = false;
    for _ in 0..4 {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = match prompts.as_slice() {
                    [] => Vec::new(),
                    [prompt] if !prompt.echo && !answered => {
                        answered = true;
                        vec![password.to_owned()]
                    }
                    _ => return Ok(false),
                };
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
    Ok(false)
}

#[cfg(unix)]
async fn agent_auth(handle: &mut Handle<Verifier>, user: &str) -> Result<bool> {
    let mut agent = AgentClient::connect_env().await?;
    for identity in agent.request_identities().await? {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let hash = if key.algorithm().is_rsa() {
            handle.best_supported_rsa_hash().await?.flatten()
        } else {
            None
        };
        let result = handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
            .map_err(|e| Error::Other(format!("ssh-agent 签名失败：{e}")))?;
        if result.success() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(unix))]
async fn agent_auth(_: &mut Handle<Verifier>, _: &str) -> Result<bool> {
    Err(Error::Other("当前系统暂不支持 ssh-agent".into()))
}

pub fn expand_home(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const KEY_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G2sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    fn key(base64: &str) -> PublicKey {
        russh::keys::parse_public_key_base64(base64).unwrap()
    }

    fn policy(dir: &Path) -> HostKeyPolicy {
        HostKeyPolicy {
            app_known_hosts: dir.join("app"),
            user_known_hosts: Some(dir.join("user")),
            prompt: Arc::new(|_| Box::pin(async { false })),
        }
    }

    #[test]
    fn unknown_then_trusted_from_user_file() {
        let dir = tempfile::tempdir().unwrap();
        let policy = policy(dir.path());
        assert_eq!(
            check_key(&policy, "example.test", 22, &key(KEY_A)).unwrap(),
            KeyStatus::Unknown {
                other_keys_known: false
            }
        );
        std::fs::write(
            dir.path().join("user"),
            format!("example.test ssh-ed25519 {KEY_A}\n"),
        )
        .unwrap();
        assert_eq!(
            check_key(&policy, "example.test", 22, &key(KEY_A)).unwrap(),
            KeyStatus::Trusted
        );
    }

    #[test]
    fn changed_key_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let policy = policy(dir.path());
        learn_known_hosts_path("example.test", 2222, &key(KEY_A), &policy.app_known_hosts).unwrap();
        assert!(matches!(
            check_key(&policy, "example.test", 2222, &key(KEY_B)),
            Err(Error::HostKeyChanged { .. })
        ));
    }
}
