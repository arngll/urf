// SPDX-License-Identifier: ISC

//! Design: [session-interface](/docs/sessiond/design/session-interface.md)

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{CIRCUIT_QUEUE, Offer};
use urf::auth::AuthService;
use urf::circuit::{Circuit, Received, Sender, pair, pump};
use urf::identity::Verified;
use urf::serve;
use urf::transport::Protocol;
use urf::types::station;

#[derive(Debug, thiserror::Error)]
pub(super) enum HostKeyError {
    #[error(transparent)]
    Key(#[from] russh::keys::Error),
    #[error(transparent)]
    SshKey(#[from] russh::keys::ssh_key::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A fresh Ed25519 key.  russh draws on rand_core 0.10, ahead of the
/// rand the rest of the crate uses, so the seed comes from ours.
pub(super) fn random_ed25519() -> russh::keys::PrivateKey {
    use rand::RngCore as _;
    let mut seed = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut seed);
    russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed).into()
}

pub(super) fn host_key(path: &str) -> Result<russh::keys::PrivateKey, HostKeyError> {
    let path = std::path::Path::new(path);
    if !path.as_os_str().is_empty() && path.exists() {
        return Ok(russh::keys::load_secret_key(path, None)?);
    }
    let key = random_ed25519();
    if !path.as_os_str().is_empty() {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, key.to_openssh(russh::keys::ssh_key::LineEnding::LF)?)?;
        log::info!("SSH: generated a host key at {}", path.display());
    }
    Ok(key)
}

pub(super) fn run(
    listener: TcpListener,
    local: SocketAddr,
    key: russh::keys::PrivateKey,
    auth: AuthService,
    offers: async_channel::Sender<Offer>,
    stop: CancellationToken,
) {
    let config = Arc::new(russh::server::Config {
        auth_rejection_time: Duration::from_secs(1),
        auth_rejection_time_initial: Some(Duration::from_secs(0)),
        keys: vec![key],
        ..Default::default()
    });
    serve::connections(listener, format!("SSH on {local}"), stop, None, move |stream, remote| {
        let caller = Caller {
            auth: auth.clone(),
            offers: offers.clone(),
            remote,
            local,
            user: None,
            channels: HashMap::new(),
            circuits: HashMap::new(),
        };
        let config = config.clone();
        async move { russh::server::run_stream(config, stream, caller).await?.await }
    });
}

struct Caller {
    auth: AuthService,
    offers: async_channel::Sender<Offer>,
    remote: SocketAddr,
    local: SocketAddr,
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
    fn accepted(&mut self, operator: station::Callsign) -> Auth {
        let id = station::Id::from(operator);
        log::info!("SSH from {} on {}: logged in as {id}", self.remote, self.local);
        self.user = Some(id);
        Auth::Accept
    }

    fn offer(&self, protocol: Protocol) -> Option<Circuit> {
        let user = self.user.clone()?;
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        let offer = Offer {
            protocol,
            remote: self.remote,
            local: self.local,
            user,
            authenticated: true,
            local_echo: false,
            circuit: theirs,
        };
        match self.offers.try_send(offer) {
            Ok(()) => Some(ours),
            Err(e) => {
                log::info!("SSH from {}: {protocol} not offered: {e}", self.remote);
                None
            }
        }
    }
}

impl russh::server::Handler for Caller {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let Ok(operator) = urf::types::station::Callsign::new(user) else {
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        };
        if self.auth.flags(&operator).contains(urf::identity::Flags::KEY_ONLY) {
            log::info!("SSH from {}: {user} is key only", self.remote);
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        }
        match self.auth.verify_password(&operator, password).await {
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
        let Ok(operator) = urf::types::station::Callsign::new(user) else {
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        };
        let registered = self.auth.ssh_keys(&operator);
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
        let Some(circuit) = self.offer(Protocol::Ssh) else {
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
        let Some(channel) = self.channels.remove(&channel_id).filter(|_| name == "sftp") else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        let Some(circuit) = self.offer(Protocol::Sftp) else {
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
