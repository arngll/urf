// SPDX-License-Identifier: ISC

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
//! station and runs the answering side of the forward session
//! (`apps::forward::session::answer`): the caller
//! proposes first, we answer `FS`, take its bodies, and then propose
//! what is queued for it.

use std::io;
use std::net::SocketAddr;

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};

use urf::mail::fbb::sid;
use urf::mail::fbb::sid::Offer;
use urf::mail::session::End;
use urf::types::port;
use urf::types::station;

use urf::mail::forward::session as forward;

use urf::circuit;
use urf::circuit::Close;
use urf::circuit::Reason;
use urf::circuit::Received;
use urf::mail::forward::session::Link;
use urf::serve;

/// Maximum input line length.
const MAX_LINE_LEN: usize = 512;

/// What a relay login asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Normal relay mode — connect to the configured BBS application.
    Relay,
    /// PAT gateway mode — `password$port$call` directing a connect to
    /// `remote`, over AX.25 on `port` or over NET/ROM when the port is
    /// `0`.
    Pat { port: Option<port::Num>, remote: station::Id },
}

/// A gateway login whose port or station will not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The text between the `$`s was not a port number.
    NotAPort(String),
    /// The text after the second `$` was not a callsign.
    NotACallsign(String),
}

/// Read a relay password for PAT gateway mode: `password$port$call`
/// with both fields present is a gateway login, anything else is a
/// relay login.
pub(crate) fn login_mode(password: &str) -> Result<Mode, Refusal> {
    let mut parts = password.splitn(3, '$');
    let (Some(_), Some(port), Some(call)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(Mode::Relay);
    };
    if port.is_empty() || call.is_empty() {
        return Ok(Mode::Relay);
    }
    let remote = station::Id::parse(call).map_err(|_| Refusal::NotACallsign(call.to_owned()))?;
    let port = match port {
        "0" => None,
        number => Some(number.parse().map_err(|_| Refusal::NotAPort(number.to_owned()))?),
    };
    Ok(Mode::Pat { port, remote })
}

#[derive(Clone)]
pub enum Login {
    Open,
    Checked(urf::auth::AuthService),
}

/// Start the relay server on `addr` as a background tokio task.
pub async fn start_relay_server(
    binding: serve::Binding,
    fallback_to_relay: bool,
    login: Login,
    packet: std::sync::Arc<urf::packetd::Protocol>,
    forward: Option<urf::mail::forward::Handle>,
) -> Result<JoinHandle<()>, io::Error> {
    let bound = serve::bind(binding, "Relay").await?;

    let fallback_msg = if fallback_to_relay {
        Some("No CMS connection available — using relay.\r\n".to_string())
    } else {
        None
    };

    Ok(bound.connections(move |stream, addr| {
        let forward = forward.clone();
        let login = login.clone();
        let packet = packet.clone();
        let fallback_msg = fallback_msg.clone();
        async move {
            handle_connection(
                stream,
                addr,
                &login,
                &packet,
                forward.as_ref(),
                fallback_msg.as_deref(),
            )
            .await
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

struct Wire<S> {
    io: S,
    held: bytes::BytesMut,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Link for Wire<S> {
    async fn recv(&mut self) -> Result<Received, circuit::Error> {
        if !self.held.is_empty() {
            return Ok(Received::Data(self.held.split().freeze()));
        }
        let mut chunk = vec![0u8; 4096];
        match self.io.read(&mut chunk).await {
            Ok(0) => Ok(Received::Closed(Close::normal())),
            Ok(n) => {
                chunk.truncate(n);
                Ok(Received::Data(bytes::Bytes::from(chunk)))
            }
            Err(e) => {
                Ok(Received::Closed(Close { reason: Reason::LinkFailure, detail: e.to_string() }))
            }
        }
    }

    async fn send(&mut self, data: bytes::Bytes) -> Result<(), circuit::Error> {
        self.io.write_all(&data).await.map_err(|_| circuit::Error::Disconnected)
    }

    async fn close(&mut self) {
        let _ = self.io.shutdown().await;
    }
}

/// Handle a single relay connection.
async fn handle_connection<S: AsyncRead + AsyncWrite + Unpin + Send>(
    stream: S,
    addr: SocketAddr,
    login: &Login,
    packet: &std::sync::Arc<urf::packetd::Protocol>,
    forward: Option<&urf::mail::forward::Handle>,
    fallback_msg: Option<&str>,
) -> io::Result<()> {
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_LINE_LEN));

    // Read callsign.
    let Some(callsign_str) = read_line(&mut framed).await else { return Ok(()) };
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
    let Some(password_line) = read_line(&mut framed).await else { return Ok(()) };
    let password = password_line.trim();

    if let Login::Checked(auth) = login {
        let secret = password.split('$').next().unwrap_or_default();
        match auth.verify_password(call.operator(), secret).await {
            urf::identity::Verified::Authenticated { .. } => {}
            urf::identity::Verified::Disabled => {
                framed.get_mut().write_all(b"Account disabled\r\n").await?;
                return Ok(());
            }
            urf::identity::Verified::Failed => {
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
            return pat_gateway(framed, &call, port, &remote, packet).await;
        }
        Err(Refusal::NotACallsign(text)) => {
            framed.get_mut().write_all(format!("{text} is not a callsign\r\n").as_bytes()).await?;
            return Ok(());
        }
        Err(Refusal::NotAPort(text)) => {
            framed
                .get_mut()
                .write_all(format!("{text} is not a port number\r\n").as_bytes())
                .await?;
            return Ok(());
        }
    }

    log::info!("Relay {addr}: {call} connecting (FBB mail relay)");

    // Send fallback message if configured.
    if let Some(msg) = fallback_msg {
        framed.get_mut().write_all(msg.as_bytes()).await?;
    }

    run_incoming_fbb(framed, addr, &call, forward).await
}

async fn pat_gateway<S: AsyncRead + AsyncWrite + Unpin + Send>(
    mut framed: Framed<S, LinesCodec>,
    id: &station::Id,
    port: Option<port::Num>,
    dst: &station::Id,
    packet: &std::sync::Arc<urf::packetd::Protocol>,
) -> io::Result<()> {
    use urf::packetd::ProtocolError;
    use urf::transport::endpoint_for;
    let endpoint = match endpoint_for(&packet.ports(), port, id, dst) {
        Ok(endpoint) => endpoint,
        Err(e) => {
            framed.get_mut().write_all(format!("Connect failed: {e}\r\n").as_bytes()).await?;
            return Ok(());
        }
    };
    let established = match packet.connect(endpoint).await {
        Ok(established) => established,
        Err(ProtocolError::NotConfigured) => {
            framed.get_mut().write_all(b"No packetd attached\r\n").await?;
            return Ok(());
        }
        Err(reason) => {
            framed.get_mut().write_all(format!("Connect failed: {reason}\r\n").as_bytes()).await?;
            return Ok(());
        }
    };
    let parts = framed.into_parts();
    let mut stream = parts.io;
    stream.write_all(format!("Connected to {dst}\r\n").as_bytes()).await?;
    let mut circuit = established.circuit;
    if !parts.read_buf.is_empty() && circuit.send(parts.read_buf.freeze()).await.is_err() {
        return Ok(());
    }
    join(stream, &mut circuit).await
}

async fn join<S: AsyncRead + AsyncWrite + Unpin + Send>(
    stream: S,
    circuit: &mut urf::circuit::Circuit,
) -> io::Result<()> {
    use urf::circuit::Received;
    let (mut from_client, mut to_client) = tokio::io::split(stream);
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
                Ok(Received::Reset(_) | Received::Lost(_) | Received::Terminal(_)) => {}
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
/// the caller's SID, then runs the answering side of the forward
/// session.  The relay always disconnects after the FBB session ends.
async fn run_incoming_fbb<S: AsyncRead + AsyncWrite + Unpin + Send>(
    mut framed: Framed<S, LinesCodec>,
    addr: SocketAddr,
    remote_call: &station::Id,
    forward: Option<&urf::mail::forward::Handle>,
) -> io::Result<()> {
    // Build and send our SID.
    let offer = match forward {
        Some(forward) => {
            forward.offer(remote_call).await.map_err(|e| io::Error::other(e.to_string()))?
        }
        None => None,
    };
    let offer = offer.unwrap_or_else(|| Offer::to(None));
    send_line(&mut framed, &offer.sid.line()).await?;
    send_line(&mut framed, ">").await?;

    // Read remote SID.  Skip empty lines and prompts.
    let their_sid = async {
        loop {
            let line = read_line(&mut framed).await?;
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

    let parts = framed.into_parts();
    let mut wire = Wire { io: parts.io, held: parts.read_buf };
    let Some(forward) = forward else {
        log::info!("Relay {addr}: {remote_call}: no BBS here to forward with; saying FQ");
        wire.send(bytes::Bytes::from_static(b"FQ\r")).await.map_err(io::Error::other)?;
        forward::hang_up(&mut wire, End::PartnerDisconnects).await;
        return Ok(());
    };
    match forward::answer(forward, remote_call, &mut wire, &offer.sid, &theirs, None).await {
        Ok(end) => log::info!("Relay {addr}: {remote_call} forwarding session ended: {end:?}"),
        Err(e) => log::warn!("Relay {addr}: {remote_call} forwarding session failed: {e}"),
    }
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
    use urf::test_util::password_hash;
    use urf::test_util::who;

    use tokio::net::{TcpListener, TcpStream};
    use tokio_util::sync::CancellationToken;
    use urf::mail::fbb::proposal::Disposition;
    use urf::mail::fbb::transfer;
    use urf::types::message;

    fn answering_forward(offered: Option<&'static str>) -> urf::mail::forward::Handle {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                match command {
                    urf::mail::forward::Command::Offer { reply, .. } => {
                        let _ = reply.send(offered.and_then(sid::parse_sid).map(|sid| Offer {
                            sid,
                            open_for: std::time::Duration::from_secs(120),
                        }));
                    }
                    urf::mail::forward::Command::TxQueue { reply, .. } => {
                        let _ = reply.send(Ok(Vec::new()));
                    }
                    urf::mail::forward::Command::Partner { reply, .. } => {
                        let _ = reply.send(Ok(None));
                    }
                    urf::mail::forward::Command::Dispositions { proposals, reply } => {
                        let _ = reply.send(vec![Disposition::Accept; proposals.len()]);
                    }
                    urf::mail::forward::Command::ReceiveMessage { reply, .. } => {
                        let _ = reply.send(Ok(message::Id(2)));
                    }
                    urf::mail::forward::Command::SessionEnded { reply, .. } => {
                        let _ = reply.send(());
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        });
        urf::mail::forward::Handle::new(tx)
    }

    #[tokio::test]
    async fn the_relay_listens_on_the_configured_interface() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let server = start_relay_server(
            serve::Binding { addr: free, cancel: cancel.clone(), tls: None },
            false,
            Login::Open,
            std::sync::Arc::new(urf::packetd::Protocol::none()),
            None,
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
        let (ts, _stations) = urf::test_util::spawn_station();
        ts.identity.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let login = Login::Checked(ts.auth.clone());
        let server = start_relay_server(
            serve::Binding { addr: free, cancel: cancel.clone(), tls: None },
            false,
            login,
            std::sync::Arc::new(urf::packetd::Protocol::none()),
            None,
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
        assert_eq!(answer("hunter2").await, "Password :\r\n[ubb-0.1.0-FHB$]\r\n>\r\n");

        cancel.cancel();
        let _ = server.await;
    }

    #[tokio::test]
    async fn a_pat_gateway_login_places_the_call_and_joins_the_caller_to_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use urf::circuit::Received;
        use urf::transport::Endpoint;
        let id = |s: &str| station::Id::parse(s).unwrap();
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let packet = std::sync::Arc::new(urf::test_util::Double::answering(calls_tx).protocol());
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let server = start_relay_server(
            serve::Binding { addr: free, cancel: cancel.clone(), tls: None },
            false,
            Login::Open,
            packet,
            None,
        )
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
        client.write_all(b"K1ABC\r\nsecret$7$W1AW\r\n").await.unwrap();
        let (endpoint, mut far) =
            tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
                .await
                .expect("the call is placed")
                .expect("the packet");
        assert_eq!(
            endpoint,
            Endpoint::Ax25 {
                port: Some(urf::types::port::Name::parse("hf0").unwrap()),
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
                .expect("the packet");
        assert_eq!(endpoint, Endpoint::Netrom { dst: id("DOTNOD"), user: id("K1ABC") });

        cancel.cancel();
        let _ = server.await;
    }

    #[tokio::test]
    async fn a_b1_partners_compressed_body_is_stored_as_it_was_written() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use urf::mail::fbb::lzhuf;
        use urf::mail::fbb::proposal::Disposition;
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let recorder = tokio::spawn(async move {
            let mut bodies = Vec::new();
            while let Some(command) = rx.recv().await {
                match command {
                    urf::mail::forward::Command::Offer { reply, .. } => {
                        let _ = reply.send(sid::parse_sid("[ubb-0.1.0-FHB1$]").map(|sid| Offer {
                            sid,
                            open_for: std::time::Duration::from_secs(120),
                        }));
                    }
                    urf::mail::forward::Command::Dispositions { reply, .. } => {
                        let _ = reply.send(vec![Disposition::Accept]);
                    }
                    urf::mail::forward::Command::ReceiveMessage { delivery, reply } => {
                        let _ = reply.send(Ok(message::Id(2)));
                        bodies.push(delivery.body.to_vec());
                    }
                    urf::mail::forward::Command::TxQueue { reply, .. } => {
                        let _ = reply.send(Ok(Vec::new()));
                    }
                    urf::mail::forward::Command::Partner { reply, .. } => {
                        let _ = reply.send(Ok(None));
                    }
                    urf::mail::forward::Command::SessionEnded { reply, .. } => {
                        let _ = reply.send(());
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            bodies
        });
        let forward = urf::mail::forward::Handle::new(tx);
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = CancellationToken::new();
        let server = start_relay_server(
            serve::Binding { addr: free, cancel: cancel.clone(), tls: None },
            false,
            Login::Open,
            std::sync::Arc::new(urf::packetd::Protocol::none()),
            Some(forward),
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
        let compressed = lzhuf::compress(b"body", lzhuf::Framing::B1).unwrap();
        client.write_all(&transfer::encode("Fifth try", &compressed, 0).unwrap()).await.unwrap();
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
        let framed = Framed::new(near, LinesCodec::new_with_max_length(MAX_LINE_LEN));
        let addr: SocketAddr = "127.0.0.1:6300".parse().unwrap();
        let call = station::Id::parse("VK2DOT").unwrap();
        let t0 = tokio::time::Instant::now();

        tokio::time::timeout(
            std::time::Duration::from_secs(600),
            run_incoming_fbb(framed, addr, &call, Some(&answering_forward(None))),
        )
        .await
        .expect("the relay lets a silent caller go")
        .unwrap();

        assert_eq!(t0.elapsed(), std::time::Duration::from_secs(120));
        caller.await.unwrap();
    }

    #[tokio::test]
    async fn the_relay_greets_a_partner_with_the_sid_its_block_allows() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                match command {
                    urf::mail::forward::Command::Offer { reply, .. } => {
                        let _ = reply.send(sid::parse_sid("[BPQ-6.0.24.1-FHB2$]").map(|sid| {
                            Offer { sid, open_for: std::time::Duration::from_secs(120) }
                        }));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        });
        let forward = urf::mail::forward::Handle::new(tx);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = listener.local_addr().unwrap();
        let caller = tokio::spawn(async move {
            let stream = TcpStream::connect(local_addr).await.unwrap();
            let mut framed = Framed::new(stream, LinesCodec::new());
            read_line(&mut framed).await.unwrap()
        });
        let (stream, addr) = listener.accept().await.unwrap();
        let framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_LINE_LEN));
        let call = station::Id::parse("VK2DOT").unwrap();

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_incoming_fbb(framed, addr, &call, Some(&forward)),
        )
        .await
        .expect("the relay stops when the caller hangs up")
        .unwrap();

        let sid = caller.await.unwrap();
        assert_eq!(sid, format!("[ubb-{}-FHB2$]", env!("CARGO_PKG_VERSION")));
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
            Ok(Mode::Pat { port: port::Num::new(2), remote: station::Id::parse("W1AW").unwrap() })
        );
        assert_eq!(
            login_mode("CMSTelnet$0$W1AW"),
            Ok(Mode::Pat { port: None, remote: station::Id::parse("W1AW").unwrap() })
        );
        assert_eq!(
            login_mode("pass$3$W1AW$extra"),
            Err(Refusal::NotACallsign("W1AW$extra".into()))
        );
        assert_eq!(login_mode("pass$vhf0$W1AW"), Err(Refusal::NotAPort("vhf0".into())));
    }

    // ── Incoming FBB protocol tests ─────────────────────────────────

    #[tokio::test]
    async fn the_relay_prompts_after_its_sid_and_the_caller_proposes_first() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = listener.local_addr().unwrap();
        let caller = tokio::spawn(async move {
            let stream = TcpStream::connect(local_addr).await.unwrap();
            let mut framed = Framed::new(stream, LinesCodec::new());
            assert_eq!(
                read_line(&mut framed).await.unwrap(),
                format!("[ubb-{}-FHB$]", env!("CARGO_PKG_VERSION"))
            );
            assert_eq!(read_line(&mut framed).await.unwrap(), ">");
            send_line(&mut framed, "[FBB-7.00-FHB$]").await.unwrap();
            send_line(&mut framed, "FF").await.unwrap();
            let parts = framed.into_parts();
            let mut stream = parts.io;
            let mut heard = parts.read_buf.to_vec();
            let mut buf = [0u8; 64];
            while !heard.ends_with(b"FQ\r") {
                let n = stream.read(&mut buf).await.unwrap();
                assert_ne!(n, 0, "closed after {:?}", String::from_utf8_lossy(&heard));
                heard.extend_from_slice(&buf[..n]);
            }
            assert_eq!(heard, b"FQ\r");
        });
        let (stream, addr) = listener.accept().await.unwrap();
        let framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_LINE_LEN));
        let call = station::Id::parse("VK2DOT").unwrap();

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_incoming_fbb(framed, addr, &call, Some(&answering_forward(None))),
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
        let encoded = transfer::encode(title, body, 0).unwrap();

        assert_eq!(
            transfer::decode(&encoded).unwrap(),
            (
                transfer::Body { title: title.into(), body: body.to_vec(), restart: 0 },
                encoded.len()
            )
        );
    }
}
