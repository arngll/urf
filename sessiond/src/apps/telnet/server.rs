// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Telnet server for user access to the node.
//!
//! Provides async TCP telnet access with username/password authentication,
//! IAC negotiation via [`TelnetStream`], and bridges to the node's
//! command processor via the shared session layer.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::{Duration, timeout};
use tokio_util::sync::CancellationToken;

use crate::core::sessions::Sessions;
use crate::types::station;

use tokio::sync::mpsc;

use crate::apps::auth;
use crate::apps::session;
use crate::apps::tls::TlsState;
use crate::apps::tty;
use crate::apps::util;

use super::codec::TelnetStream;

/// Telnet server configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Socket address to listen on.
    pub addr: std::net::SocketAddr,
    /// Authentication service.
    pub auth: auth::AuthService,
    /// TLS state for encrypted connections.
    pub tls: Option<TlsState>,
    /// Which mode sessions start in (Node, BBS, or FBB relay).
    pub session_policy: session::mode::SessionPolicy,
}

impl Config {
    /// Create a telnet config with the given auth service.
    pub fn new(auth: auth::AuthService) -> Self {
        Self {
            addr: std::net::SocketAddr::from(([0, 0, 0, 0], 8010)),
            auth,
            tls: None,
            session_policy: session::mode::SessionPolicy::default(),
        }
    }
}

/// Start the telnet server as a background tokio task.
///
/// Binds the configured address and spawns per-connection handler
/// tasks.  Returns the accept-loop [`JoinHandle`] that completes on
/// cancellation.
pub async fn start_telnet_server(
    config: Config,
    sessions: Sessions,
    node_id: station::Id,
    maker: session::mode::Maker,
    app_modes: Arc<session::mode::AppModes<tty::TtyIo>>,
    cancel: CancellationToken,
) -> Result<JoinHandle<()>, std::io::Error> {
    let listener = TcpListener::bind(config.addr).await?;
    let scheme = if config.tls.is_some() { "Telnet/TLS" } else { "Telnet" };
    log::info!("{scheme} server listening on {}", config.addr);

    let next_id = Arc::new(AtomicUsize::new(1));

    let policy = config.session_policy;

    let join_handle = if let Some(tls) = config.tls {
        util::tls_accept_loop(listener, "Telnet/TLS", cancel, tls, move |stream, _addr, permit| {
            let conn_id = next_id.fetch_add(1, Ordering::Relaxed);
            log::info!("Telnet/TLS: connection {conn_id} from {_addr}");
            let sessions = sessions.clone();
            let node_id = node_id.clone();
            let maker = maker.clone();
            let app_modes = app_modes.clone();
            let auth_config = config.auth.clone();
            async move {
                if let Err(e) = handle_telnet_connection(
                    stream,
                    conn_id,
                    sessions,
                    node_id,
                    maker,
                    app_modes,
                    auth_config,
                    policy,
                )
                .await
                {
                    log::info!("Telnet/TLS: connection {conn_id} ended: {e}");
                }
                drop(permit);
            }
        })
    } else {
        util::tcp_accept_loop(listener, "Telnet", cancel, move |stream, _addr, permit| {
            let conn_id = next_id.fetch_add(1, Ordering::Relaxed);
            log::info!("Telnet: connection {conn_id} from {_addr}");
            let sessions = sessions.clone();
            let node_id = node_id.clone();
            let maker = maker.clone();
            let app_modes = app_modes.clone();
            let auth_config = config.auth.clone();
            async move {
                if let Err(e) = handle_telnet_connection(
                    stream,
                    conn_id,
                    sessions,
                    node_id,
                    maker,
                    app_modes,
                    auth_config,
                    policy,
                )
                .await
                {
                    log::info!("Telnet: connection {conn_id} ended: {e}");
                }
                drop(permit);
            }
        })
    };

    Ok(join_handle)
}

/// Handle a single telnet connection from accept to close.
///
/// The argument bundle mirrors what every session-carrying transport
/// threads through; phases 2–3 of the session-daemon split dissolve
/// it (usrv-h6i).
#[allow(clippy::too_many_arguments)]
async fn handle_telnet_connection<S>(
    stream: S,
    conn_id: usize,
    sessions: Sessions,
    node_id: station::Id,
    maker: session::mode::Maker,
    app_modes: Arc<session::mode::AppModes<tty::TtyIo>>,
    auth: auth::AuthService,
    policy: session::mode::SessionPolicy,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut ts = TelnetStream::new(stream);

    // Send negotiation + login prompt
    ts.negotiate().await?;
    ts.write_raw(auth.login_msg().as_bytes()).await?;

    // Login flow with 30s timeout
    let (callsign, sysop) = match timeout(Duration::from_secs(30), login_flow(&mut ts, &auth)).await
    {
        Ok(Ok(credentials)) => credentials,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            let _ = ts.write_raw(b"\r\nLogin timeout\r\n").await;
            return Ok(());
        }
    };

    // Parse the callsign at the transport boundary.
    let id = station::Id::parse(&callsign)?;

    // Register in the node's session table.
    let state = session::State::open(id, sysop, node_id, &sessions);

    log::info!("Telnet: connection {} authenticated as {}", conn_id, callsign);

    // Decompose the TelnetStream into reader/writer halves.
    // Pre-login used TelnetStream methods directly; post-login the
    // TTY handles line editing, echo, and mode switching.
    let super::codec::TelnetStream { reader, writer, .. } = ts;

    // Writer channel: TTY output → bridging task → framed writer.
    let (write_tx, write_rx) = mpsc::channel(64);
    let network = super::io::TelnetNetworkHandle::new(write_tx);

    let echo = Some(tty::EchoPolicy::Character);
    let tty_config =
        tty::Config { echo, line_ending: tty::LineEnding::CrLf, mode: tty::Mode::Cooked };
    let (tty_reader, tty_writer, feed_tx) = tty::spawn(tty_config, network);

    // Bridging task: telnet codec → TTY feed + write relay.
    tokio::spawn(super::io::telnet_bridge(reader, writer, feed_tx, write_rx));

    let mut io = tty::TtyIo::new(tty_reader, tty_writer, echo);

    let ctext = auth.ctext();
    if !ctext.is_empty() {
        session::Io::send(&mut io, ctext).await?;
    }

    let prompt = state.prompt();
    session::Io::send(&mut io, &prompt).await?;

    let initial = policy.initial_mode();
    let mut session = session::Session::new(io, state, maker, app_modes, initial);

    // Run the unified command/mode loop.
    let _ = session.run().await;

    // Deregister from the node's session table.
    session.state.close(&sessions);
    Ok(())
}

// ---------------------------------------------------------------------------
// Login
// ---------------------------------------------------------------------------

/// Run the login flow: read callsign, then authenticate if needed.
///
/// Returns `(callsign, sysop)` on success. Session registration with the
/// node is handled by the caller.
///
/// Any callsign is accepted as a regular (non-sysop) user.  Known
/// users with configured credentials go through SRP or plaintext
/// password authentication and may receive sysop privileges.
async fn login_flow<S>(
    ts: &mut TelnetStream<S>,
    auth: &auth::AuthService,
) -> Result<(String, bool), Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let username = ts.read_line().await?;
        let username = username.trim().to_string();

        if username.is_empty() {
            continue;
        }

        // Try SRP challenge-response if the user has SRP credentials.
        if let Some(result) = try_srp_login(ts, auth, &username).await? {
            return Ok((result.callsign, result.sysop));
        }

        // Check if this is a known (privileged) user account.
        if auth.is_sysop(&username) || auth.begin_srp(&username).is_some() {
            // Known user — require password authentication.
            ts.write_raw(auth.password_msg().as_bytes()).await?;
            let password = ts.read_password().await?;
            let password = password.trim().to_string();

            match auth.verify_password(&username, &password) {
                auth::AuthResult::Authenticated { sysop } => {
                    return Ok((username.to_ascii_uppercase(), sysop));
                }
                _ => {
                    ts.write_raw(b"Invalid password\r\n").await?;
                    ts.write_raw(auth.login_msg().as_bytes()).await?;
                }
            }
        } else {
            // Unknown callsign — admit as regular (non-sysop) user.
            return Ok((username, false));
        }
    }
}

/// Result of a successful SRP authentication.
struct SrpLoginResult {
    callsign: String,
    sysop: bool,
}

/// Attempt SRP challenge-response with the client.
///
/// Returns `Ok(Some(result))` on successful SRP authentication,
/// `Ok(None)` if the user has no SRP data or the client sends `PASSWORD`
/// to request plaintext fallback, or an error on I/O failure.
///
/// # Protocol
///
/// ```text
/// Server → Client:  SRP <salt_hex> <B_hex>\r\n
/// Client → Server:  <A_hex> <M1_hex>\r\n        (SRP response)
///                    or "PASSWORD\r\n"           (plaintext fallback)
/// Server → Client:  SRP OK <M2_hex>\r\n          (success)
///                    or "SRP FAIL\r\n"            (bad proof)
/// ```
async fn try_srp_login<S>(
    ts: &mut TelnetStream<S>,
    auth: &auth::AuthService,
    username: &str,
) -> Result<Option<SrpLoginResult>, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    use crate::types::crypto::srp;

    let (server_session, salt) = match auth.begin_srp(username) {
        Some(pair) => pair,
        None => return Ok(None),
    };

    // Send SRP challenge: salt and server public ephemeral (B).
    let challenge = format!(
        "SRP {} {}\r\n",
        srp::to_hex(&salt),
        srp::to_hex(server_session.public_ephemeral()),
    );
    ts.write_raw(challenge.as_bytes()).await?;

    // Read client response (protocol data, no echo).
    let response = ts.read_password().await?;
    let response = response.trim();

    // Client can send "PASSWORD" to request plaintext fallback.
    if response.eq_ignore_ascii_case("PASSWORD") {
        return Ok(None);
    }

    // Parse SRP response: "<A_hex> <M1_hex>"
    let (a_hex, m1_hex) = match response.split_once(' ') {
        Some(pair) => pair,
        None => {
            ts.write_raw(b"SRP FAIL\r\n").await?;
            return Ok(None);
        }
    };

    let a_pub = match srp::from_hex(a_hex) {
        Ok(v) => v,
        Err(_) => {
            ts.write_raw(b"SRP FAIL\r\n").await?;
            return Ok(None);
        }
    };
    let m1 = match srp::from_hex(m1_hex) {
        Ok(v) => v,
        Err(_) => {
            ts.write_raw(b"SRP FAIL\r\n").await?;
            return Ok(None);
        }
    };

    // Verify client proof.
    match server_session.verify(&a_pub, &m1) {
        Ok(verified) => {
            let ok_msg = format!("SRP OK {}\r\n", srp::to_hex(&verified.server_proof));
            ts.write_raw(ok_msg.as_bytes()).await?;
            Ok(Some(SrpLoginResult {
                callsign: username.to_ascii_uppercase(),
                sysop: auth.is_sysop(username),
            }))
        }
        Err(_) => {
            ts.write_raw(b"SRP FAIL\r\n").await?;
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::test_helpers::spawn_station;
    use crate::core::sessions::{Sessions, SessionsView};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // --- Test helpers ---

    /// Spawn a test node, returning decomposed handles for the connection
    /// handler and a `SessionsView` for query-only assertions.
    #[allow(clippy::type_complexity)]
    fn spawn_test_node() -> (
        Sessions,
        station::Id,
        session::mode::Maker,
        Arc<session::mode::AppModes<tty::TtyIo>>,
        SessionsView,
        CancellationToken,
    ) {
        let (ts, cancel) = spawn_station();
        let sessions = ts.sessions.clone();
        let node_id = ts.my_id.clone();
        let view = ts.sessions.view();
        let maker = ts.maker();
        let app_modes = ts.app_modes();
        (sessions, node_id, maker, app_modes, view, cancel)
    }

    /// Build an auth service with one known sysop user.
    fn test_auth() -> auth::AuthService {
        let config = auth::Config {
            users: vec![
                auth::AppUser::new(
                    "N7LEM".into(),
                    "N7LEM".into(),
                    auth::Credential::Password("secret".into()),
                    true,
                )
                .unwrap(),
            ],
            login_msg: "user: ".into(),
            password_msg: "password: ".into(),
            ctext: "Welcome\n".into(),
            node_id: "N7LEM".into(),
            srp_enabled: false,
        };
        let profiles =
            crate::store::profile::Handle::open(std::path::Path::new(":memory:")).unwrap();
        auth::AuthService::new(config, profiles)
    }

    /// Client-side helper wrapping a `DuplexStream` for telnet interaction.
    struct TelnetTestClient {
        reader: tokio::io::ReadHalf<tokio::io::DuplexStream>,
        writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    }

    impl TelnetTestClient {
        fn new(stream: tokio::io::DuplexStream) -> Self {
            let (reader, writer) = tokio::io::split(stream);
            Self { reader, writer }
        }

        /// Read all currently buffered bytes, accumulating over a short window.
        async fn read_available(&mut self) -> Vec<u8> {
            let mut acc = Vec::new();
            let mut buf = [0u8; 4096];
            let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match timeout(remaining, self.reader.read(&mut buf)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(n)) => acc.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            acc
        }

        /// Read bytes until `pattern` is found (or timeout).
        async fn read_until(&mut self, pattern: &[u8], dur: Duration) -> Vec<u8> {
            let mut acc = Vec::new();
            let deadline = tokio::time::Instant::now() + dur;
            let mut buf = [0u8; 1024];
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match timeout(remaining, self.reader.read(&mut buf)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(n)) => {
                        acc.extend_from_slice(&buf[..n]);
                        if acc.windows(pattern.len()).any(|w| w == pattern) {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            acc
        }

        /// Send a line terminated with CR (0x0D).
        async fn send_line(&mut self, text: &str) {
            let mut data = text.as_bytes().to_vec();
            data.push(0x0D);
            self.writer.write_all(&data).await.unwrap();
        }

        /// Send raw bytes.
        async fn send_raw(&mut self, bytes: &[u8]) {
            self.writer.write_all(bytes).await.unwrap();
        }
    }

    /// Run the full login sequence for a known user, returning accumulated output.
    async fn login_known_user(client: &mut TelnetTestClient) -> Vec<u8> {
        // Wait for IAC + login prompt.
        let initial = client.read_until(b"user: ", Duration::from_secs(2)).await;
        assert!(
            initial.windows(6).any(|w| w == b"user: "),
            "expected login prompt in: {:?}",
            String::from_utf8_lossy(&initial),
        );
        // Send username.
        client.send_line("N7LEM").await;
        // Wait for password prompt.
        let pw_prompt = client.read_until(b"password: ", Duration::from_secs(2)).await;
        assert!(
            pw_prompt.windows(10).any(|w| w == b"password: "),
            "expected password prompt in: {:?}",
            String::from_utf8_lossy(&pw_prompt),
        );
        // Send password.
        client.send_line("secret").await;
        // Wait for prompt ("N7LEM > ").
        let welcome = client.read_until(b"N7LEM > ", Duration::from_secs(2)).await;
        assert!(
            welcome.windows(8).any(|w| w == b"N7LEM > "),
            "expected node prompt in: {:?}",
            String::from_utf8_lossy(&welcome),
        );
        welcome
    }

    // --- Integration tests ---

    #[tokio::test]
    async fn negotiate_sends_iac_sequences() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        let data = client.read_available().await;

        // IAC WILL ECHO (0xFF 0xFB 0x01).
        assert!(
            data.windows(3).any(|w| w == [0xFF, 0xFB, 0x01]),
            "missing IAC WILL ECHO in: {data:02x?}",
        );
        // IAC WILL SGA (0xFF 0xFB 0x03).
        assert!(
            data.windows(3).any(|w| w == [0xFF, 0xFB, 0x03]),
            "missing IAC WILL SGA in: {data:02x?}",
        );

        cancel.cancel();
    }

    #[tokio::test]
    async fn login_prompt_sent() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        let data = client.read_until(b"user: ", Duration::from_secs(2)).await;

        assert!(
            data.windows(6).any(|w| w == b"user: "),
            "expected 'user: ' prompt in: {:?}",
            String::from_utf8_lossy(&data),
        );

        cancel.cancel();
    }

    #[tokio::test]
    async fn unknown_user_admitted_without_password() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);

        // Wait for login prompt.
        client.read_until(b"user: ", Duration::from_secs(2)).await;

        // Send unknown callsign — should skip password.
        client.send_line("W1AW").await;

        // Should get welcome text + prompt without password prompt.
        let response = client.read_until(b"N7LEM > ", Duration::from_secs(2)).await;
        let text = String::from_utf8_lossy(&response);

        assert!(text.contains("Welcome"), "expected welcome text in: {text:?}",);
        assert!(text.contains("N7LEM > "), "expected node prompt in: {text:?}",);
        // Should NOT have asked for password.
        assert!(
            !text.contains("password: "),
            "unexpected password prompt for unknown user in: {text:?}",
        );

        cancel.cancel();
    }

    #[tokio::test]
    async fn known_user_password_flow() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        let welcome = login_known_user(&mut client).await;
        let text = String::from_utf8_lossy(&welcome);
        assert!(text.contains("Welcome"), "expected welcome in: {text:?}");

        cancel.cancel();
    }

    #[tokio::test]
    async fn known_user_bad_password() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);

        // Wait for login prompt.
        client.read_until(b"user: ", Duration::from_secs(2)).await;
        client.send_line("N7LEM").await;

        // Wait for password prompt.
        client.read_until(b"password: ", Duration::from_secs(2)).await;
        client.send_line("wrong").await;

        // Should get "Invalid password" and re-prompt.
        let response = client.read_until(b"user: ", Duration::from_secs(2)).await;
        let text = String::from_utf8_lossy(&response);

        assert!(text.contains("Invalid password"), "expected 'Invalid password' in: {text:?}",);
        assert!(text.contains("user: "), "expected re-prompt for login in: {text:?}",);

        cancel.cancel();
    }

    #[tokio::test]
    async fn echo_characters_back() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Send individual characters (no CR yet).
        client.send_raw(b"ABC").await;

        // Read echoed data — each character should be echoed back.
        let echo = client.read_available().await;
        let text = String::from_utf8_lossy(&echo);

        assert!(text.contains('A'), "expected 'A' echo in: {text:?}");
        assert!(text.contains('B'), "expected 'B' echo in: {text:?}");
        assert!(text.contains('C'), "expected 'C' echo in: {text:?}");

        cancel.cancel();
    }

    #[tokio::test]
    async fn echo_crlf_on_enter() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Send bare CR (empty command).
        client.send_raw(&[0x0D]).await;

        // Read response — should contain \r\n echo plus the prompt.
        let response = client.read_until(b"N7LEM > ", Duration::from_secs(2)).await;

        assert!(
            response.windows(2).any(|w| w == b"\r\n"),
            "expected \\r\\n echo in: {response:02x?}",
        );

        cancel.cancel();
    }

    #[tokio::test]
    async fn echo_backspace_destructive() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Type a character, then backspace.
        client.send_raw(&[b'X', 0x08]).await;

        // Read echo — should contain BS SPACE BS (0x08 0x20 0x08).
        let echo = client.read_available().await;

        assert!(
            echo.windows(3).any(|w| w == [0x08, 0x20, 0x08]),
            "expected destructive backspace (08 20 08) in: {echo:02x?}",
        );

        cancel.cancel();
    }

    #[tokio::test]
    async fn command_response() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Send HELP command.
        client.send_line("HELP").await;

        // Read response — should contain "BYE" in help text and end with prompt.
        let response = client.read_until(b"N7LEM > ", Duration::from_secs(2)).await;
        let text = String::from_utf8_lossy(&response);

        assert!(text.contains("BYE"), "expected 'BYE' in help output: {text:?}",);
        assert!(text.contains("N7LEM > "), "expected prompt after help: {text:?}",);

        cancel.cancel();
    }

    #[tokio::test]
    async fn bye_disconnects() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        let server = tokio::spawn(async move {
            handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Send BYE.
        client.send_line("BYE").await;

        // Read farewell message.
        let response = client.read_until(b"73 de ubpq", Duration::from_secs(2)).await;
        let text = String::from_utf8_lossy(&response);

        assert!(text.contains("73 de ubpq"), "expected farewell message in: {text:?}",);

        // Server handler should return cleanly.
        let result = timeout(Duration::from_secs(2), server).await;
        assert!(result.is_ok(), "server handler did not return after BYE",);

        cancel.cancel();
    }

    #[tokio::test]
    async fn empty_line_shows_prompt() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Send bare CR (empty line).
        client.send_line("").await;

        // Should get just the prompt back.
        let response = client.read_until(b"N7LEM > ", Duration::from_secs(2)).await;
        let text = String::from_utf8_lossy(&response);

        assert!(text.contains("N7LEM > "), "expected prompt after empty line in: {text:?}",);

        cancel.cancel();
    }

    #[tokio::test]
    async fn users_command() {
        let (sessions, node_id, maker, app_modes, _view, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        tokio::spawn(async move {
            let _ = handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await;
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Send USERS command.
        client.send_line("USERS").await;

        // Read response — should contain node ID, session count, and the
        // telnet user's callsign as a Terminal session.
        let response = client.read_until(b"N7LEM > ", Duration::from_secs(2)).await;
        let text = String::from_utf8_lossy(&response);

        assert!(text.contains("1 sessions"), "expected 1 session in USERS output: {text:?}",);
        assert!(text.contains("Terminal("), "expected Terminal display in USERS output: {text:?}",);
        assert!(text.contains("N7LEM"), "expected callsign in USERS output: {text:?}",);
        assert!(text.contains("N7LEM > "), "expected prompt after USERS: {text:?}");

        cancel.cancel();
    }

    #[tokio::test]
    async fn bye_deregisters_session() {
        let (sessions, node_id, maker, app_modes, query_handle, cancel) = spawn_test_node();
        let auth_cfg = test_auth();
        let (client_stream, server_stream) = tokio::io::duplex(4096);

        let server = tokio::spawn(async move {
            handle_telnet_connection(
                server_stream,
                1,
                sessions,
                node_id,
                maker,
                app_modes,
                auth_cfg,
                Default::default(),
            )
            .await
        });

        let mut client = TelnetTestClient::new(client_stream);
        login_known_user(&mut client).await;

        // Verify session exists before disconnect.
        let sessions_before = query_handle.snapshot();
        assert_eq!(sessions_before.len(), 1, "expected 1 session before BYE");

        // Disconnect.
        client.send_line("BYE").await;
        let response = client.read_until(b"73 de ubpq", Duration::from_secs(2)).await;
        assert!(String::from_utf8_lossy(&response).contains("73 de ubpq"), "expected farewell",);

        // Wait for server handler to complete.
        let _ = timeout(Duration::from_secs(2), server).await;

        // Verify session was deregistered.
        let sessions_after = query_handle.snapshot();
        assert_eq!(sessions_after.len(), 0, "expected 0 sessions after BYE");

        cancel.cancel();
    }
}
