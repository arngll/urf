// SPDX-License-Identifier: ISC

//! Relay port server for Winlink/PAT gateway service.
//!
//! Accepts TCP connections, reads a callsign and a password, and then
//! runs a mail forwarding session.  A password of the form
//! `password$port$call` selects PAT gateway mode, which connects the
//! client to the station `call` instead.
//!
//! The relay port is not a BBS session.  After login it speaks the
//! forwarding protocol (B2F/FBB) and takes no interactive text commands.
//!
//! ## Incoming FBB protocol flow
//!
//! After login the relay exchanges SIDs with the remote station and runs
//! the answering side of the forward session
//! ([`messagesd_client::forward::session::answer`]).  The caller proposes first.
//! We answer with `FS`, receive the bodies of the messages we accepted,
//! and then propose what is queued for the caller.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Buf, BytesMut};
use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::time::Instant;
use tokio_util::codec::{Decoder, Framed};

use urf::port;
use urf::silence::unless_silent;
use urf::station;
use urf_forward::fbb::BBS_IDLE_TIME;
use urf_forward::fbb::sid;
use urf_forward::fbb::sid::Offer;
use urf_forward::session::End;

use messagesd_client::forward::Gone;
use messagesd_client::forward::session as forward;

use messagesd_client::forward::session::Link;
use urf::circuit;
use urf::circuit::{Circuit, Close, Reason, Received, unless_long_gone};
use urf::packetd::ProtocolError;
use urf::transport::{NoSuchPort, endpoint_for};
use userd_client::auth::{AuthService, Refused};
use userd_client::{Unanswered, unless_answered};

/// Maximum input line length.
const MAX_LINE_LEN: usize = 512;

const CHUNK: usize = 4096;

/// What a relay login asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Normal relay mode: forward mail with this station's BBS.
    Relay,
    /// PAT gateway mode, `password$port$call`: connect to `remote`, over
    /// AX.25 on `port`, or over NET/ROM when the port is `0`.
    Pat { port: Option<port::Num>, remote: station::Id },
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refusal {
    #[error("Account disabled")]
    Disabled,
    #[error("Invalid password")]
    WrongPassword,
    #[error("Service not available")]
    PasswordUnchecked,
    /// The text between the `$`s was not a port number.
    #[error("{0} is not a port number")]
    NotAPort(String),
    /// The text after the second `$` was not an address.
    #[error("{0} is not an address")]
    NotAnAddress(String),
    #[error("Connect failed: {0}")]
    NoSuchPort(#[from] NoSuchPort),
    #[error("No packetd attached")]
    NoPacketd,
    #[error("Connect failed: {0}")]
    NotConnected(ProtocolError),
}

/// Parse a relay password.  `password$port$call`, with neither the port
/// nor the call empty, is a gateway login, and anything else is a relay
/// login.
pub(crate) fn login_mode(password: &str) -> Result<Mode, Refusal> {
    let mut parts = password.splitn(3, '$');
    let (Some(_), Some(port), Some(call)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(Mode::Relay);
    };
    if port.is_empty() || call.is_empty() {
        return Ok(Mode::Relay);
    }
    let remote = call.parse::<station::Id>().map_err(|_| Refusal::NotAnAddress(call.to_owned()))?;
    let port = match port {
        "0" => None,
        number => Some(number.parse().map_err(|_| Refusal::NotAPort(number.to_owned()))?),
    };
    Ok(Mode::Pat { port, remote })
}

#[derive(Debug, Default)]
struct Lines {
    after_cr: bool,
}

impl Lines {
    fn drop_lf_of_pair(&mut self, buf: &mut BytesMut) {
        let Some(&first) = buf.first() else {
            return;
        };
        if self.after_cr && first == b'\n' {
            buf.advance(1);
        }
        self.after_cr = false;
    }
}

impl Decoder for Lines {
    type Item = String;
    type Error = io::Error;

    fn decode(&mut self, buf: &mut BytesMut) -> io::Result<Option<String>> {
        self.drop_lf_of_pair(buf);
        let end = buf.iter().position(|octet| matches!(octet, b'\r' | b'\n'));
        if end.unwrap_or(buf.len()) > MAX_LINE_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the line is too long"));
        }
        let Some(end) = end else {
            return Ok(None);
        };
        let line = buf.split_to(end);
        self.after_cr = buf.get_u8() == b'\r';
        let line = String::from_utf8(line.to_vec())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(Some(line))
    }
}

/// Read one line from the framed stream, returning `None` on EOF or error.
async fn read_line<S: AsyncRead + Unpin>(framed: &mut Framed<S, Lines>) -> Option<String> {
    match framed.next().await {
        Some(Ok(line)) => Some(line),
        _ => None,
    }
}

async fn login_line<S: AsyncRead + Unpin>(
    framed: &mut Framed<S, Lines>,
) -> io::Result<Option<String>> {
    Ok(unless_silent("the client", BBS_IDLE_TIME, read_line(framed)).await?)
}

struct Wire<S> {
    io: S,
    held: BytesMut,
    lines: Lines,
}

impl<S> Wire<S> {
    fn after_login(framed: Framed<S, Lines>) -> Self {
        let parts = framed.into_parts();
        Self { io: parts.io, held: parts.read_buf, lines: parts.codec }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Wire<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self { io, held, lines } = self.get_mut();
        loop {
            lines.drop_lf_of_pair(held);
            if !held.is_empty() {
                let length = held.len().min(buf.remaining());
                buf.put_slice(&held.split_to(length));
                return Poll::Ready(Ok(()));
            }
            let mut chunk = [0; CHUNK];
            let mut read = ReadBuf::new(&mut chunk);
            ready!(Pin::new(&mut *io).poll_read(cx, &mut read))?;
            if read.filled().is_empty() {
                return Poll::Ready(Ok(()));
            }
            held.extend_from_slice(read.filled());
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Wire<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

async fn unless_partner_idle<T>(io: impl Future<Output = T>) -> Result<T, Gone> {
    tokio::time::timeout(BBS_IDLE_TIME, io).await.map_err(|_| Gone::Silent(BBS_IDLE_TIME))
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Link for Wire<S> {
    async fn recv(&mut self) -> Result<Received, Gone> {
        let mut data = BytesMut::with_capacity(CHUNK);
        let read = unless_partner_idle(self.read_buf(&mut data)).await?;
        Ok(match read {
            Ok(0) => Received::Closed(Close::normal()),
            Ok(_) => Received::Data(data.freeze()),
            Err(e) => {
                let detail = e.to_string();
                Received::Closed(Close { reason: Reason::LinkFailure, detail })
            }
        })
    }

    async fn send(&mut self, mut data: bytes::Bytes) -> Result<(), Gone> {
        while data.has_remaining() {
            match unless_partner_idle(self.io.write_buf(&mut data)).await? {
                Ok(0) | Err(_) => return Err(Gone::HungUp),
                Ok(_) => {}
            }
        }
        Ok(())
    }

    async fn close(&mut self) {
        let _ = self.io.shutdown().await;
    }
}

/// Handle a single relay connection.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin + Send>(
    stream: S,
    hung_up: impl Future<Output = ()>,
    addr: SocketAddr,
    auth: &AuthService,
    packet: &urf::packetd::Protocol,
    forward: Option<&messagesd_client::forward::Handle>,
) -> io::Result<()> {
    let mut framed = Framed::new(stream, Lines::default());

    let Some(address_str) = login_line(&mut framed).await? else { return Ok(()) };
    let address_str = address_str.trim().to_string();
    if address_str.is_empty() {
        return Ok(());
    }

    let call = address_str
        .parse::<station::Id>()
        .map_err(|e| io::Error::other(format!("invalid address: {e}")))?;

    framed.get_mut().write_all(b"Password :\r\n").await?;

    let Some(password_line) = login_line(&mut framed).await? else { return Ok(()) };
    let password = password_line.trim();

    match admitted(call, password, auth, packet, addr).await {
        Ok(Admitted::Relay) => {}
        Ok(Admitted::Pat { remote, circuit }) => {
            send_line(framed.get_mut(), &format!("Connected to {remote}")).await?;
            carry(circuit, Wire::after_login(framed), hung_up).await;
            return Ok(());
        }
        Err(refusal) => return send_line(framed.get_mut(), &refusal.to_string()).await,
    }

    log::info!("Relay {addr}: {call} connecting (FBB mail relay)");

    run_incoming_fbb(framed, addr, &call, forward).await
}

async fn carry<S>(circuit: Circuit, client: Wire<S>, hung_up: impl Future<Output = ()>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (sender, output) = (circuit.sender(), circuit.output());
    if unless_long_gone(hung_up, circuit::relay(circuit, client)).await.is_some() {
        return;
    }
    let mut last_activity = Instant::now();
    let left = output.unless_idle(&mut last_activity, BBS_IDLE_TIME, sender.leave()).await;
    if let Err(idle) = left {
        log::info!("left a call before packetd had taken everything sent to it: {idle}");
    }
}

enum Admitted {
    Relay,
    Pat { remote: station::Id, circuit: Circuit },
}

async fn admitted(
    call: station::Id,
    password: &str,
    auth: &AuthService,
    packet: &urf::packetd::Protocol,
    addr: SocketAddr,
) -> Result<Admitted, Refusal> {
    let secret = password.split('$').next().unwrap_or_default();
    match unless_answered(call, auth.log_in("Relay", call.operator(), secret)).await {
        Ok(Ok(_)) => {}
        Ok(Err(Refused::Disabled)) => return Err(Refusal::Disabled),
        Ok(Err(Refused::WrongPassword)) => return Err(Refusal::WrongPassword),
        Err(Unanswered) => return Err(Refusal::PasswordUnchecked),
    }
    match login_mode(password)? {
        Mode::Relay => Ok(Admitted::Relay),
        Mode::Pat { port, remote } => {
            log::info!("Relay {addr}: PAT gateway {call} → {remote} on {port:?}");
            let circuit = dial(&call, port, &remote, packet).await?;
            Ok(Admitted::Pat { remote, circuit })
        }
    }
}

async fn dial(
    id: &station::Id,
    port: Option<port::Num>,
    dst: &station::Id,
    packet: &urf::packetd::Protocol,
) -> Result<Circuit, Refusal> {
    packet.until_attached().await;
    let endpoint = endpoint_for(&packet.ports(), port, id, dst)?;
    match packet.connect(endpoint).await {
        Ok(established) => Ok(established.circuit),
        Err(ProtocolError::NotConfigured) => Err(Refusal::NoPacketd),
        Err(reason) => Err(Refusal::NotConnected(reason)),
    }
}

/// Run an incoming FBB forwarding session over a framed TCP connection.
///
/// Sends our SID and the `>` prompt a LinBPQ caller waits for, reads
/// the caller's SID, then runs the answering side of the forward
/// session.  The relay always disconnects after the FBB session ends.
async fn run_incoming_fbb<S: AsyncRead + AsyncWrite + Unpin + Send>(
    mut framed: Framed<S, Lines>,
    addr: SocketAddr,
    remote_call: &station::Id,
    forward: Option<&messagesd_client::forward::Handle>,
) -> io::Result<()> {
    let offer = match forward {
        Some(forward) => match forward.offer(remote_call).await {
            Ok(offer) => offer,
            Err(e) => {
                log::error!("Relay {addr}: hanging up on {remote_call}: {e}");
                return Ok(());
            }
        },
        None => None,
    };
    let greeting = offer.unwrap_or_else(|| Offer::to(None));
    send_line(framed.get_mut(), &greeting.sid.line()).await?;
    send_line(framed.get_mut(), ">").await?;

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
    let theirs = match tokio::time::timeout(greeting.open_for, their_sid).await {
        Ok(Some(flags)) => flags,
        Ok(None) => return Ok(()),
        Err(_) => {
            log::info!("Relay {addr}: {remote_call} did not answer our SID");
            return Ok(());
        }
    };

    let mut wire = Wire::after_login(framed);
    let Some(forward) = forward else {
        log::info!("Relay {addr}: {remote_call}: no BBS here to forward with; saying FQ");
        wire.send(bytes::Bytes::from_static(b"FQ\r")).await.map_err(io::Error::other)?;
        forward::hang_up(&mut wire, End::PartnerDisconnects).await;
        return Ok(());
    };
    match forward::answer(forward, remote_call, &mut wire, offer, &theirs).await {
        Ok(end) => log::info!("Relay {addr}: {remote_call} forwarding session ended: {end:?}"),
        Err(e) => log::warn!("Relay {addr}: {remote_call} forwarding session failed: {e}"),
    }
    Ok(())
}

/// Send a line followed by `\r\n`.
async fn send_line<S: AsyncWrite + Unpin>(io: &mut S, line: &str) -> io::Result<()> {
    io.write_all(format!("{line}\r\n").as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::testing::who;

    use messagesd_client::message::Requester;
    use std::future::pending;
    use std::sync::Arc;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_util::codec::LinesCodec;
    use urf::hangup::Watch;
    use urf::packetd::Protocol;
    use urf_config::{ForwardRemoteConfig, Forwarding, MailConfig};
    use urf_forward::fbb::transfer;
    use urf_mail::message;

    fn forward_with_no_partner() -> messagesd_client::forward::Handle {
        messagesd::test_util::served().client.forward()
    }

    fn messagesd_forwarding_to(partner: ForwardRemoteConfig) -> messagesd_client::Client {
        let mail = MailConfig { forward_remotes: vec![partner], ..MailConfig::default() };
        messagesd::test_util::served_with(mail).client
    }

    async fn users() -> AuthService {
        let auth = userd::test_util::served().client.auth;
        auth.set_password(&who("K1ABC"), "secret").await.unwrap();
        auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
        auth
    }

    async fn connected(
        auth: AuthService,
        packet: Arc<Protocol>,
        forward: Option<messagesd_client::forward::Handle>,
    ) -> (TcpStream, tokio::task::JoinHandle<io::Result<()>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (stream, remote) = listener.accept().await.unwrap();
        let serving = tokio::spawn(async move {
            serve(stream, pending(), remote, &auth, &packet, forward.as_ref()).await
        });
        (client, serving)
    }

    async fn heard_until(client: &mut TcpStream, needle: &str) -> String {
        let mut heard = Vec::new();
        let mut buf = [0u8; 256];
        while !String::from_utf8_lossy(&heard).contains(needle) {
            let n = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut buf))
                .await
                .expect("an answer")
                .unwrap();
            assert_ne!(n, 0, "closed after {:?}", String::from_utf8_lossy(&heard));
            heard.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&heard).into_owned()
    }

    async fn forwarding_with(end: &str) -> String {
        let forward = forward_with_no_partner();
        let (mut client, _serving) =
            connected(users().await, Arc::new(Protocol::none()), Some(forward)).await;
        let said = format!("K1ABC{end}secret{end}[FBB-7.00-FHB$]{end}FF{end}");
        client.write_all(said.as_bytes()).await.unwrap();
        heard_until(&mut client, "FQ\r").await
    }

    const FORWARDED: &str = "Password :\r\n[ubb-0.1.0-FHB$]\r\n>\r\nFQ\r";

    #[tokio::test]
    async fn a_partner_that_ends_its_lines_with_cr_logs_in_and_forwards() {
        assert_eq!(forwarding_with("\r").await, FORWARDED);
    }

    #[tokio::test]
    async fn a_partner_that_ends_its_lines_with_lf_logs_in_and_forwards() {
        assert_eq!(forwarding_with("\n").await, FORWARDED);
    }

    #[tokio::test]
    async fn a_partner_that_ends_its_lines_with_cr_lf_logs_in_and_forwards() {
        assert_eq!(forwarding_with("\r\n").await, FORWARDED);
    }

    #[tokio::test]
    async fn the_lf_of_a_pair_that_arrives_after_its_cr_is_neither_a_line_nor_data() {
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let packet = Arc::new(urf::packetd::testing::Double::answering(calls_tx).protocol());
        let (mut client, _serving) = connected(users().await, packet, None).await;
        client.write_all(b"K1ABC\r").await.unwrap();
        assert_eq!(heard_until(&mut client, "\r\n").await, "Password :\r\n");
        client.write_all(b"\nsecret$7$W1AW\r").await.unwrap();
        assert_eq!(heard_until(&mut client, "\r\n").await, "Connected to W1AW\r\n");
        let (_endpoint, mut far) = calls.recv().await.expect("the call is placed");
        client.write_all(b"\n\nhello\r\n").await.unwrap();
        assert_eq!(far.recv().await, Received::Data(bytes::Bytes::from_static(b"\nhello\r\n")));
    }

    #[tokio::test]
    async fn a_login_line_longer_than_512_octets_ends_the_connection() {
        let (mut client, serving) =
            connected(users().await, Arc::new(Protocol::none()), None).await;
        client.write_all(&[b'A'; 513]).await.unwrap();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), serving).await;
        ended.expect("the relay hangs up").unwrap().unwrap();
        let mut heard = Vec::new();
        client.read_to_end(&mut heard).await.unwrap();
        assert_eq!(heard, b"");
    }

    #[tokio::test]
    async fn a_caller_that_gives_a_callsign_is_asked_for_a_password() {
        let (mut client, _serving) =
            connected(users().await, Arc::new(Protocol::none()), None).await;
        client.write_all(b"N7LEM\r\n").await.unwrap();
        let mut buf = [0u8; 64];
        let n = client.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"Password :\r\n");
    }

    #[tokio::test]
    async fn a_caller_whose_address_does_not_parse_is_refused_before_the_password() {
        let (mut client, serving) =
            connected(users().await, Arc::new(Protocol::none()), None).await;
        client.write_all(b"N7LEM-16\r\n").await.unwrap();
        assert_eq!(
            serving.await.unwrap().unwrap_err().to_string(),
            "invalid address: SSID out of range (0-15): 16"
        );
        let mut heard = Vec::new();
        client.read_to_end(&mut heard).await.unwrap();
        assert_eq!(heard, b"");
    }

    #[tokio::test]
    async fn a_gateway_login_whose_address_does_not_parse_is_told_which_text_is_not_an_address() {
        let (mut client, serving) =
            connected(users().await, Arc::new(Protocol::none()), None).await;
        client.write_all(b"N7LEM\r\nhunter2$2$W1AW-16\r\n").await.unwrap();
        serving.await.unwrap().unwrap();
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        assert_eq!(heard, "Password :\r\nW1AW-16 is not an address\r\n");
    }

    async fn heard_by_gateway_caller(password: &str) -> String {
        let packet = Arc::new(urf::packetd::testing::Double::offering().protocol());
        let (mut client, serving) = connected(users().await, packet, None).await;
        client.write_all(format!("N7LEM\r\n{password}\r\n").as_bytes()).await.unwrap();
        serving.await.unwrap().unwrap();
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        heard
    }

    #[tokio::test]
    async fn a_gateway_login_whose_port_is_not_a_number_is_told_so() {
        let heard = heard_by_gateway_caller("hunter2$vhf0$W1AW").await;
        assert_eq!(heard, "Password :\r\nvhf0 is not a port number\r\n");
    }

    #[tokio::test]
    async fn a_gateway_login_that_names_a_port_packetd_does_not_offer_is_told_so() {
        let heard = heard_by_gateway_caller("hunter2$9$W1AW").await;
        assert_eq!(heard, "Password :\r\nConnect failed: no port 9\r\n");
    }

    #[tokio::test]
    async fn a_caller_whose_account_is_disabled_is_told_so() {
        let auth = userd::test_util::served().client.auth;
        auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        auth.set_flags(&who("K1ABC"), userd_client::auth::Flags::DISABLED).await.unwrap();
        let (mut client, serving) = connected(auth, Arc::new(Protocol::none()), None).await;
        client.write_all(b"K1ABC\r\nhunter2\r\n").await.unwrap();
        serving.await.unwrap().unwrap();
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        assert_eq!(heard, "Password :\r\nAccount disabled\r\n");
    }

    #[tokio::test]
    async fn a_wrong_password_is_refused_and_the_right_one_admitted() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let auth = userd::test_util::served().client.auth;
        auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let answer = async |password: &str| {
            let (mut client, _serving) =
                connected(auth.clone(), Arc::new(Protocol::none()), None).await;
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
    }

    #[tokio::test]
    async fn a_gateway_login_with_a_callsign_the_station_does_not_know_places_no_call() {
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let packet = Arc::new(urf::packetd::testing::Double::answering(calls_tx).protocol());
        let (mut client, serving) = connected(users().await, packet, None).await;
        client.write_all(b"VK2DOT\r\nsecret$7$W1AW\r\n").await.unwrap();
        serving.await.unwrap().unwrap();
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        assert_eq!(heard, "Password :\r\nInvalid password\r\n");
        assert!(calls.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_login_that_userd_does_not_answer_within_five_seconds_is_not_a_wrong_password() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let (users, mut logins) = userd::test_util::client_withholding(&["LogIn"]);
        let (mut client, serving) = connected(users.auth, Arc::new(Protocol::none()), None).await;
        let start = tokio::time::Instant::now();
        client.write_all(b"G4KLX\r\nhunter2\r\n").await.unwrap();
        assert_eq!(logins.recv().await.as_deref(), Some("LogIn"));
        tokio::time::pause();
        serving.await.unwrap().unwrap();
        assert_eq!(start.elapsed().as_secs(), 5);
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        assert_eq!(heard, "Password :\r\nService not available\r\n");
        assert_eq!(
            warnings_about("G4KLX"),
            ["G4KLX cannot be checked: userd did not answer within 5s"]
        );
    }

    #[tokio::test]
    async fn a_login_while_userd_does_not_answer_is_not_called_a_wrong_password() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let auth = userd_client::Client::at(&nowhere).auth;
        let (mut client, _serving) = connected(auth, Arc::new(Protocol::none()), None).await;
        client.write_all(b"K1ABC\r\nhunter2\r\n").await.unwrap();
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        assert_eq!(heard, "Password :\r\nService not available\r\n");
    }

    #[tokio::test]
    async fn a_pat_gateway_login_places_the_call_and_joins_the_caller_to_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use urf::circuit::Received;
        use urf::transport::{Called, Endpoint};
        let id = |s: &str| s.parse::<station::Id>().unwrap();
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let packet = Arc::new(urf::packetd::testing::Double::answering(calls_tx).protocol());

        let (mut client, _serving) = connected(users().await, packet.clone(), None).await;
        client.write_all(b"K1ABC\r\nsecret$7$W1AW\r\n").await.unwrap();
        let (endpoint, mut far) =
            tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
                .await
                .expect("the call is placed")
                .expect("the packet");
        assert_eq!(
            endpoint,
            Endpoint {
                called: Called::Ax25 {
                    port: Some("hf0".parse::<urf::port::Name>().unwrap()),
                    dst: id("W1AW"),
                    via: Vec::new(),
                },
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
        assert_eq!(far.recv().await, Received::Data(bytes::Bytes::from_static(b"; PQ: 1234\r")));
        far.disconnect();
        let mut rest = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), client.read_to_end(&mut rest))
            .await
            .expect("the relay hangs up when the call ends")
            .unwrap();
        assert_eq!(rest, b"");

        let (mut client, _serving) = connected(users().await, packet, None).await;
        client.write_all(b"K1ABC\r\nsecret$0$DOTNOD\r\n").await.unwrap();
        let (endpoint, _far) =
            tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
                .await
                .expect("the call is placed")
                .expect("the packet");
        assert_eq!(
            endpoint,
            Endpoint { called: Called::Netrom { dst: id("DOTNOD") }, src: id("K1ABC") }
        );
    }

    type Serving = tokio::task::JoinHandle<io::Result<()>>;

    async fn joined(room: usize) -> (tokio::io::DuplexStream, circuit::Circuit, Serving) {
        let (near, client) = tokio::io::duplex(room);
        joined_over(near, pending(), client).await
    }

    async fn joined_over<C: AsyncRead + AsyncWrite + Unpin>(
        near: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        hung_up: impl Future<Output = ()> + Send + 'static,
        mut client: C,
    ) -> (C, circuit::Circuit, Serving) {
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let packet = urf::packetd::testing::Double::answering(calls_tx).protocol();
        let addr: SocketAddr = "127.0.0.1:6300".parse().unwrap();
        let auth = users().await;
        let serving =
            tokio::spawn(async move { serve(near, hung_up, addr, &auth, &packet, None).await });
        client.write_all(b"K1ABC\r\nsecret$7$W1AW\r\n").await.unwrap();
        let mut greeting = [0; 31];
        client.read_exact(&mut greeting).await.unwrap();
        assert_eq!(&greeting, b"Password :\r\nConnected to W1AW\r\n");
        let (_endpoint, far) = calls.recv().await.expect("the call is placed");
        (client, far, serving)
    }

    #[tokio::test(start_paused = true)]
    async fn the_called_station_is_heard_while_its_circuit_has_no_room_for_what_the_caller_types() {
        let (client, mut far, _serving) = joined(16).await;
        let (mut hears, mut types) = tokio::io::split(client);
        let typing = tokio::spawn(async move { types.write_all(&[b'x'; 1024]).await });
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        far.send(bytes::Bytes::from_static(b"FF\r")).await.unwrap();
        let mut heard = [0; 3];
        let hearing =
            tokio::time::timeout(std::time::Duration::from_secs(60), hears.read_exact(&mut heard));
        hearing.await.expect("the called station is heard").unwrap();
        assert_eq!(&heard, b"FF\r");
        let mut typed = 0;
        while typed < 1024 {
            let Received::Data(data) = far.recv().await else { panic!("after {typed}") };
            typed += data.len();
        }
        assert_eq!(typed, 1024);
        typing.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_called_station_said_before_it_hung_up_reaches_a_caller_who_goes_on_typing() {
        let (mut client, far, serving) = joined(32).await;
        for _ in 0..16 {
            far.send(bytes::Bytes::from_static(b"FC EM 1_W1AW 73 73 0\r")).await.unwrap();
        }
        drop(far);
        client.write_all(b"FF\r").await.unwrap();
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        assert_eq!(heard, "FC EM 1_W1AW 73 73 0\r".repeat(16));
        serving.await.unwrap().unwrap();
    }

    const TYPED: usize = 20;
    const HELD: usize = 16;

    async fn typed_ahead_of_a_station_that_takes_nothing() -> (TcpStream, Circuit, Serving) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        let watch = Watch::of(&near).unwrap();
        let hung_up = async move { watch.hung_up().await };
        let (mut client, far, serving) = joined_over(near, hung_up, client).await;
        client.set_nodelay(true).unwrap();
        for _ in 0..TYPED {
            client.write_all(b"x").await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        assert!(!serving.is_finished());
        (client, far, serving)
    }

    async fn hears(far: &mut Circuit, packets: usize) {
        for _ in 0..packets {
            assert_eq!(far.recv().await, Received::Data(bytes::Bytes::from_static(b"x")));
        }
        assert_eq!(far.recv().await, Received::Closed(Close::normal()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_ends_a_minute_after_its_caller_hung_up_behind_typing_that_is_not_taken() {
        let (client, mut far, serving) = typed_ahead_of_a_station_that_takes_nothing().await;
        drop(client);
        tokio::time::sleep(std::time::Duration::from_secs(59)).await;
        assert_eq!(far.send(bytes::Bytes::from_static(b"FF\r")).await, Ok(()));
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let late = far.send(bytes::Bytes::from_static(b"FF\r")).await;
        assert_eq!(late, Err(circuit::Error::Disconnected));

        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        assert!(!serving.is_finished());
        hears(&mut far, HELD).await;
        drop(far);
        serving.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn typing_before_a_hangup_reaches_a_station_that_takes_it_within_the_minute() {
        let (client, mut far, serving) = typed_ahead_of_a_station_that_takes_nothing().await;
        drop(client);
        tokio::time::sleep(std::time::Duration::from_secs(50)).await;
        for _ in 0..=HELD {
            assert_eq!(far.recv().await, Received::Data(bytes::Bytes::from_static(b"x")));
        }
        let mut rest = Vec::new();
        while let Received::Data(data) = far.recv().await {
            rest.extend_from_slice(&data);
        }
        assert_eq!(rest, vec![b'x'; TYPED - HELD - 1]);
        drop(far);
        serving.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_station_that_never_takes_what_its_call_holds_is_left_fifteen_minutes_after_that() {
        let (client, _far, serving) = typed_ahead_of_a_station_that_takes_nothing().await;
        let hung_up = tokio::time::Instant::now();
        drop(client);
        let served = tokio::time::timeout(std::time::Duration::from_secs(3600), serving).await;
        served.expect("the relay leaves the call").unwrap().unwrap();
        assert_eq!(hung_up.elapsed().as_secs(), 60 + 900);
    }

    #[tokio::test]
    async fn a_b1_partners_compressed_body_is_stored_as_it_was_written() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use urf_forward::fbb::lzhuf;
        let k1abc = ForwardRemoteConfig {
            forwarding: Forwarding::Fbb { allow_b1: true, allow_b2: false, allow_didadit: true },
            ..ForwardRemoteConfig::new("K1ABC".parse::<station::Id>().unwrap())
        };
        let messagesd = messagesd_forwarding_to(k1abc);
        let forward = messagesd.forward();
        let (mut client, serving) =
            connected(users().await, Arc::new(Protocol::none()), Some(forward)).await;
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
        client
            .write_all(&transfer::encode(&"Fifth try".into(), &compressed, 0).unwrap())
            .await
            .unwrap();
        client.write_all(b"FQ\r").await.unwrap();
        let mut rest = Vec::new();
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(5), client.read_to_end(&mut rest))
                .await;
        drop(client);

        serving.await.unwrap().unwrap();
        assert_eq!(messagesd.messages.message_count().await.unwrap(), 1);
        let stored = messagesd.messages.read_body(message::Id(1), Requester::Station).await;
        assert_eq!(stored.unwrap(), "body");
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_does_not_answer_the_relays_sid_is_let_go_when_the_offer_closes() {
        let (near, far) = tokio::io::duplex(1024);
        let caller = tokio::spawn(async move {
            let mut framed = Framed::new(far, LinesCodec::new());
            while framed.next().await.is_some() {}
        });
        let framed = Framed::new(near, Lines::default());
        let addr: SocketAddr = "127.0.0.1:6300".parse().unwrap();
        let call = "VK2DOT".parse::<station::Id>().unwrap();
        let t0 = tokio::time::Instant::now();

        tokio::time::timeout(
            std::time::Duration::from_secs(600),
            run_incoming_fbb(framed, addr, &call, Some(&forward_with_no_partner())),
        )
        .await
        .expect("the relay lets a silent caller go")
        .unwrap();

        assert_eq!(t0.elapsed(), std::time::Duration::from_secs(120));
        caller.await.unwrap();
    }

    async fn heard_before_falling_silent(said: &str) -> (io::Result<()>, String) {
        let (near, mut client) = tokio::io::duplex(1024);
        client.write_all(said.as_bytes()).await.unwrap();
        let addr: SocketAddr = "127.0.0.1:6300".parse().unwrap();
        let (packet, forward) = (Protocol::none(), forward_with_no_partner());
        let auth = users().await;
        let start = tokio::time::Instant::now();
        let served = serve(near, pending(), addr, &auth, &packet, Some(&forward));
        let served = tokio::time::timeout(std::time::Duration::from_secs(3600), served)
            .await
            .expect("the relay gives the caller up");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(900));
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        (served, heard)
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_does_not_log_in_for_fifteen_minutes_is_let_go() {
        let (served, heard) = heard_before_falling_silent("").await;
        assert_eq!(served.unwrap_err().to_string(), "the client has sent nothing for 15m");
        assert_eq!(heard, "");
        let (served, heard) = heard_before_falling_silent("K1ABC\r\n").await;
        assert_eq!(served.unwrap_err().to_string(), "the client has sent nothing for 15m");
        assert_eq!(heard, "Password :\r\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_falls_silent_for_fifteen_minutes_while_forwarding_is_let_go() {
        let said = "K1ABC\r\nsecret\r\n[FBB-7.00-FHB$]\r\n";
        let (served, heard) = heard_before_falling_silent(said).await;
        served.unwrap();
        assert_eq!(heard, "Password :\r\n[ubb-0.1.0-FHB$]\r\n>\r\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_stops_reading_while_forwarding_is_let_go_after_fifteen_minutes() {
        let (near, mut client) = tokio::io::duplex(2);
        let addr: SocketAddr = "127.0.0.1:6300".parse().unwrap();
        let auth = users().await;
        let serving = tokio::spawn(async move {
            let (packet, forward) = (Protocol::none(), forward_with_no_partner());
            serve(near, pending(), addr, &auth, &packet, Some(&forward)).await
        });
        client.write_all(b"K1ABC\r").await.unwrap();
        let mut asked = [0; 12];
        client.read_exact(&mut asked).await.unwrap();
        assert_eq!(&asked, b"Password :\r\n");
        client.write_all(b"secret\r").await.unwrap();
        let mut greeted = [0; 21];
        client.read_exact(&mut greeted).await.unwrap();
        assert_eq!(&greeted, b"[ubb-0.1.0-FHB$]\r\n>\r\n");
        client.write_all(b"[FBB-7.00-FHB$]\rFF\r").await.unwrap();
        let start = tokio::time::Instant::now();
        let served = tokio::time::timeout(std::time::Duration::from_secs(3600), serving).await;
        served.expect("the relay gives the partner up").unwrap().unwrap();
        assert_eq!(start.elapsed().as_secs(), 900);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_reads_slowly_is_sent_everything() {
        let (near, mut client) = tokio::io::duplex(1);
        let mut wire = Wire::after_login(Framed::new(near, Lines::default()));
        let start = tokio::time::Instant::now();
        let reading = tokio::spawn(async move {
            let mut heard = [0; 3];
            for octet in &mut heard {
                tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                *octet = client.read_u8().await.unwrap();
            }
            heard
        });
        assert_eq!(wire.send(bytes::Bytes::from_static(b"FQ\r")).await, Ok(()));
        assert_eq!(start.elapsed().as_secs(), 1200);
        assert_eq!(&reading.await.unwrap(), b"FQ\r");
    }

    #[tokio::test]
    async fn the_relay_greets_a_partner_with_the_sid_its_block_allows() {
        let vk2dot = ForwardRemoteConfig {
            forwarding: Forwarding::Fbb { allow_b1: false, allow_b2: true, allow_didadit: true },
            ..ForwardRemoteConfig::new("VK2DOT".parse::<station::Id>().unwrap())
        };
        let forward = messagesd_forwarding_to(vk2dot).forward();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = listener.local_addr().unwrap();
        let caller = tokio::spawn(async move {
            let stream = TcpStream::connect(local_addr).await.unwrap();
            let mut framed = Framed::new(stream, LinesCodec::new());
            framed.next().await.unwrap().unwrap()
        });
        let (stream, addr) = listener.accept().await.unwrap();
        let framed = Framed::new(stream, Lines::default());
        let call = "VK2DOT".parse::<station::Id>().unwrap();

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_incoming_fbb(framed, addr, &call, Some(&forward)),
        )
        .await
        .expect("the relay stops when the caller hangs up")
        .unwrap();

        let sid = caller.await.unwrap();
        assert_eq!(sid, format!("[ubb-{}-FHB2D$]", env!("CARGO_PKG_VERSION")));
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
            Ok(Mode::Pat {
                port: port::Num::new(2),
                remote: "W1AW".parse::<station::Id>().unwrap()
            })
        );
        assert_eq!(
            login_mode("CMSTelnet$0$W1AW"),
            Ok(Mode::Pat { port: None, remote: "W1AW".parse::<station::Id>().unwrap() })
        );
        assert_eq!(
            login_mode("pass$3$W1AW$extra"),
            Err(Refusal::NotAnAddress("W1AW$extra".into()))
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
                framed.next().await.unwrap().unwrap(),
                format!("[ubb-{}-FHB$]", env!("CARGO_PKG_VERSION"))
            );
            assert_eq!(framed.next().await.unwrap().unwrap(), ">");
            send_line(framed.get_mut(), "[FBB-7.00-FHB$]").await.unwrap();
            send_line(framed.get_mut(), "FF").await.unwrap();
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
        let framed = Framed::new(stream, Lines::default());
        let call = "VK2DOT".parse::<station::Id>().unwrap();

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_incoming_fbb(framed, addr, &call, Some(&forward_with_no_partner())),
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
        let encoded = transfer::encode(&title.into(), body, 0).unwrap();

        assert_eq!(
            transfer::decode(&encoded).unwrap(),
            (
                transfer::Body { title: title.into(), body: body.to_vec(), restart: 0 },
                encoded.len()
            )
        );
    }
}
