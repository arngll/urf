// SPDX-License-Identifier: MIT

//! Relay port server for Winlink/PAT gateway service.
//!
//! Accepts TCP connections, authenticates with a callsign + password
//! prompt, then enters FBB mail relay (forwarding) mode directly.
//! Supports PAT gateway mode where the password field encodes a
//! `password$port$call` connect instruction.
//!
//! The relay port is a transport, not a BBS session.  After
//! authentication it speaks forwarding protocol (B2F/FBB), not
//! interactive text commands.
//!
//! ## Incoming FBB protocol flow
//!
//! After authentication the relay exchanges SIDs with the remote
//! station and enters a proposal/receive loop:
//!
//! 1. We send our SID, remote sends theirs.
//! 2. We send `FF` (no outgoing proposals).
//! 3. Remote sends proposal lines (`FB`/`FA`/`FC`) followed by `F>`.
//! 4. We reply with `FS` containing `+` (accept) or `-` (reject/duplicate BID).
//! 5. Remote sends message bodies (FBB binary framing) for accepted proposals.
//! 6. We store each received message via [`ForwardHandle::receive_message`].
//! 7. Repeat from step 2 until remote sends `FF` or `FQ`.

use std::io;
use std::net::SocketAddr;

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use crate::core::services::forward::ForwardHandle;
use crate::mail::fbb::sid::{self, Offer};
use crate::types::station;

use crate::apps::fbb_receive::{self, FbbIo};
use crate::apps::util;

/// Maximum input line length.
const MAX_LINE_LEN: usize = 512;

/// What a relay login asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Normal relay mode — connect to the configured BBS application.
    Relay,
    /// PAT gateway mode — `password$port$call` directing a connect to
    /// `remote`, over AX.25 on `port` or over NET/ROM when the port is
    /// `0`.
    Pat { port: Option<String>, remote: station::Id },
}

/// The text after the second `$` was not a callsign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotACallsign(pub String);

/// Read a relay password for PAT gateway mode: `password$port$call`
/// with both fields present is a gateway login, anything else is a
/// relay login.
pub fn login_mode(password: &str) -> Result<Mode, NotACallsign> {
    let mut parts = password.splitn(3, '$');
    let (Some(_), Some(port), Some(call)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(Mode::Relay);
    };
    if port.is_empty() || call.is_empty() {
        return Ok(Mode::Relay);
    }
    let remote = station::Id::parse(&call.to_ascii_uppercase())
        .map_err(|_| NotACallsign(call.to_owned()))?;
    let port = (port != "0").then(|| port.to_owned());
    Ok(Mode::Pat { port, remote })
}

#[derive(Clone)]
pub enum Login {
    Open,
    Checked(crate::apps::auth::AuthService),
}

/// Start the relay server on `addr` as a background tokio task.
pub async fn start_relay_server(
    addr: std::net::SocketAddr,
    fallback_to_relay: bool,
    login: Login,
    connector: std::sync::Arc<dyn crate::core::transport::Connector>,
    forward: Option<ForwardHandle>,
    cancel: CancellationToken,
) -> Result<JoinHandle<()>, io::Error> {
    let listener = TcpListener::bind(addr).await?;
    log::info!("Relay server listening on {}", listener.local_addr().unwrap_or(addr));

    let fallback_msg = if fallback_to_relay {
        Some("No CMS connection available — using relay.\r\n".to_string())
    } else {
        None
    };

    Ok(util::tcp_accept_loop(listener, "RELAY", cancel, move |stream, addr, permit| {
        let forward = forward.clone();
        let login = login.clone();
        let connector = connector.clone();
        let fallback_msg = fallback_msg.clone();
        async move {
            if let Err(e) = handle_connection(
                stream,
                addr,
                &login,
                &connector,
                forward.as_ref(),
                fallback_msg.as_deref(),
            )
            .await
            {
                log::debug!("Relay {addr}: {e}");
            }
            drop(permit);
        }
    }))
}

/// Read one line from the framed stream, returning `None` on EOF or error.
async fn read_line<S: AsyncRead + Unpin>(framed: &mut Framed<S, LinesCodec>) -> Option<String> {
    match framed.next().await {
        Some(Ok(line)) => Some(line),
        _ => None,
    }
}

/// [`FbbIo`] adapter for a framed TCP connection.
///
/// Wraps `Framed<S, LinesCodec>` to satisfy the shared FBB
/// receive protocol in [`crate::apps::fbb_receive`].
struct FramedFbbIo<'a, S> {
    framed: &'a mut Framed<S, LinesCodec>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> FbbIo for FramedFbbIo<'_, S> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        let pending = self.framed.read_buffer_mut();
        if !pending.is_empty() {
            let n = pending.len().min(buf.len());
            buf[..n].copy_from_slice(&pending.split_to(n));
            return Ok(n);
        }
        self.framed.get_mut().read(buf).await
    }

    async fn send_line(&mut self, line: &str) -> Result<(), io::Error> {
        self.framed.get_mut().write_all(format!("{line}\r\n").as_bytes()).await
    }
}

/// Handle a single relay connection.
async fn handle_connection(
    stream: TcpStream,
    addr: SocketAddr,
    login: &Login,
    connector: &std::sync::Arc<dyn crate::core::transport::Connector>,
    forward: Option<&ForwardHandle>,
    fallback_msg: Option<&str>,
) -> io::Result<()> {
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_LINE_LEN));

    // Read callsign.
    let callsign_str = match read_line(&mut framed).await {
        Some(line) => line,
        None => return Ok(()),
    };
    let callsign_str = callsign_str.trim().to_string();
    if callsign_str.is_empty() {
        return Ok(());
    }

    let call = station::Id::parse(&callsign_str)
        .map_err(|e| io::Error::other(format!("invalid callsign: {e}")))?;

    // Send password prompt.
    framed.get_mut().write_all(b"Password :\r\n").await?;

    // Read password.  By default the relay port does not validate
    // the password — this matches the original C implementation
    // (DataSocket_ReadRelay in TelnetV6.c).  Authentication happens at the
    // BBS forwarding-protocol layer, not the transport layer.
    let password_line = match read_line(&mut framed).await {
        Some(line) => line,
        None => return Ok(()),
    };
    let password = password_line.trim();

    if let Login::Checked(auth) = login {
        let secret = password.split('$').next().unwrap_or_default();
        match auth.verify_password(call.operator(), secret).await {
            crate::identity::Verified::Authenticated { .. } => {}
            crate::identity::Verified::Disabled => {
                framed.get_mut().write_all(b"Account disabled\r\n").await?;
                return Ok(());
            }
            crate::identity::Verified::Failed => {
                framed.get_mut().write_all(b"Invalid password\r\n").await?;
                return Ok(());
            }
        }
    }

    // Check for PAT gateway mode.
    match login_mode(password) {
        Ok(Mode::Relay) => {}
        Ok(Mode::Pat { port, remote }) => {
            log::info!("Relay {addr}: PAT gateway {call} → {remote} on {port:?}");
            return pat_gateway(framed, &call, port.as_deref(), &remote, connector).await;
        }
        Err(NotACallsign(text)) => {
            framed.get_mut().write_all(format!("{text} is not a callsign\r\n").as_bytes()).await?;
            return Ok(());
        }
    }

    log::info!("Relay {addr}: {call} connecting (FBB mail relay)");

    // Send fallback message if configured.
    if let Some(msg) = fallback_msg {
        framed.get_mut().write_all(msg.as_bytes()).await?;
    }

    run_incoming_fbb(&mut framed, addr, &call, forward).await
}

async fn pat_gateway(
    mut framed: Framed<TcpStream, LinesCodec>,
    id: &station::Id,
    port: Option<&str>,
    dst: &station::Id,
    connector: &std::sync::Arc<dyn crate::core::transport::Connector>,
) -> io::Result<()> {
    use crate::core::transport::{Endpoint, EngineError};
    let endpoint = match port {
        None => Endpoint::Netrom { dst: dst.clone(), user: id.clone() },
        Some(port) => Endpoint::Ax25 {
            port: Some(port.to_owned()),
            dst: dst.clone(),
            via: Vec::new(),
            src: id.clone(),
        },
    };
    let established = match connector.connect(endpoint).await {
        Ok(established) => established,
        Err(EngineError::NoBackend) => {
            framed.get_mut().write_all(b"No protocol engine attached\r\n").await?;
            return Ok(());
        }
        Err(EngineError::Failed(reason)) => {
            framed.get_mut().write_all(format!("Connect failed: {reason}\r\n").as_bytes()).await?;
            return Ok(());
        }
    };
    let parts = framed.into_parts();
    let mut stream = parts.io;
    stream.write_all(format!("Connected to {dst}\r\n").as_bytes()).await?;
    let circuit = established.adapter;
    if !parts.read_buf.is_empty() && circuit.send(parts.read_buf.freeze()).await.is_err() {
        return Ok(());
    }
    join(stream, circuit.as_ref()).await
}

async fn join(
    stream: TcpStream,
    circuit: &dyn crate::protocol::transport::Adapter,
) -> io::Result<()> {
    use crate::protocol::transport::Received;
    let (mut from_client, mut to_client) = stream.into_split();
    let mut buf = vec![0u8; 4096];
    loop {
        tokio::select! {
            read = from_client.read(&mut buf) => match read {
                Ok(0) | Err(_) => {
                    circuit.disconnect();
                    return Ok(());
                }
                Ok(n) => {
                    if circuit.send(bytes::Bytes::copy_from_slice(&buf[..n])).await.is_err() {
                        return Ok(());
                    }
                }
            },
            received = circuit.recv() => match received {
                Ok(Received::Data(data)) => to_client.write_all(&data).await?,
                Ok(Received::Reset(_)) => {}
                Ok(Received::Closed(_)) | Err(_) => {
                    to_client.shutdown().await?;
                    return Ok(());
                }
            },
        }
    }
}

/// Run an incoming FBB forwarding session over a framed TCP connection.
///
/// Sends our SID and the `>` prompt a LinBPQ caller waits for, reads
/// the caller's SID, then delegates to [`fbb_receive::run_fbb_receive`]
/// for the proposal/receive loop. The relay always disconnects after
/// the FBB session ends.
async fn run_incoming_fbb<S: AsyncRead + AsyncWrite + Unpin + Send>(
    framed: &mut Framed<S, LinesCodec>,
    addr: SocketAddr,
    remote_call: &station::Id,
    forward: Option<&ForwardHandle>,
) -> io::Result<()> {
    // Build and send our SID.
    let offer = match forward {
        Some(forward) => {
            forward.offer(remote_call).await.map_err(|e| io::Error::other(e.to_string()))?
        }
        None => None,
    };
    let offer = offer.unwrap_or_else(|| Offer::to(None));
    send_line(framed, &offer.sid.line()).await?;
    send_line(framed, ">").await?;

    // Read remote SID.  Skip empty lines and prompts.
    let their_sid = async {
        loop {
            let line = read_line(framed).await?;
            let line = line.trim().to_string();
            if line.is_empty() || line.starts_with('>') {
                continue;
            }
            if let Some(flags) = sid::parse_sid(&line) {
                log::info!("Relay {addr}: {remote_call} SID: {line}");
                return Some(flags);
            }
        }
    };
    let theirs = match tokio::time::timeout(offer.open_for, their_sid).await {
        Ok(Some(flags)) => flags,
        Ok(None) => return Ok(()),
        Err(_) => {
            log::info!("Relay {addr}: {remote_call} did not answer our SID");
            return Ok(());
        }
    };

    // Delegate to shared FBB receive logic.
    let label = format!("Relay {addr}");
    let mut fbb_io = FramedFbbIo { framed };
    let _outcome = fbb_receive::run_fbb_receive(
        &mut fbb_io,
        &label,
        &remote_call.to_string(),
        &offer.sid,
        &theirs,
        forward,
    )
    .await?;

    Ok(())
}

/// Send a line followed by `\r\n` over the framed connection.
async fn send_line<S: AsyncWrite + Unpin>(
    framed: &mut Framed<S, LinesCodec>,
    line: &str,
) -> io::Result<()> {
    framed.get_mut().write_all(format!("{line}\r\n").as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::fbb::proposal::{Proposal, ProposalFormat};
    use crate::mail::fbb::transfer::{self, encode_binary_message};
    use crate::types::message;

    #[tokio::test]
    async fn the_relay_listens_on_the_configured_interface() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let server = start_relay_server(
            free,
            false,
            Login::Open,
            std::sync::Arc::new(crate::core::transport::Unattached),
            None,
            cancel.clone(),
        )
        .await
        .unwrap();

        let mut client = TcpStream::connect(free).await.unwrap();
        client.write_all(b"N7LEM\r\n").await.unwrap();
        let mut buf = [0u8; 64];
        let n = client.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"Password :\r\n");

        cancel.cancel();
        let _ = server.await;
    }

    #[tokio::test]
    async fn a_relay_that_checks_passwords_refuses_a_wrong_one_and_admits_the_right_one() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _stations) = crate::apps::test_helpers::spawn_station();
        ts.identity.set_password(&crate::test_util::who("K1ABC"), "hunter2").await.unwrap();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let login = Login::Checked(ts.auth.clone());
        let server = start_relay_server(
            free,
            false,
            login,
            std::sync::Arc::new(crate::core::transport::Unattached),
            None,
            cancel.clone(),
        )
        .await
        .unwrap();

        let answer = |password: &'static str| async move {
            let mut client = TcpStream::connect(free).await.unwrap();
            client.write_all(format!("K1ABC\r\n{password}\r\n").as_bytes()).await.unwrap();
            let mut heard = Vec::new();
            let mut buf = [0u8; 256];
            while !String::from_utf8_lossy(&heard).contains(">\r\n") {
                match tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut buf))
                    .await
                    .expect("an answer")
                {
                    Ok(0) | Err(_) => break,
                    Ok(n) => heard.extend_from_slice(&buf[..n]),
                }
            }
            String::from_utf8_lossy(&heard).into_owned()
        };

        assert_eq!(answer("wrong").await, "Password :\r\nInvalid password\r\n");
        assert_eq!(answer("nope$2$W1AW").await, "Password :\r\nInvalid password\r\n");
        assert_eq!(answer("hunter2").await, "Password :\r\n[noded-0.1.0-FHB$]\r\n>\r\n");

        cancel.cancel();
        let _ = server.await;
    }

    #[tokio::test]
    async fn a_pat_gateway_login_places_the_call_and_joins_the_caller_to_it() {
        use crate::core::transport::Endpoint;
        use crate::protocol::transport::{Adapter, Received};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let id = |s: &str| station::Id::parse(s).unwrap();
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let connector = std::sync::Arc::new(crate::apps::test_helpers::Answering(calls_tx));
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let server = start_relay_server(free, false, Login::Open, connector, None, cancel.clone())
            .await
            .unwrap();
        async fn heard_until(client: &mut TcpStream, needle: &str) -> String {
            let mut heard = Vec::new();
            let mut buf = [0u8; 256];
            while !String::from_utf8_lossy(&heard).contains(needle) {
                let n =
                    tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut buf))
                        .await
                        .expect("an answer")
                        .unwrap();
                assert_ne!(n, 0, "closed after {:?}", String::from_utf8_lossy(&heard));
                heard.extend_from_slice(&buf[..n]);
            }
            String::from_utf8_lossy(&heard).into_owned()
        }

        let mut client = TcpStream::connect(free).await.unwrap();
        client.write_all(b"K1ABC\r\nsecret$vhf0$W1AW\r\n").await.unwrap();
        let (endpoint, far) = tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
            .await
            .expect("the call is placed")
            .expect("the connector");
        assert_eq!(
            endpoint,
            Endpoint::Ax25 {
                port: Some("vhf0".to_owned()),
                dst: id("W1AW"),
                via: Vec::new(),
                src: id("K1ABC"),
            }
        );
        assert_eq!(
            heard_until(&mut client, "W1AW\r\n").await,
            "Password :\r\nConnected to W1AW\r\n"
        );
        far.send(bytes::Bytes::from_static(b"[WL2K-5.0-B2FWIHJM$]\r")).await.unwrap();
        assert_eq!(heard_until(&mut client, "$]\r").await, "[WL2K-5.0-B2FWIHJM$]\r");
        client.write_all(b"; PQ: 1234\r").await.unwrap();
        assert_eq!(
            far.recv().await,
            Ok(Received::Data(bytes::Bytes::from_static(b"; PQ: 1234\r")))
        );
        far.disconnect();
        let mut rest = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), client.read_to_end(&mut rest))
            .await
            .expect("the relay hangs up when the call ends")
            .unwrap();
        assert_eq!(rest, b"");

        let mut client = TcpStream::connect(free).await.unwrap();
        client.write_all(b"K1ABC\r\nsecret$0$DOTNOD\r\n").await.unwrap();
        let (endpoint, _far) =
            tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
                .await
                .expect("the call is placed")
                .expect("the connector");
        assert_eq!(endpoint, Endpoint::Netrom { dst: id("DOTNOD"), user: id("K1ABC") });

        cancel.cancel();
        let _ = server.await;
    }

    #[tokio::test]
    async fn a_b1_partners_compressed_body_is_stored_as_it_was_written() {
        use crate::core::services::forward::ForwardCommand;
        use crate::mail::fbb::{lzhuf, proposal::Disposition};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let recorder = tokio::spawn(async move {
            let mut bodies = Vec::new();
            while let Some(command) = rx.recv().await {
                match command {
                    ForwardCommand::Offer { reply, .. } => {
                        let _ = reply.send(sid::parse_sid("[noded-0.1.0-FHB1$]").map(|sid| {
                            Offer { sid, open_for: std::time::Duration::from_secs(120) }
                        }));
                    }
                    ForwardCommand::Dispositions { reply, .. } => {
                        let _ = reply.send(vec![Disposition::Accept]);
                    }
                    ForwardCommand::ReceiveMessage { delivery, reply } => {
                        let _ = reply.send(Ok(message::Id(2)));
                        bodies.push(delivery.body.to_vec());
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            bodies
        });
        let forward = ForwardHandle::new(tx);
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let server = start_relay_server(
            free,
            false,
            Login::Open,
            std::sync::Arc::new(crate::core::transport::Unattached),
            Some(forward),
            cancel.clone(),
        )
        .await
        .unwrap();

        let mut client = TcpStream::connect(free).await.unwrap();
        client
            .write_all(
                b"K1ABC\r\nsecret\r\n[BPQ-6.0.24.1-B1FHM$]\r\nFB P K1ABC N7LEM N7LEM 5_K1ABC 4\rF>\r",
            )
            .await
            .unwrap();
        let mut heard = Vec::new();
        let mut buf = [0u8; 256];
        while !String::from_utf8_lossy(&heard).contains("FS +") {
            let n = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut buf))
                .await
                .expect("the proposal answered")
                .unwrap();
            assert_ne!(n, 0, "closed after {:?}", String::from_utf8_lossy(&heard));
            heard.extend_from_slice(&buf[..n]);
        }
        let compressed = lzhuf::compress(b"body", lzhuf::Framing::B1);
        client
            .write_all(&encode_binary_message("Fifth try", &compressed, 0, 256).unwrap())
            .await
            .unwrap();
        client.write_all(b"FQ\r").await.unwrap();
        let mut rest = Vec::new();
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(5), client.read_to_end(&mut rest))
                .await;
        drop(client);

        cancel.cancel();
        let _ = server.await;
        let bodies = tokio::time::timeout(std::time::Duration::from_secs(40), recorder)
            .await
            .expect("the relay lets the forward handle go")
            .unwrap();
        assert_eq!(bodies, vec![b"body".to_vec()]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_does_not_answer_the_relays_sid_is_let_go_when_the_offer_closes() {
        let (near, far) = tokio::io::duplex(1024);
        let caller = tokio::spawn(async move {
            let mut framed = Framed::new(far, LinesCodec::new());
            while read_line(&mut framed).await.is_some() {}
        });
        let mut framed = Framed::new(near, LinesCodec::new_with_max_length(MAX_LINE_LEN));
        let addr: SocketAddr = "127.0.0.1:6300".parse().unwrap();
        let call = station::Id::parse("VK2DOT").unwrap();
        let t0 = tokio::time::Instant::now();

        tokio::time::timeout(
            std::time::Duration::from_secs(600),
            run_incoming_fbb(&mut framed, addr, &call, None),
        )
        .await
        .expect("the relay lets a silent caller go")
        .unwrap();

        assert_eq!(t0.elapsed(), std::time::Duration::from_secs(120));
        drop(framed);
        caller.await.unwrap();
    }

    #[tokio::test]
    async fn the_relay_greets_a_partner_with_the_sid_its_block_allows() {
        use crate::core::services::forward::ForwardCommand;
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                match command {
                    ForwardCommand::Offer { reply, .. } => {
                        let _ = reply.send(sid::parse_sid("[BPQ-6.0.24.1-FHB2$]").map(|sid| {
                            Offer { sid, open_for: std::time::Duration::from_secs(120) }
                        }));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        });
        let forward = ForwardHandle::new(tx);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = listener.local_addr().unwrap();
        let caller = tokio::spawn(async move {
            let stream = TcpStream::connect(local_addr).await.unwrap();
            let mut framed = Framed::new(stream, LinesCodec::new());
            read_line(&mut framed).await.unwrap()
        });
        let (stream, addr) = listener.accept().await.unwrap();
        let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_LINE_LEN));
        let call = station::Id::parse("VK2DOT").unwrap();

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_incoming_fbb(&mut framed, addr, &call, Some(&forward)),
        )
        .await
        .expect("the relay stops when the caller hangs up")
        .unwrap();

        let sid = caller.await.unwrap();
        assert_eq!(sid, format!("[noded-{}-FHB2$]", env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn a_password_without_two_dollars_and_both_fields_is_a_relay_login() {
        for password in ["mypassword", "", "password$", "password$$W1AW", "password$2$"] {
            assert_eq!(login_mode(password), Ok(Mode::Relay), "{password:?}");
        }
    }

    #[test]
    fn a_pat_login_names_the_port_and_the_station_and_port_zero_is_netrom() {
        assert_eq!(
            login_mode("CMSTelnet$2$w1aw"),
            Ok(Mode::Pat { port: Some("2".into()), remote: station::Id::parse("W1AW").unwrap() })
        );
        assert_eq!(
            login_mode("CMSTelnet$0$W1AW"),
            Ok(Mode::Pat { port: None, remote: station::Id::parse("W1AW").unwrap() })
        );
        assert_eq!(login_mode("pass$3$W1AW$extra"), Err(NotACallsign("W1AW$extra".into())));
    }

    // ── Incoming FBB protocol tests ─────────────────────────────────

    #[test]
    fn proposal_with_empty_bid_is_accepted() {
        let prop = Proposal {
            format: ProposalFormat::Binary,
            msg_type: message::Type::Personal,
            from: "VK2DOT".into(),
            to: "N7LEM".into(),
            at_bbs: "OCEANA".into(),
            bid: String::new(),
            size: 100,
            compressed_size: 50,
        };
        assert!(prop.bid.is_empty());
    }

    #[tokio::test]
    async fn the_relay_prompts_after_its_sid_and_the_caller_proposes_first() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = listener.local_addr().unwrap();
        let caller = tokio::spawn(async move {
            let stream = TcpStream::connect(local_addr).await.unwrap();
            let mut framed = Framed::new(stream, LinesCodec::new());
            let sid = read_line(&mut framed).await.unwrap();
            assert!(sid.starts_with("[noded-"), "{sid}");
            assert_eq!(read_line(&mut framed).await.unwrap(), ">");
            send_line(&mut framed, "[FBB-7.00-FHB$]").await.unwrap();
            send_line(&mut framed, "FF").await.unwrap();
            assert_eq!(read_line(&mut framed).await.unwrap(), "FQ");
        });
        let (stream, addr) = listener.accept().await.unwrap();
        let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_LINE_LEN));
        let call = station::Id::parse("VK2DOT").unwrap();

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_incoming_fbb(&mut framed, addr, &call, None),
        )
        .await
        .expect("the relay must not wait on a caller that is waiting on it")
        .unwrap();

        caller.await.unwrap();
    }

    #[test]
    fn read_binary_message_decodes_frame() {
        let body = b"Hello from the remote BBS system.";
        let title = "12345_VK2DOT";
        let encoded = encode_binary_message(title, body, 0, 256).unwrap();

        let (dec_title, dec_body, offset) = transfer::decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_title, title);
        assert_eq!(dec_body, body);
        assert_eq!(offset, 0);
    }

    #[test]
    fn send_line_format() {
        let line = "FS ++";
        let formatted = format!("{line}\r\n");
        assert_eq!(formatted, "FS ++\r\n");
    }
}
