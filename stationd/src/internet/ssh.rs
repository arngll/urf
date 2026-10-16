// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{CIRCUIT_QUEUE, Channel as Opened, Login, Offer};
use urf::auth::AuthService;
use urf::circuit::{Circuit, Received, Sender, pair, pump};
use urf::identity::Verified;
use urf::serve;
use urf::types::station;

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
    pub(super) operator: Option<station::Callsign>,
    pub(super) auth: AuthService,
    pub(super) offers: async_channel::Sender<Offer>,
}

pub(super) fn run(
    bound: TcpListener,
    listener: Listener,
    key: russh::keys::PrivateKey,
    stop: CancellationToken,
) {
    let config = Arc::new(russh::server::Config {
        auth_rejection_time: Duration::from_secs(1),
        auth_rejection_time_initial: Some(Duration::from_secs(0)),
        keys: vec![key],
        ..Default::default()
    });
    let named = format!("SSH on {}", listener.local);
    serve::connections(bound, named, stop, None, move |stream, remote| {
        let caller = Caller {
            listener: listener.clone(),
            remote,
            user: None,
            channels: HashMap::new(),
            circuits: HashMap::new(),
        };
        let config = config.clone();
        async move { russh::server::run_stream(config, stream, caller).await?.await }
    });
}

struct Caller {
    listener: Listener,
    remote: SocketAddr,
    user: Option<station::Id>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    circuits: HashMap<ChannelId, Sender>,
}

impl Drop for Caller {
    fn drop(&mut self) {
        for circuit in self.circuits.values() {
            circuit.close(urf::circuit::Close {
                reason: urf::circuit::Reason::LinkFailure,
                detail: "the SSH connection ended".to_owned(),
            });
        }
    }
}

impl Caller {
    fn admits(&self, user: &str) -> Option<station::Callsign> {
        let callsign = station::Callsign::new(user).ok()?;
        match self.listener.operator {
            Some(operator) if operator != callsign => {
                log::info!("SSH from {}: {callsign} is not the operator", self.remote);
                None
            }
            Some(_) | None => Some(callsign),
        }
    }

    fn shell(&self) -> Opened {
        match self.listener.operator {
            Some(_) => Opened::Operator,
            None => Opened::Shell,
        }
    }

    fn accepted(&mut self, operator: station::Callsign) -> Auth {
        let id = station::Id::from(operator);
        log::info!("SSH from {} on {}: logged in as {id}", self.remote, self.listener.local);
        self.user = Some(id);
        Auth::Accept
    }

    fn offer(&self, channel: Opened) -> Option<Circuit> {
        let user = self.user?;
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        let login = Login::Ssh(channel);
        let offer = Offer {
            login,
            service: self.listener.service.clone(),
            remote: self.remote,
            local: self.listener.local,
            user,
            circuit: theirs,
        };
        match self.listener.offers.try_send(offer) {
            Ok(()) => Some(ours),
            Err(e) => {
                log::info!("SSH from {}: {} not offered: {e}", self.remote, login.named());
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
        if self.listener.auth.flags(&operator).contains(urf::identity::Flags::KEY_ONLY) {
            log::info!("SSH from {}: {user} is key only", self.remote);
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        }
        match self.listener.auth.verify_password(&operator, password).await {
            Verified::Authenticated { .. } => Ok(self.accepted(operator)),
            Verified::Failed | Verified::Disabled => {
                log::info!("SSH from {}: password refused for {user}", self.remote);
                Ok(Auth::Reject { partial_success: false, proceed_with_methods: None })
            }
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        public_key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        let Some(operator) = self.admits(user) else {
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        };
        let registered = self.listener.auth.ssh_keys(&operator);
        let known = registered
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| russh::keys::PublicKey::from_openssh(line).ok())
            .any(|key| &key == public_key);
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
        if self.channels.remove(&channel_id).is_none() {
            session.channel_failure(channel_id)?;
            return Ok(());
        }
        let Some(circuit) = self.offer(self.shell()) else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        session.channel_success(channel_id)?;
        let (sender, mut reader) = circuit.split();
        self.circuits.insert(channel_id, sender.clone());
        let handle = session.handle();
        tokio::spawn(async move {
            loop {
                match reader.recv().await {
                    Ok(Received::Data(data)) => {
                        if handle.data(channel_id, data).await.is_err() {
                            sender.disconnect();
                            break;
                        }
                    }
                    Ok(Received::Reset(_) | Received::Lost(_) | Received::Terminal(_)) => {}
                    Ok(Received::Closed(_)) | Err(_) => break,
                }
            }
            let _ = handle.eof(channel_id).await;
            let _ = handle.close(channel_id).await;
        });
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
        let Some(circuit) = self.offer(Opened::Sftp) else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        session.channel_success(channel_id)?;
        pump(circuit, channel.into_stream());
        Ok(())
    }

    async fn data(
        &mut self,
        channel_id: ChannelId,
        data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(circuit) = self.circuits.get(&channel_id)
            && circuit.send(Bytes::copy_from_slice(data)).await.is_err()
        {
            self.circuits.remove(&channel_id);
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel_id: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(circuit) = self.circuits.remove(&channel_id) {
            circuit.disconnect();
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel_id: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(circuit) = self.circuits.remove(&channel_id) {
            circuit.disconnect();
        }
        Ok(())
    }
}
