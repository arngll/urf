// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use futures_util::{FutureExt, StreamExt};
use nectar::error::TelnetError;
use nectar::event::TelnetEvent;
use nectar::subnegotiation::SubnegotiationType;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;

use crate::codec::{self, TelnetStream};
use internet_utils::handler::Given;
use stationd_session::answering::{Answering, Visitor};
use urf::circuit::{Circuit, Input, Size, Source, Terminal, carry, pair};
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
    hung_up: impl Future<Output = ()>,
    given: &Given,
    settings: &listener::Telnet,
    answering: &Answering,
    stop: &CancellationToken,
) -> Result<(), codec::Error>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let mut telnet = TelnetStream::new(stream);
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
        bridge(telnet, ours, hung_up)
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

const NOT_A_CALLSIGN: &str = "That is not a callsign. Type the callsign alone, such as W1AW.";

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
        let Ok(operator) = typed.parse::<station::Callsign>() else {
            refuse(telnet, &mut failed_logins, NOT_A_CALLSIGN).await?;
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

async fn bridge<S>(telnet: TelnetStream<S>, circuit: Circuit, hung_up: impl Future<Output = ()>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let screen = telnet.screen.clone();
    let typing = Typing { telnet, ahead: None, unanswered: None };
    carry(circuit, typing, screen, hung_up).await;
}

struct Typing<S: AsyncRead + AsyncWrite + Unpin> {
    telnet: TelnetStream<S>,
    ahead: Option<Result<TelnetEvent, TelnetError>>,
    unanswered: Option<String>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Source for Typing<S> {
    async fn next(&mut self) -> Result<Option<Input>, String> {
        while let Some(event) = self.event().await? {
            if let TelnetEvent::Character(first) = event {
                return Ok(Some(Input::Data(self.characters(first))));
            }
            if let Some(terminal) = self.negotiated(&event).await {
                return Ok(Some(Input::Terminal(terminal)));
            }
        }
        Ok(None)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Typing<S> {
    async fn event(&mut self) -> Result<Option<TelnetEvent>, String> {
        let next = match self.ahead.take() {
            Some(ahead) => Some(ahead),
            None => match &self.unanswered {
                None => self.telnet.reader.next().await,
                Some(why) => {
                    let arrived = self.telnet.reader.next().now_or_never().flatten();
                    Some(arrived.ok_or_else(|| why.clone())?)
                }
            },
        };
        next.transpose().map_err(|e| e.to_string())
    }

    fn characters(&mut self, first: u8) -> Bytes {
        let mut batch = vec![first];
        while let Some(Some(event)) = self.telnet.reader.next().now_or_never() {
            let Ok(TelnetEvent::Character(ch)) = event else {
                self.ahead = Some(event);
                break;
            };
            batch.push(ch);
        }
        batch.into()
    }

    async fn negotiated(&mut self, event: &TelnetEvent) -> Option<Terminal> {
        if let &TelnetEvent::Subnegotiate(SubnegotiationType::WindowSize(columns, rows)) = event {
            return Some(Terminal::Size(Size { columns, rows }));
        }
        let echoed = self.telnet.echo;
        if let Err(e) = self.telnet.answer(event).await {
            self.unanswered.get_or_insert(e.to_string());
        }
        (self.telnet.echo != echoed).then_some(Terminal::LocalEcho(!self.telnet.echo))
    }
}

#[cfg(test)]
mod tests;
