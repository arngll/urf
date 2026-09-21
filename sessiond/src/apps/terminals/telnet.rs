// SPDX-License-Identifier: MIT

//! Design: [session-interface](/docs/design/session-interface.md)

use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{FutureExt, StreamExt};
use nectar::event::TelnetEvent;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{CIRCUIT_QUEUE, Offer};
use crate::apps::auth::AuthService;
use crate::apps::serve;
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
    serve::connections(listener, format!("telnet on {local}"), stop, tls, move |stream, remote| {
        let auth = auth.clone();
        let offers = offers.clone();
        async move { caller(stream, remote, local, srp, &auth, &offers).await }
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

async fn bridge<S>(mut telnet: TelnetStream<S>, circuit: ChannelAdapter)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    enum Got {
        Received(Result<Received, crate::protocol::transport::Error>),
        Event(Option<Result<TelnetEvent, nectar::error::TelnetError>>),
    }
    loop {
        let got = tokio::select! {
            received = circuit.recv() => Got::Received(received),
            event = telnet.reader.next() => Got::Event(event),
        };
        match got {
            Got::Received(Ok(Received::Data(data))) => {
                if telnet.write_raw(&data).await.is_err() {
                    circuit.disconnect();
                    return;
                }
            }
            Got::Received(Ok(Received::Reset(_))) => {}
            Got::Received(Ok(Received::Closed(_)) | Err(_)) => return,
            Got::Event(event) => {
                let Some(Ok(event)) = event else {
                    circuit.disconnect();
                    return;
                };
                let after = match event {
                    TelnetEvent::Character(ch) => {
                        let mut batch = vec![ch];
                        let mut after = None;
                        loop {
                            match telnet.reader.next().now_or_never() {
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
                        after
                    }
                    other => Some(other),
                };
                if let Some(other) = after
                    && telnet.answer(&other).await.is_err()
                {
                    circuit.disconnect();
                    return;
                }
            }
        }
    }
}
