// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, Disconnect, Pty};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use internet_utils::answering::{Answering, Visitor};
use internet_utils::handler::Given;
use urf::circuit::{Circuit, Sender, pair, pump};
use urf::config::listener::Serves;
use urf::transport::Protocol;
use urf::types::circuit::{Size, Terminal};
use urf::types::station;
use userd_client::auth::{Flags, Refused};

const CIRCUIT_QUEUE: usize = 32;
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
    let config = Arc::new(russh::server::Config {
        auth_rejection_time: Duration::from_secs(1),
        auth_rejection_time_initial: Some(Duration::from_secs(0)),
        keys: vec![key],
        ..Default::default()
    });
    let running = TaskTracker::new();
    let caller = Caller {
        given,
        serves,
        answering,
        running: running.clone(),
        user: None,
        channels: HashMap::new(),
    };
    let starting = russh::server::start_stream(config, stream, caller);
    let Some(started) = stop.run_until_cancelled(starting).await else { return Ok(()) };
    let (handle, session) = started?;
    tokio::pin!(session);
    let finished = async {
        stop.cancelled().await;
        running.close();
        running.wait().await;
        let why = "The station is shutting down.".to_owned();
        let _ = handle.disconnect(Disconnect::ByApplication, why, String::new()).await;
    };
    let ended = tokio::select! {
        ended = &mut session => ended,
        () = finished => {
            tokio::time::timeout(CLOSES_WITHIN, &mut session).await.unwrap_or(Ok(()))
        }
    };
    running.close();
    running.wait().await;
    ended
}

struct Opened {
    channel: Option<Channel<Msg>>,
    size: watch::Sender<Option<Size>>,
}

struct Caller {
    given: Given,
    serves: Serves,
    answering: Answering,
    running: TaskTracker,
    user: Option<station::Id>,
    channels: HashMap<ChannelId, Opened>,
}

fn rejected() -> Auth {
    Auth::Reject { partial_success: false, proceed_with_methods: None }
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

impl Caller {
    fn admits(&self, user: &str) -> Option<station::Callsign> {
        let callsign = station::Callsign::new(user).ok()?;
        match &self.serves {
            Serves::Operator(operator) if *operator != callsign => {
                log::info!("SSH from {}: {callsign} is not the operator", self.given.remote);
                None
            }
            Serves::Operator(_) | Serves::Destination(_) => Some(callsign),
        }
    }

    fn accepted(&mut self, operator: station::Callsign) -> Auth {
        let id = station::Id::from(operator);
        log::info!("SSH from {} on {}: logged in as {id}", self.given.remote, self.given.local);
        self.user = Some(id);
        Auth::Accept
    }

    fn taken(&mut self, id: ChannelId) -> Option<(station::Id, Channel<Msg>)> {
        let user = self.user?;
        let channel = self.channels.get_mut(&id)?.channel.take()?;
        Some((user, channel))
    }

    fn resized(&self, id: ChannelId, size: Size) {
        if let Some(opened) = self.channels.get(&id) {
            opened.size.send_replace(Some(size));
        }
    }

    fn carry(&self, circuit: Circuit, channel: Channel<Msg>) {
        let pumped = pump(circuit, channel.into_stream());
        self.running.spawn(async move {
            pumped.hung_up.cancelled().await;
            let _ = pumped.done.await;
        });
    }
}

impl russh::server::Handler for Caller {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let Some(operator) = self.admits(user) else { return Ok(rejected()) };
        let remote = self.given.remote;
        match self.answering.auth().flags(&operator).await {
            Ok(flags) if flags.contains(Flags::KEY_ONLY) => {
                log::info!("SSH from {remote}: {user} is key only");
                return Ok(rejected());
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("SSH from {remote}: asking whether {user} is key only: {e}");
                return Ok(rejected());
            }
        }
        match self.answering.auth().log_in("SSH", &operator, password).await {
            Ok(_) => Ok(self.accepted(operator)),
            Err(Refused::WrongPassword | Refused::Disabled | Refused::Unavailable) => {
                Ok(rejected())
            }
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        presented: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let Some(operator) = self.admits(user) else { return Ok(rejected()) };
        let registered = self.answering.auth().ssh_keys(&operator).await.unwrap_or_else(|e| {
            log::warn!("SSH from {}: asking for the keys of {user}: {e}", self.given.remote);
            String::new()
        });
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
        self.channels.insert(channel.id(), Opened { channel: Some(channel), size });
        reply.accept().await;
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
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
        let Some((user, channel)) = self.taken(channel_id) else {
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
        self.carry(ours, channel);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let sftp = name == "sftp" && matches!(self.serves, Serves::Destination(_));
        let Some((user, channel)) = self.taken(channel_id).filter(|_| sftp) else {
            return session.channel_failure(channel_id);
        };
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        let answering = self.answering.clone();
        let visitor = visitor(user, Protocol::Sftp, None);
        self.running.spawn(async move { answering.sftp(visitor, theirs).await });
        session.channel_success(channel_id)?;
        self.carry(ours, channel);
        Ok(())
    }
}
