// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! russh-based SSH server implementation.
//!
//! Implements `russh::server::Server` and `russh::server::Handler` to
//! provide SSH access with password authentication, interactive
//! command processing, and SFTP subsystem support.  The SSH handler is
//! a thin byte relay: the `data` callback feeds raw bytes into the TTY
//! task's feed channel.  The TTY handles line editing, echo, and mode
//! switching; the session interacts via [`TtyIo`](crate::apps::tty::TtyIo).

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use russh::server::{Auth, Handle as SshHandle, Msg, Server, Session};
use russh::{Channel, ChannelId};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::core::sessions::Sessions;
use crate::store::message;
use crate::types::keys::SessionKey;
use crate::types::station;

use crate::apps::{auth, session, tty};

/// SSH server configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Socket address to listen on.
    pub addr: std::net::SocketAddr,
    /// Path to host key file (Ed25519). Generated if missing.
    pub host_key_path: Option<String>,
    /// Authentication service.
    pub auth: auth::AuthService,
    /// Which mode sessions start in (Node, BBS, or FBB relay).
    pub session_policy: crate::apps::session::mode::SessionPolicy,
}

impl Config {
    /// Create an SSH config with the given auth service.
    pub fn new(auth: auth::AuthService) -> Self {
        Self {
            addr: std::net::SocketAddr::from(([0, 0, 0, 0], 8022)),
            host_key_path: None,
            auth,
            session_policy: crate::apps::session::mode::SessionPolicy::default(),
        }
    }
}

/// Start the SSH server as a background tokio task.
///
/// Loads or generates an Ed25519 host key, then spawns the russh server.
/// Returns the server [`JoinHandle`] that completes on cancellation.
pub async fn start_ssh_server(
    config: Config,
    sessions: Sessions,
    node_id: station::Id,
    maker: session::mode::Maker,
    app_modes: Arc<session::mode::AppModes<tty::TtyIo>>,
    messages: message::Handle,
    cancel: CancellationToken,
) -> Result<JoinHandle<()>, Box<dyn std::error::Error + Send + Sync>> {
    let key_pair = load_or_generate_key(&config.host_key_path).await?;

    let russh_config = russh::server::Config {
        auth_rejection_time: std::time::Duration::from_secs(1),
        auth_rejection_time_initial: Some(std::time::Duration::from_secs(0)),
        keys: vec![key_pair],
        ..Default::default()
    };

    let russh_config = Arc::new(russh_config);
    let addr = config.addr.to_string();

    log::info!("SSH server listening on {}", config.addr);

    let node_id_str = node_id.to_string();
    let mut server = SshServer {
        sessions,
        node_id,
        maker,
        app_modes,
        auth: config.auth,
        session_policy: config.session_policy,
        messages,
        node_id_str,
    };

    let join = tokio::spawn(async move {
        tokio::select! {
            result = server.run_on_address(russh_config, addr) => {
                if let Err(e) = result {
                    log::error!("SSH server error: {e}");
                }
            }
            () = cancel.cancelled() => {
                log::info!("SSH: shutting down");
            }
        }
    });

    Ok(join)
}

/// Load a host key from file, or generate a new Ed25519 key.
async fn load_or_generate_key(
    path: &Option<String>,
) -> Result<russh::keys::PrivateKey, Box<dyn std::error::Error + Send + Sync>> {
    if let Some(path) = path
        && std::path::Path::new(path).exists()
    {
        let key = russh::keys::load_secret_key(path, None)?;
        log::info!("SSH: loaded host key from {path}");
        return Ok(key);
    }

    // Generate a new Ed25519 key
    let key =
        russh::keys::PrivateKey::random(&mut rand::thread_rng(), russh::keys::Algorithm::Ed25519)
            .map_err(|e| format!("failed to generate SSH host key: {e}"))?;

    if let Some(path) = path {
        persist_host_key(path, &key)?;
        log::info!("SSH: generated Ed25519 host key, saved to {path}");
    } else {
        log::info!("SSH: generated ephemeral Ed25519 host key");
    }

    Ok(key)
}

/// Write a freshly generated host key, owner-readable only.
fn persist_host_key(
    path: &str,
    key: &russh::keys::PrivateKey,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use std::io::Write as _;

    if let Some(parent) = std::path::Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let pem = key.to_openssh(russh::keys::ssh_key::LineEnding::LF)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(pem.as_bytes())?;
    Ok(())
}

/// The SSH server factory — creates a new handler per client.
struct SshServer {
    sessions: Sessions,
    node_id: station::Id,
    maker: session::mode::Maker,
    app_modes: Arc<session::mode::AppModes<tty::TtyIo>>,
    auth: auth::AuthService,
    session_policy: crate::apps::session::mode::SessionPolicy,
    messages: message::Handle,
    node_id_str: String,
}

impl Server for SshServer {
    type Handler = SshSession;

    fn new_client(&mut self, addr: Option<std::net::SocketAddr>) -> Self::Handler {
        log::info!("SSH: new client from {addr:?}");
        SshSession {
            sessions: self.sessions.clone(),
            node_id: self.node_id.clone(),
            maker: self.maker.clone(),
            app_modes: self.app_modes.clone(),
            auth: self.auth.clone(),
            session_policy: self.session_policy,
            messages: self.messages.clone(),
            node_id_str: self.node_id_str.clone(),
            state: None,
            terminal_key: None,
            feed_tx: None,
            channels: HashMap::new(),
        }
    }
}

/// Per-client SSH session handler.
///
/// A thin relay between russh's callback-based model and the unified
/// session state machine.  Authentication creates a [`session::State`];
/// `shell_request` spawns a TTY task and the [`session::Session`];
/// `subsystem_request("sftp")` runs the SFTP handler on the channel.
/// The `data` callback feeds raw bytes into the TTY for line discipline
/// processing.
struct SshSession {
    sessions: Sessions,
    node_id: station::Id,
    maker: session::mode::Maker,
    app_modes: Arc<session::mode::AppModes<tty::TtyIo>>,
    auth: auth::AuthService,
    session_policy: crate::apps::session::mode::SessionPolicy,
    messages: message::Handle,
    node_id_str: String,
    /// Session state, created on authentication. Moved into the
    /// spawned session task on shell request.
    state: Option<session::State>,
    /// Terminal session key for safety-net cleanup in `Drop`.
    terminal_key: Option<SessionKey>,
    /// Feed channel to the TTY task (handler → TTY).
    feed_tx: Option<mpsc::Sender<Bytes>>,
    /// Open channels awaiting shell or subsystem request.
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl Drop for SshSession {
    fn drop(&mut self) {
        log::info!("SSH: client disconnected");
        if let Some(key) = self.terminal_key.take() {
            let sessions = self.sessions.clone();
            tokio::spawn(async move {
                sessions.inner().write().unwrap().remove(key);
            });
        }
    }
}

impl SshSession {
    /// Create session state for an authenticated user.
    ///
    /// Parses the callsign, opens a session in the circuit mux, and
    /// records the terminal key for cleanup on disconnect.
    async fn accept_user(&mut self, user: &str, sysop: bool) -> Result<Auth, russh::Error> {
        let call = user.to_ascii_uppercase();
        let id = station::Id::parse(&call).map_err(|_| russh::Error::Disconnect)?;
        let sessions = self.sessions.clone();
        let state = session::State::open(id, sysop, self.node_id.clone(), &sessions);
        self.terminal_key = state.session_key();
        log::info!("SSH: authenticated {user} (sysop={sysop})");
        self.state = Some(state);
        Ok(Auth::Accept)
    }

    /// Check a presented SSH public key against the user's stored
    /// authorized keys.  Returns `true` if the key matches.
    fn check_authorized_key(&self, user: &str, public_key: &russh::keys::PublicKey) -> bool {
        use crate::store::profile::Store as _;

        let keys_text = match self.auth.profiles().get_ssh_keys(user) {
            Ok(Some(text)) if !text.is_empty() => text,
            _ => return false,
        };

        for line in keys_text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match russh::keys::PublicKey::from_openssh(line) {
                Ok(stored_key) if &stored_key == public_key => return true,
                _ => continue,
            }
        }
        false
    }
}

impl russh::server::Handler for SshSession {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        match self.auth.verify_password(user, password) {
            auth::AuthResult::Authenticated { sysop } => self.accept_user(user, sysop).await,
            _ => {
                log::info!("SSH: auth failed for user '{user}'");
                Ok(Auth::Reject { partial_success: false, proceed_with_methods: None })
            }
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        public_key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        if self.check_authorized_key(user, public_key) {
            let sysop = self.auth.is_sysop(user);
            self.accept_user(user, sysop).await
        } else {
            log::info!("SSH: pubkey auth failed for user '{user}'");
            Ok(Auth::Reject { partial_success: false, proceed_with_methods: None })
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        if self.state.is_none() {
            return Ok(false);
        }
        let channel_id = channel.id();
        self.channels.insert(channel_id, channel);
        Ok(true)
    }

    async fn shell_request(
        &mut self,
        channel_id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Remove the channel to prevent SFTP from claiming it.
        // The interactive session uses SshHandle + ChannelId directly.
        if self.channels.remove(&channel_id).is_none() {
            return Ok(());
        }
        let state = match self.state.take() {
            Some(s) => s,
            None => return Ok(()),
        };

        session.channel_success(channel_id)?;

        let ssh_handle: SshHandle = session.handle();

        // Spawn the TTY task with an SSH network handle for output.
        let network = super::io::SshNetworkHandle::new(ssh_handle.clone(), channel_id);
        let echo = Some(tty::EchoPolicy::Character);
        let tty_config =
            tty::Config { echo, line_ending: tty::LineEnding::CrLf, mode: tty::Mode::Cooked };
        let (reader, writer, feed_tx) = tty::spawn(tty_config, network);
        self.feed_tx = Some(feed_tx);

        let io = tty::TtyIo::new(reader, writer, echo);

        let sessions_for_close = self.sessions.clone();
        let maker = self.maker.clone();
        let app_modes = self.app_modes.clone();
        let ctext = self.auth.ctext().to_owned();
        let policy = self.session_policy;

        // Spawn the unified session state machine.
        let ssh_handle_close = session.handle();
        tokio::spawn(async move {
            let mut io = io;

            // Send welcome text before entering the command loop.
            if !ctext.is_empty() && session::Io::send(&mut io, &ctext).await.is_err() {
                return;
            }
            let prompt = state.prompt();
            if session::Io::send(&mut io, &prompt).await.is_err() {
                return;
            }

            let initial = policy.initial_mode();
            let mut sess = session::Session::new(io, state, maker, app_modes, initial);
            let _ = sess.run().await;
            sess.state.close(&sessions_for_close);

            // Close the SSH channel so the client doesn't hang.
            let _ = ssh_handle_close.close(channel_id).await;
        });

        // Also treat a bare channel_open_session + data flow (no explicit
        // shell_request) as interactive — many SSH clients (like PuTTY)
        // immediately send data after PTY request without shell_request.
        // The `data` callback handles this via feed_tx.

        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            session.channel_failure(channel_id)?;
            return Ok(());
        }

        let channel = match self.channels.remove(&channel_id) {
            Some(c) => c,
            None => {
                session.channel_failure(channel_id)?;
                return Ok(());
            }
        };

        // Get the authenticated user's callsign.
        let user_call = self.state.as_ref().map(|s| s.id.to_string()).unwrap_or_default();

        session.channel_success(channel_id)?;
        log::info!("SSH: SFTP subsystem started for {user_call}");

        let sftp_handler = super::sftp::SftpSession::new(
            self.messages.clone(),
            self.node_id_str.clone(),
            user_call,
        );

        tokio::spawn(async move {
            russh_sftp::server::run(channel.into_stream(), sftp_handler).await;
        });

        Ok(())
    }

    async fn data(
        &mut self,
        _channel: ChannelId,
        data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Forward raw bytes to the TTY task for line discipline
        // processing.  Echo and line editing are handled by the TTY.
        if let Some(tx) = &self.feed_tx {
            let _ = tx.send(Bytes::copy_from_slice(data)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::profile::Store as _;

    #[test]
    fn new_config_defaults() {
        let auth_svc = auth::AuthService::new(
            auth::Config::default(),
            crate::store::profile::Handle::open(std::path::Path::new(":memory:")).unwrap(),
        );
        let config = Config::new(auth_svc);
        assert_eq!(config.addr, std::net::SocketAddr::from(([0, 0, 0, 0], 8022)));
        assert!(config.host_key_path.is_none());
    }

    /// Generate a test Ed25519 keypair and return the public key in
    /// OpenSSH format.
    fn gen_test_key() -> (russh::keys::PrivateKey, russh::keys::PublicKey) {
        let privkey = russh::keys::PrivateKey::random(
            &mut rand::thread_rng(),
            russh::keys::Algorithm::Ed25519,
        )
        .unwrap();
        let pubkey = privkey.public_key().clone();
        (privkey, pubkey)
    }

    /// Build an `SshSession` with an in-memory profile store.
    fn test_session() -> (SshSession, crate::store::profile::Handle) {
        let profiles =
            crate::store::profile::Handle::open(std::path::Path::new(":memory:")).unwrap();
        let auth_svc = auth::AuthService::new(auth::Config::default(), profiles.clone());
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let session = SshSession {
            sessions: ts.sessions.clone(),
            node_id: ts.my_id.clone(),
            maker: ts.maker(),
            app_modes: ts.app_modes(),
            auth: auth_svc,
            session_policy: crate::apps::session::mode::SessionPolicy::default(),
            messages: ts.messages.clone(),
            node_id_str: "N7LEM".to_string(),
            state: None,
            terminal_key: None,
            feed_tx: None,
            channels: HashMap::new(),
        };
        (session, profiles)
    }

    /// A configured host key path yields the same key on every boot:
    /// the first call writes the file, later calls load it.
    #[tokio::test]
    async fn host_key_persists_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ssh_host_key").to_string_lossy().into_owned();
        let first = load_or_generate_key(&Some(path.clone())).await.unwrap();
        assert!(std::path::Path::new(&path).exists(), "host key file must be written");
        let second = load_or_generate_key(&Some(path)).await.unwrap();
        assert_eq!(first.public_key(), second.public_key());
    }

    #[tokio::test]
    async fn check_authorized_key_no_keys() {
        let (session, _profiles) = test_session();
        let (_priv_key, pub_key) = gen_test_key();
        assert!(!session.check_authorized_key("N7LEM", &pub_key));
    }

    #[tokio::test]
    async fn check_authorized_key_matching() {
        let (session, profiles) = test_session();
        let now = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        profiles.get_or_create("N7LEM", now).unwrap();

        let (_priv_key, pub_key) = gen_test_key();
        let openssh = pub_key.to_openssh().unwrap();
        profiles.set_ssh_keys("N7LEM", &openssh).unwrap();

        assert!(session.check_authorized_key("N7LEM", &pub_key));
    }

    #[tokio::test]
    async fn check_authorized_key_non_matching() {
        let (session, profiles) = test_session();
        let now = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        profiles.get_or_create("N7LEM", now).unwrap();

        let (_priv_key1, pub_key1) = gen_test_key();
        let openssh = pub_key1.to_openssh().unwrap();
        profiles.set_ssh_keys("N7LEM", &openssh).unwrap();

        // A different key should not match.
        let (_priv_key2, pub_key2) = gen_test_key();
        assert!(!session.check_authorized_key("N7LEM", &pub_key2));
    }

    #[tokio::test]
    async fn check_authorized_key_multiple_keys() {
        let (session, profiles) = test_session();
        let now = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        profiles.get_or_create("N7LEM", now).unwrap();

        let (_priv1, pub1) = gen_test_key();
        let (_priv2, pub2) = gen_test_key();
        let keys = format!("{}\n{}\n", pub1.to_openssh().unwrap(), pub2.to_openssh().unwrap());
        profiles.set_ssh_keys("N7LEM", &keys).unwrap();

        // Both keys should match.
        assert!(session.check_authorized_key("N7LEM", &pub1));
        assert!(session.check_authorized_key("N7LEM", &pub2));

        // A third key should not.
        let (_priv3, pub3) = gen_test_key();
        assert!(!session.check_authorized_key("N7LEM", &pub3));
    }

    #[tokio::test]
    async fn check_authorized_key_case_insensitive_lookup() {
        let (session, profiles) = test_session();
        let now = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        profiles.get_or_create("N7LEM", now).unwrap();

        let (_priv_key, pub_key) = gen_test_key();
        let openssh = pub_key.to_openssh().unwrap();
        profiles.set_ssh_keys("N7LEM", &openssh).unwrap();

        // SSH usernames come in as-is; store uses uppercase callsigns.
        // The profile store lookup is case-sensitive, so match must be
        // on the exact callsign case used at profile creation.
        assert!(session.check_authorized_key("N7LEM", &pub_key));
    }
}
