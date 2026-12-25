// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{FutureExt, StreamExt};
use nectar::event::TelnetEvent;
use nectar::subnegotiation::SubnegotiationType;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_util::sync::CancellationToken;

use crate::codec::{self, TelnetStream};
use internet_utils::handler::Given;
use stationd_session::answering::{Answering, Visitor};
use urf::circuit::{Circuit, Close, Reason, Received, Sender, Size, Terminal, pair};
use urf::station;
use urf::transport::Protocol;
use urf_config::listener;
use userd_client::auth::{AuthService, FailedLogins, Refused};
use userd_client::{Unanswered, delay_refusal, unless_answered};

const LOGIN_PROMPT: &[u8] = b"user: ";
const PASSWORD_PROMPT: &[u8] = b"password: ";

const CIRCUIT_QUEUE: usize = 32;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

pub async fn serve<S>(
    stream: S,
    given: &Given,
    settings: &listener::Telnet,
    answering: &Answering,
    stop: &CancellationToken,
) -> Result<(), codec::Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let broke = OnceLock::new();
    let mut telnet = TelnetStream::new(Watched { io: stream, broke: &broke });
    let arriving = arrives(&mut telnet, answering.auth(), settings.srp);
    let Some(arrived) = stop.run_until_cancelled(arriving).await else { return Ok(()) };
    let Some((user, authenticated)) = arrived? else { return Ok(()) };
    log::info!("telnet from {} on {}: logged in as {user}", given.remote, given.local);
    if answering.runs(&settings.destination).has_window() {
        telnet.ask_for_window().await?;
    }
    let visitor = Visitor {
        id: user,
        protocol: Protocol::Telnet,
        authenticated,
        may_transmit: authenticated || settings.unproved_may_transmit,
        local_echo: !telnet.echo,
        size: None,
    };
    let (ours, theirs) = pair(CIRCUIT_QUEUE);
    tokio::join!(
        answering.answer(&settings.destination, visitor, theirs),
        bridge(telnet, ours, &broke)
    );
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum NotLoggedIn {
    #[error(transparent)]
    Unanswered(#[from] Unanswered),
    #[error(transparent)]
    Telnet(#[from] codec::Error),
    #[error("too many failed logins")]
    TooManyFailed,
}

async fn arrives<S>(
    telnet: &mut TelnetStream<S>,
    auth: &AuthService,
    srp: bool,
) -> Result<Option<(station::Id, bool)>, codec::Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    telnet.negotiate().await?;
    telnet.write_raw(LOGIN_PROMPT).await?;
    let Ok(user) = tokio::time::timeout(LOGIN_TIMEOUT, login(telnet, auth, srp)).await else {
        telnet.write_raw(b"\r\nLogin timeout\r\n").await?;
        return Ok(None);
    };
    match user {
        Ok(user) => Ok(Some(user)),
        Err(NotLoggedIn::Unanswered(unanswered)) => {
            telnet.write_raw(format!("{unanswered}\r\n").as_bytes()).await?;
            Ok(None)
        }
        Err(NotLoggedIn::TooManyFailed) => Ok(None),
        Err(NotLoggedIn::Telnet(e)) => Err(e),
    }
}

struct Watched<'a, S> {
    io: S,
    broke: &'a OnceLock<String>,
}

impl<S> Watched<'_, S> {
    fn noted<T>(&self, polled: Poll<std::io::Result<T>>) -> Poll<std::io::Result<T>> {
        if let Poll::Ready(Err(e)) = &polled {
            let _ = self.broke.set(e.to_string());
        }
        polled
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Watched<'_, S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let polled = Pin::new(&mut self.io).poll_read(cx, buf);
        self.noted(polled)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Watched<'_, S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let polled = Pin::new(&mut self.io).poll_write(cx, buf);
        self.noted(polled)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let polled = Pin::new(&mut self.io).poll_flush(cx);
        self.noted(polled)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let polled = Pin::new(&mut self.io).poll_shutdown(cx);
        self.noted(polled)
    }
}

fn hang_up(circuit: &Sender, broke: &OnceLock<String>) {
    match broke.get() {
        Some(why) => circuit.close(Close { reason: Reason::LinkFailure, detail: why.clone() }),
        None => circuit.disconnect(),
    }
}

async fn login<S>(
    telnet: &mut TelnetStream<S>,
    auth: &AuthService,
    srp: bool,
) -> Result<(station::Id, bool), NotLoggedIn>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut failed_logins = FailedLogins::default();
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
        let user = station::Id::from(operator);
        if srp && srp_login(telnet, auth, &operator, &mut failed_logins).await? {
            return Ok((user, true));
        }
        let account = unless_answered(user, auth.describe(&operator)).await?;
        if !account.has_password && !account.is_sysop() {
            return Ok((user, false));
        }
        telnet.write_raw(PASSWORD_PROMPT).await?;
        let password = telnet.read_password().await?;
        let login = auth.log_in("Telnet", &operator, password.trim());
        let refusal = match unless_answered(user, login).await? {
            Ok(_) => return Ok((user, true)),
            Err(Refused::Disabled) => "Account disabled",
            Err(Refused::WrongPassword) => "Invalid password",
        };
        refuse(telnet, &mut failed_logins, refusal).await?;
        telnet.write_raw(LOGIN_PROMPT).await?;
    }
}

async fn refuse<S>(
    telnet: &mut TelnetStream<S>,
    failed_logins: &mut FailedLogins,
    refusal: &str,
) -> Result<(), NotLoggedIn>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let next = delay_refusal(failed_logins).await;
    telnet.write_raw(format!("{refusal}\r\n").as_bytes()).await?;
    if next.is_break() {
        return Err(NotLoggedIn::TooManyFailed);
    }
    Ok(())
}

async fn srp_login<S>(
    telnet: &mut TelnetStream<S>,
    auth: &AuthService,
    operator: &station::Callsign,
    failed_logins: &mut FailedLogins,
) -> Result<bool, NotLoggedIn>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let user = station::Id::from(*operator);
    let Some(challenge) = unless_answered(user, auth.challenge(operator)).await? else {
        return Ok(false);
    };
    let line =
        format!("SRP {} {}\r\n", hex::encode(&challenge.salt), hex::encode(&challenge.b_pub));
    telnet.write_raw(line.as_bytes()).await?;
    let response = telnet.read_password().await?;
    let response = response.trim();
    if response.eq_ignore_ascii_case("PASSWORD") {
        return Ok(false);
    }
    let proof = response
        .split_once(' ')
        .and_then(|(a, m1)| Some((hex::decode(a).ok()?, hex::decode(m1).ok()?)));
    let proven = match proof {
        Some((a_pub, m1)) => {
            let checked = auth.check_proof(challenge.token, &a_pub, &m1);
            unless_answered(user, checked).await?
        }
        None => None,
    };
    if let Some(proven) = proven {
        let ok = format!("SRP OK {}\r\n", hex::encode(&proven.server_proof));
        telnet.write_raw(ok.as_bytes()).await?;
        Ok(true)
    } else {
        refuse(telnet, failed_logins, "SRP FAIL").await?;
        Ok(false)
    }
}

enum Typed {
    Data(Bytes),
    Terminal(Terminal),
}

async fn send_typed(
    circuit: &Sender,
    typed: &mut VecDeque<Typed>,
) -> Result<(), urf::circuit::Error> {
    while let Some(next) = typed.front() {
        match next {
            Typed::Data(data) => circuit.send(data.clone()).await?,
            Typed::Terminal(terminal) => circuit.set_terminal(*terminal).await?,
        }
        typed.pop_front();
    }
    Ok(())
}

async fn bridge<S>(mut telnet: TelnetStream<S>, circuit: Circuit, broke: &OnceLock<String>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    enum Got {
        Received(Result<Received, urf::circuit::Error>),
        Sent(Result<(), urf::circuit::Error>),
        Event(Option<Result<TelnetEvent, nectar::error::TelnetError>>),
    }
    let (sender, mut reader) = circuit.split();
    let mut typed = VecDeque::new();
    loop {
        let all_sent = typed.is_empty();
        let got = tokio::select! {
            received = reader.recv() => Got::Received(received),
            sent = send_typed(&sender, &mut typed), if !all_sent => Got::Sent(sent),
            event = telnet.reader.next(), if all_sent => Got::Event(event),
        };
        let bridged = match got {
            Got::Received(received) => deliver(&mut telnet, received).await,
            Got::Sent(sent) => sent.map_err(|_| Ended::Closed),
            Got::Event(event) => relay(&mut telnet, &mut typed, event).await,
        };
        match bridged {
            Ok(()) => {}
            Err(Ended::Broken) => {
                hang_up(&sender, broke);
                return;
            }
            Err(Ended::Closed) => return,
        }
    }
}

enum Ended {
    Broken,
    Closed,
}

async fn deliver<S>(
    telnet: &mut TelnetStream<S>,
    received: Result<Received, urf::circuit::Error>,
) -> Result<(), Ended>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    match received {
        Ok(Received::Data(data)) => telnet.write_raw(&data).await.map_err(|_| Ended::Broken),
        Ok(Received::Terminal(Terminal::Binary(binary))) => {
            telnet.set_binary(binary).await.map_err(|_| Ended::Broken)
        }
        Ok(
            Received::Reset(_)
            | Received::Lost(_)
            | Received::Terminal(Terminal::LocalEcho(_) | Terminal::Size(_)),
        ) => Ok(()),
        Ok(Received::Closed(_)) | Err(_) => Err(Ended::Closed),
    }
}

async fn relay<S>(
    telnet: &mut TelnetStream<S>,
    typed: &mut VecDeque<Typed>,
    event: Option<Result<TelnetEvent, nectar::error::TelnetError>>,
) -> Result<(), Ended>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(Ok(event)) = event else {
        return Err(Ended::Broken);
    };
    let after = match event {
        TelnetEvent::Character(ch) => {
            let (batch, after) = characters(telnet, ch);
            typed.push_back(Typed::Data(Bytes::from(batch)));
            after
        }
        other => Some(other),
    };
    match after {
        Some(TelnetEvent::Subnegotiate(SubnegotiationType::WindowSize(columns, rows))) => {
            typed.push_back(Typed::Terminal(Terminal::Size(Size { columns, rows })));
            Ok(())
        }
        Some(other) => answer(telnet, typed, &other).await,
        None => Ok(()),
    }
}

fn characters<S>(telnet: &mut TelnetStream<S>, first: u8) -> (Vec<u8>, Option<TelnetEvent>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut batch = vec![first];
    loop {
        match telnet.reader.next().now_or_never() {
            Some(Some(Ok(TelnetEvent::Character(ch)))) => batch.push(ch),
            Some(Some(Ok(other))) => return (batch, Some(other)),
            _ => return (batch, None),
        }
    }
}

async fn answer<S>(
    telnet: &mut TelnetStream<S>,
    typed: &mut VecDeque<Typed>,
    event: &TelnetEvent,
) -> Result<(), Ended>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let echoed = telnet.echo;
    telnet.answer(event).await.map_err(|_| Ended::Broken)?;
    if telnet.echo != echoed {
        typed.push_back(Typed::Terminal(Terminal::LocalEcho(!telnet.echo)));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
