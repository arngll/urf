// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};

use super::{CIRCUIT_QUEUE, Channel as Opened, Login, Offer};
use internet_utils::serve;
use urf::circuit::{Circuit, pair, pump};
use urf::types::station;
use userd_client::auth::{AuthService, Flags, Refused};

#[derive(Debug, thiserror::Error)]
pub(crate) enum HostKeyError {
    #[error(transparent)]
    Key(#[from] russh::keys::Error),
    #[error(transparent)]
    SshKey(#[from] russh::keys::ssh_key::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A fresh Ed25519 key.
pub(super) fn random_ed25519() -> russh::keys::PrivateKey {
    russh::keys::ssh_key::private::Ed25519Keypair::random(&mut rand::rng()).into()
}

pub(super) fn host_key(
    path: Option<&std::path::Path>,
) -> Result<russh::keys::PrivateKey, HostKeyError> {
    match path {
        Some(path) if path.exists() => Ok(russh::keys::load_secret_key(path, None)?),
        Some(path) => generated_at(path),
        None => Ok(random_ed25519()),
    }
}

fn generated_at(path: &std::path::Path) -> Result<russh::keys::PrivateKey, HostKeyError> {
    let key = random_ed25519();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, key.to_openssh(russh::keys::ssh_key::LineEnding::LF)?)?;
    log::info!("SSH: generated a host key at {}", path.display());
    Ok(key)
}

#[derive(Clone)]
pub(super) struct Listener {
    pub(super) service: urf::config::services::Name,
    pub(super) local: SocketAddr,
    pub(super) operator: Option<crate::ttylink::Port>,
    pub(super) auth: AuthService,
    pub(super) offers: async_channel::Sender<Offer>,
}

pub(super) fn run(bound: serve::Bound, listener: Listener, key: russh::keys::PrivateKey) {
    let config = Arc::new(russh::server::Config {
        auth_rejection_time: Duration::from_secs(1),
        auth_rejection_time_initial: Some(Duration::from_secs(0)),
        keys: vec![key],
        ..Default::default()
    });
    bound.connections(move |stream, remote| {
        let caller =
            Caller { listener: listener.clone(), remote, user: None, channels: HashMap::new() };
        let config = config.clone();
        async move { russh::server::run_stream(config, stream, caller).await?.await }
    });
}

struct Caller {
    listener: Listener,
    remote: SocketAddr,
    user: Option<station::Id>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl Caller {
    fn admits(&self, user: &str) -> Option<station::Callsign> {
        let callsign = station::Callsign::new(user).ok()?;
        match &self.listener.operator {
            Some(port) if port.operator() != callsign => {
                log::info!("SSH from {}: {callsign} is not the operator", self.remote);
                None
            }
            Some(_) | None => Some(callsign),
        }
    }

    fn shell(&self) -> Opened {
        match &self.listener.operator {
            Some(port) => Opened::Operator(port.clone()),
            None => Opened::Shell,
        }
    }

    fn accepted(&mut self, operator: station::Callsign) -> Auth {
        let id = station::Id::from(operator);
        log::info!("SSH from {} on {}: logged in as {id}", self.remote, self.listener.local);
        self.user = Some(id);
        Auth::Accept
    }

    async fn offer(&self, channel: Opened) -> Option<Circuit> {
        let user = self.user?;
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        let (answered, answer) = tokio::sync::oneshot::channel();
        let login = Login::Ssh(channel);
        let named = login.named();
        let offer = Offer {
            login,
            service: self.listener.service.clone(),
            local: self.listener.local,
            remote: Some(self.remote),
            user,
            circuit: theirs,
            answered: Some(answered),
        };
        match self.listener.offers.try_send(offer) {
            Ok(()) => answer.await.ok().map(|()| ours),
            Err(e) => {
                log::info!("SSH from {}: {} not offered: {e}", self.remote, named);
                None
            }
        }
    }
}

impl russh::server::Handler for Caller {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let Some(operator) = self.admits(user) else {
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        };
        match self.listener.auth.flags(&operator) {
            Ok(flags) if flags.contains(Flags::KEY_ONLY) => {
                log::info!("SSH from {}: {user} is key only", self.remote);
                return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("SSH from {}: asking whether {user} is key only: {e}", self.remote);
                return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
            }
        }
        match self.listener.auth.log_in("SSH", &operator, password).await {
            Ok(_) => Ok(self.accepted(operator)),
            Err(Refused::WrongPassword | Refused::Disabled) => {
                Ok(Auth::Reject { partial_success: false, proceed_with_methods: None })
            }
            Err(Refused::Unavailable) => Err(russh::Error::Disconnect),
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        presented: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let Some(operator) = self.admits(user) else {
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        };
        let registered = self.listener.auth.ssh_keys(&operator).unwrap_or_else(|e| {
            log::warn!("SSH from {}: asking for the keys of {user}: {e}", self.remote);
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
            log::info!("SSH from {}: key refused for {user}", self.remote);
            Ok(Auth::Reject { partial_success: false, proceed_with_methods: None })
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
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel_id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(channel) = self.channels.remove(&channel_id) else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        let Some(circuit) = self.offer(self.shell()).await else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        session.channel_success(channel_id)?;
        pump(circuit, channel.into_stream());
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let sftp = name == "sftp" && self.listener.operator.is_none();
        let Some(channel) = self.channels.remove(&channel_id).filter(|_| sftp) else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        let Some(circuit) = self.offer(Opened::Sftp).await else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        session.channel_success(channel_id)?;
        pump(circuit, channel.into_stream());
        Ok(())
    }
}
