// SPDX-License-Identifier: MIT

//! Design: [session-interface](/docs/design/session-interface.md)

use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{FutureExt, SinkExt, StreamExt};
use nectar::event::TelnetEvent;
use nectar::option::TelnetOption;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{CIRCUIT_QUEUE, Offer};
use crate::apps::auth::AuthService;
use crate::apps::telnet::codec::{self, TelnetStream};
use crate::apps::tls::TlsState;
use crate::core::transport::Protocol;
use crate::identity::Flags;
use crate::protocol::transport::{Adapter, ChannelAdapter, Received, pair};
use crate::types::crypto::srp;
use crate::types::station;

const LOGIN_PROMPT: &[u8] = b"user: ";
const PASSWORD_PROMPT: &[u8] = b"password: ";

const LOGIN_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) fn run(
    listener: TcpListener,
    local: SocketAddr,
    tls: Option<TlsState>,
    srp: bool,
    auth: AuthService,
    offers: mpsc::Sender<Offer>,
    stop: CancellationToken,
) {
    tokio::spawn(async move {
        loop {
            let (stream, remote) = tokio::select! {
                () = stop.cancelled() => break,
                accepted = listener.accept() => match accepted {
                    Ok(accepted) => accepted,
                    Err(e) => {
                        log::warn!("telnet on {local}: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                },
            };
            let auth = auth.clone();
            let offers = offers.clone();
            let tls = tls.clone();
            tokio::spawn(async move {
                let outcome = match tls {
                    Some(tls) => match tls.acceptor().accept(stream).await {
                        Ok(stream) => caller(stream, remote, local, srp, &auth, &offers).await,
                        Err(e) => {
                            log::info!("telnet from {remote} on {local}: TLS handshake: {e}");
                            return;
                        }
                    },
                    None => caller(stream, remote, local, srp, &auth, &offers).await,
                };
                if let Err(e) = outcome {
                    log::info!("telnet from {remote} on {local} ended: {e}");
                }
            });
        }
        log::info!("no longer listening for telnet on {local}");
    });
}

async fn caller<S>(
    stream: S,
    remote: SocketAddr,
    local: SocketAddr,
    srp: bool,
    auth: &AuthService,
    offers: &mpsc::Sender<Offer>,
) -> Result<(), codec::Error>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut telnet = TelnetStream::new(stream);
    telnet.negotiate().await?;
    telnet.write_raw(LOGIN_PROMPT).await?;
    let (user, authenticated) =
        match tokio::time::timeout(LOGIN_TIMEOUT, login(&mut telnet, auth, srp)).await {
            Ok(user) => user?,
            Err(_) => {
                telnet.write_raw(b"\r\nLogin timeout\r\n").await?;
                return Ok(());
            }
        };
    log::info!("telnet from {remote} on {local}: logged in as {user}");
    let (ours, theirs) = pair(CIRCUIT_QUEUE);
    let offer =
        Offer { protocol: Protocol::Telnet, remote, local, user, authenticated, circuit: theirs };
    match offers.try_send(offer) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(_)) => {
            telnet.write_raw(b"The station is busy; try again later.\r\n").await?;
            return Ok(());
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {
            telnet.write_raw(b"Nothing answers here now.\r\n").await?;
            return Ok(());
        }
    }
    bridge(telnet, ours).await;
    Ok(())
}

async fn login<S>(
    telnet: &mut TelnetStream<S>,
    auth: &AuthService,
    srp: bool,
) -> Result<(station::Id, bool), codec::Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let typed = telnet.read_line().await?;
        let typed = typed.trim();
        if typed.is_empty() {
            continue;
        }
        let Ok(operator) = station::Callsign::new(typed) else {
            telnet.write_raw(b"That is not a callsign.\r\n").await?;
            telnet.write_raw(LOGIN_PROMPT).await?;
            continue;
        };
        let user = station::Id::from(operator.clone());
        if srp && srp_login(telnet, auth, &operator).await? {
            return Ok((user, true));
        }
        let known = auth.is_sysop(&operator).await
            || auth.flags(&operator).await.intersects(Flags::HAS_PASSWORD | Flags::HAS_SRP);
        if !known {
            return Ok((user, false));
        }
        telnet.write_raw(PASSWORD_PROMPT).await?;
        let password = telnet.read_password().await?;
        match auth.verify_password(&operator, password.trim()).await {
            crate::identity::Verified::Authenticated { .. } => return Ok((user, true)),
            crate::identity::Verified::Disabled => {
                telnet.write_raw(b"Account disabled\r\n").await?;
            }
            crate::identity::Verified::Failed => {
                telnet.write_raw(b"Invalid password\r\n").await?;
            }
        }
        telnet.write_raw(LOGIN_PROMPT).await?;
    }
}

async fn srp_login<S>(
    telnet: &mut TelnetStream<S>,
    auth: &AuthService,
    operator: &crate::types::station::Callsign,
) -> Result<bool, codec::Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(challenge) = auth.srp_challenge(operator).await else {
        return Ok(false);
    };
    let line =
        format!("SRP {} {}\r\n", srp::to_hex(&challenge.salt), srp::to_hex(&challenge.b_pub));
    telnet.write_raw(line.as_bytes()).await?;
    let response = telnet.read_password().await?;
    let response = response.trim();
    if response.eq_ignore_ascii_case("PASSWORD") {
        return Ok(false);
    }
    let proof = response
        .split_once(' ')
        .and_then(|(a, m1)| Some((srp::from_hex(a).ok()?, srp::from_hex(m1).ok()?)));
    let proven = match proof {
        Some((a_pub, m1)) => auth.finish_srp(challenge.token, &a_pub, &m1).await,
        None => None,
    };
    match proven {
        Some(proven) => {
            let ok = format!("SRP OK {}\r\n", srp::to_hex(&proven.server_proof));
            telnet.write_raw(ok.as_bytes()).await?;
            Ok(true)
        }
        None => {
            telnet.write_raw(b"SRP FAIL\r\n").await?;
            Ok(false)
        }
    }
}

async fn bridge<S>(telnet: TelnetStream<S>, circuit: ChannelAdapter)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let TelnetStream { mut reader, mut writer, .. } = telnet;
    loop {
        tokio::select! {
            received = circuit.recv() => match received {
                Ok(Received::Data(data)) => {
                    let text = String::from_utf8_lossy(&data).into_owned();
                    if writer.send(TelnetEvent::RawMessage(text)).await.is_err() {
                        circuit.disconnect();
                        return;
                    }
                }
                Ok(Received::Reset(_)) => {}
                Ok(Received::Closed(_)) | Err(_) => return,
            },
            event = reader.next() => {
                let Some(Ok(event)) = event else {
                    circuit.disconnect();
                    return;
                };
                match event {
                    TelnetEvent::Character(ch) => {
                        let mut batch = vec![ch];
                        let mut after = None;
                        loop {
                            match reader.next().now_or_never() {
                                Some(Some(Ok(TelnetEvent::Character(ch)))) => batch.push(ch),
                                Some(Some(Ok(other))) => {
                                    after = Some(other);
                                    break;
                                }
                                _ => break,
                            }
                        }
                        if circuit.send(Bytes::from(batch)).await.is_err() {
                            return;
                        }
                        if let Some(other) = after {
                            negotiate(&mut writer, other).await;
                        }
                    }
                    other => negotiate(&mut writer, other).await,
                }
            }
        }
    }
}

async fn negotiate<W>(writer: &mut W, event: TelnetEvent)
where
    W: futures_util::Sink<TelnetEvent, Error = nectar::error::TelnetError> + Unpin,
{
    match event {
        TelnetEvent::Do(TelnetOption::Echo | TelnetOption::SuppressGoAhead) => {}
        TelnetEvent::Do(option) => {
            let _ = writer.send(TelnetEvent::Wont(option)).await;
        }
        TelnetEvent::Will(option) => {
            let _ = writer.send(TelnetEvent::Dont(option)).await;
        }
        _ => {}
    }
}
