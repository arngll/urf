// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, Disconnect, MethodKind, MethodSet, Pty};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use internet_utils::handler::Given;
use stationd_session::answering::{Answering, Visitor};
use urf::circuit::{Circuit, Sender, Size, Terminal, pair, relay, unless_long_gone};
use urf::station;
use urf::transport::Protocol;
use urf_config::listener::Serves;
use userd_client::auth::{FailedLogins, Flags};
use userd_client::{delay_refusal, unless_answered};

const CIRCUIT_QUEUE: usize = 32;
const MOST_ATTEMPTS: usize = 20;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const CLOSES_WITHIN: Duration = Duration::from_secs(1);

pub async fn serve<S>(
    stream: S,
    key: russh::keys::PrivateKey,
    given: Given,
    serves: Serves,
    answering: Answering,
    stop: CancellationToken,
) -> Result<(), russh::Error>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let login_ends = Instant::now() + LOGIN_TIMEOUT;
    let mut config = russh::server::Config::default();
    config.inactivity_timeout = None;
    config.methods = offered();
    config.auth_rejection_time = Duration::from_secs(1);
    config.auth_rejection_time_initial = Some(Duration::from_secs(0));
    config.max_auth_attempts = MOST_ATTEMPTS;
    config.keys = vec![key];
    let config = Arc::new(config);
    let running = TaskTracker::new();
    let too_many_failed = CancellationToken::new();
    let logged_in = CancellationToken::new();
    let over = CancellationToken::new();
    let caller = Caller {
        given,
        serves,
        answering,
        running: running.clone(),
        over: over.clone(),
        failed_logins: FailedLogins::default(),
        too_many_failed: too_many_failed.clone(),
        logged_in: logged_in.clone(),
        user: None,
        channels: HashMap::new(),
    };
    let starting = timeout_at(login_ends, russh::server::start_stream(config, stream, caller));
    let Some(Ok(started)) = stop.run_until_cancelled(starting).await else { return Ok(()) };
    let (handle, session) = started?;
    tokio::pin!(session);
    let finished = async {
        let (reason, why) = tokio::select! {
            () = stop.cancelled() => {
                (Disconnect::ByApplication, "The station is shutting down.")
            }
            () = too_many_failed.cancelled() => {
                (Disconnect::NoMoreAuthMethodsAvailable, "Too many failed logins.")
            }
            Err(_) = timeout_at(login_ends, logged_in.cancelled()) => {
                (Disconnect::ByApplication, "Login timeout.")
            }
        };
        running.close();
        running.wait().await;
        let _ = handle.disconnect(reason, why.to_owned(), String::new()).await;
    };
    let ended = tokio::select! {
        ended = &mut session => ended,
        () = finished => {
            tokio::time::timeout(CLOSES_WITHIN, &mut session).await.unwrap_or(Ok(()))
        }
    };
    over.cancel();
    running.close();
    running.wait().await;
    ended
}

struct Opened {
    channel: Option<Channel<Msg>>,
    size: watch::Sender<Option<Size>>,
    closed: CancellationToken,
}

struct Taken {
    user: station::Id,
    channel: Channel<Msg>,
    closed: CancellationToken,
}

struct Caller {
    given: Given,
    serves: Serves,
    answering: Answering,
    running: TaskTracker,
    over: CancellationToken,
    failed_logins: FailedLogins,
    too_many_failed: CancellationToken,
    logged_in: CancellationToken,
    user: Option<station::Id>,
    channels: HashMap<ChannelId, Opened>,
}

fn offered() -> MethodSet {
    [MethodKind::PublicKey, MethodKind::Password].as_slice().into()
}

fn rejected() -> Auth {
    Auth::Reject { partial_success: false, proceed_with_methods: Some(offered()) }
}

fn size(columns: u32, rows: u32) -> Size {
    let within = |length| u16::try_from(length).unwrap_or(u16::MAX);
    Size { columns: within(columns), rows: within(rows) }
}

fn visitor(id: station::Id, protocol: Protocol, size: Option<Size>) -> Visitor {
    Visitor { id, protocol, authenticated: true, may_transmit: true, local_echo: false, size }
}

async fn resize(mut size: watch::Receiver<Option<Size>>, circuit: Sender) {
    while size.changed().await.is_ok() {
        let changed = *size.borrow_and_update();
        if let Some(size) = changed
            && circuit.set_terminal(Terminal::Size(size)).await.is_err()
        {
            return;
        }
    }
}

async fn carry(circuit: Circuit, channel: Channel<Msg>, closed: CancellationToken) {
    unless_long_gone(closed.cancelled(), relay(circuit, channel.into_stream())).await;
}

impl Caller {
    fn admits(&self, user: &str) -> Option<station::Callsign> {
        let callsign = user.parse::<station::Callsign>().ok()?;
        match &self.serves {
            Serves::Operator(operator) if *operator != callsign => {
                log::info!("SSH from {}: {callsign} is not the operator", self.given.remote);
                None
            }
            Serves::Operator(_) | Serves::Destination(_) => Some(callsign),
        }
    }

    async fn proves(
        &self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<bool, userd_client::Error> {
        let auth = self.answering.auth();
        if auth.flags(operator).await?.contains(Flags::KEY_ONLY) {
            log::info!("SSH from {}: {operator} is key only", self.given.remote);
            return Ok(false);
        }
        Ok(auth.log_in("SSH", operator, password).await?.is_ok())
    }

    async fn refuse_password(&mut self) -> Auth {
        if delay_refusal(&mut self.failed_logins).await.is_break() {
            self.too_many_failed.cancel();
        }
        rejected()
    }

    fn accepted(&mut self, operator: station::Callsign) -> Auth {
        let id = station::Id::from(operator);
        log::info!("SSH from {} on {}: logged in as {id}", self.given.remote, self.given.local);
        self.user = Some(id);
        self.logged_in.cancel();
        Auth::Accept
    }

    fn taken(&mut self, id: ChannelId) -> Option<Taken> {
        let user = self.user?;
        let opened = self.channels.get_mut(&id)?;
        let channel = opened.channel.take()?;
        Some(Taken { user, channel, closed: opened.closed.clone() })
    }

    fn resized(&self, id: ChannelId, size: Size) {
        if let Some(opened) = self.channels.get(&id) {
            opened.size.send_replace(Some(size));
        }
    }
}

impl russh::server::Handler for Caller {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let Some(operator) = self.admits(user) else { return Ok(self.refuse_password().await) };
        let proves = self.proves(&operator, password);
        match unless_answered(operator, proves).await {
            Ok(true) => Ok(self.accepted(operator)),
            Ok(false) => Ok(self.refuse_password().await),
            Err(_) => Ok(rejected()),
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        presented: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let Some(operator) = self.admits(user) else { return Ok(rejected()) };
        let registered = self.answering.auth().ssh_keys(&operator);
        let Ok(registered) = unless_answered(operator, registered).await else {
            return Ok(rejected());
        };
        let known = registered
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| russh::keys::PublicKey::from_openssh(line).ok())
            .any(|key| key.key_data() == presented.public_key.key_data());
        if known {
            Ok(self.accepted(operator))
        } else {
            log::info!("SSH from {}: key refused for {user}", self.given.remote);
            Ok(rejected())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Dropping the reply unanswered refuses the channel.
        if self.user.is_none() {
            return Ok(());
        }
        let size = watch::Sender::new(None);
        let closed = self.over.child_token();
        self.channels.insert(channel.id(), Opened { channel: Some(channel), size, closed });
        reply.accept().await;
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(opened) = self.channels.remove(&channel) {
            opened.closed.cancel();
        }
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        columns: u32,
        rows: u32,
        _width: u32,
        _height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.resized(channel, size(columns, rows));
        session.channel_success(channel)
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        columns: u32,
        rows: u32,
        _width: u32,
        _height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.resized(channel, size(columns, rows));
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel_id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(Taken { user, channel, closed }) = self.taken(channel_id) else {
            return session.channel_failure(channel_id);
        };
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        let answering = self.answering.clone();
        match &self.serves {
            Serves::Operator(operator) => {
                if let Some(attached) = answering.operate(*operator, theirs).await {
                    self.running.spawn(async move { answering.carry(attached).await });
                }
            }
            Serves::Destination(destination) => {
                let sizes = self.channels[&channel_id].size.subscribe();
                let visitor = visitor(user, Protocol::Ssh, *sizes.borrow());
                tokio::spawn(resize(sizes, ours.sender()));
                let destination = destination.clone();
                self.running
                    .spawn(async move { answering.answer(&destination, visitor, theirs).await });
            }
        }
        session.channel_success(channel_id)?;
        self.running.spawn(carry(ours, channel, closed));
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let sftp = name == "sftp" && matches!(self.serves, Serves::Destination(_));
        let Some(Taken { user, channel, closed }) = self.taken(channel_id).filter(|_| sftp) else {
            return session.channel_failure(channel_id);
        };
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        let answering = self.answering.clone();
        let visitor = visitor(user, Protocol::Sftp, None);
        self.running.spawn(async move { answering.sftp(visitor, theirs).await });
        session.channel_success(channel_id)?;
        self.running.spawn(carry(ours, channel, closed));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
