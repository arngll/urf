// SPDX-License-Identifier: MIT

//! Design: [session-interface](/docs/design/session-interface.md)

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use russh::server::{Auth, Msg, Session};
use russh::{Channel, ChannelId, CryptoVec};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{CIRCUIT_QUEUE, Offer};
use crate::apps::auth::AuthService;
use crate::core::transport::Protocol;
use crate::identity::Verified;
use crate::protocol::transport::{Adapter, ChannelAdapter, Received, pair};
use crate::types::station;

#[derive(Debug, thiserror::Error)]
pub(super) enum HostKeyError {
    #[error(transparent)]
    Key(#[from] russh::keys::Error),
    #[error(transparent)]
    SshKey(#[from] russh::keys::ssh_key::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub(super) fn host_key(path: &str) -> Result<russh::keys::PrivateKey, HostKeyError> {
    let path = std::path::Path::new(path);
    if !path.as_os_str().is_empty() && path.exists() {
        return Ok(russh::keys::load_secret_key(path, None)?);
    }
    let key =
        russh::keys::PrivateKey::random(&mut rand::thread_rng(), russh::keys::Algorithm::Ed25519)?;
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
    offers: mpsc::Sender<Offer>,
    stop: CancellationToken,
) {
    let config = Arc::new(russh::server::Config {
        auth_rejection_time: Duration::from_secs(1),
        auth_rejection_time_initial: Some(Duration::from_secs(0)),
        keys: vec![key],
        ..Default::default()
    });
    tokio::spawn(async move {
        loop {
            let (stream, remote) = tokio::select! {
                () = stop.cancelled() => break,
                accepted = listener.accept() => match accepted {
                    Ok(accepted) => accepted,
                    Err(e) => {
                        log::warn!("SSH on {local}: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                },
            };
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
            tokio::spawn(async move {
                match russh::server::run_stream(config, stream, caller).await {
                    Ok(running) => {
                        if let Err(e) = running.await {
                            log::info!("SSH from {remote} on {local} ended: {e}");
                        }
                    }
                    Err(e) => log::info!("SSH from {remote} on {local} failed: {e}"),
                }
            });
        }
        log::info!("no longer listening for SSH on {local}");
    });
}

struct Caller {
    auth: AuthService,
    offers: mpsc::Sender<Offer>,
    remote: SocketAddr,
    local: SocketAddr,
    user: Option<station::Id>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    circuits: HashMap<ChannelId, Arc<ChannelAdapter>>,
}

impl Drop for Caller {
    fn drop(&mut self) {
        for circuit in self.circuits.values() {
            circuit.disconnect();
        }
    }
}

impl Caller {
    fn accepted(&mut self, user: &str) -> Auth {
        match station::Id::parse(&user.to_ascii_uppercase()) {
            Ok(id) => {
                log::info!("SSH from {} on {}: logged in as {id}", self.remote, self.local);
                self.user = Some(id);
                Auth::Accept
            }
            Err(_) => Auth::Reject { partial_success: false, proceed_with_methods: None },
        }
    }

    fn offer(&self, protocol: Protocol) -> Option<ChannelAdapter> {
        let user = self.user.clone()?;
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        let offer = Offer {
            protocol,
            remote: self.remote,
            local: self.local,
            user,
            authenticated: true,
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
        let Ok(operator) = crate::types::station::Callsign::new(user) else {
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        };
        match self.auth.verify_password(&operator, password).await {
            Verified::Authenticated { .. } => Ok(self.accepted(user)),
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
        let Ok(operator) = crate::types::station::Callsign::new(user) else {
            return Ok(Auth::Reject { partial_success: false, proceed_with_methods: None });
        };
        let registered = self.auth.ssh_keys(&operator).await;
        let known = registered
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| russh::keys::PublicKey::from_openssh(line).ok())
            .any(|key| &key == public_key);
        if known {
            Ok(self.accepted(user))
        } else {
            log::info!("SSH from {}: key refused for {user}", self.remote);
            Ok(Auth::Reject { partial_success: false, proceed_with_methods: None })
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        if self.user.is_none() {
            return Ok(false);
        }
        self.channels.insert(channel.id(), channel);
        Ok(true)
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
        let circuit = Arc::new(circuit);
        self.circuits.insert(channel_id, circuit.clone());
        let handle = session.handle();
        tokio::spawn(async move {
            loop {
                match circuit.recv().await {
                    Ok(Received::Data(data)) => {
                        if handle.data(channel_id, CryptoVec::from_slice(&data)).await.is_err() {
                            circuit.disconnect();
                            break;
                        }
                    }
                    Ok(Received::Reset(_)) => {}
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
        let circuit = Arc::new(circuit);
        let (mut from_caller, mut to_caller) = tokio::io::split(channel.into_stream());
        let inbound = circuit.clone();
        tokio::spawn(async move {
            let mut chunk = vec![0u8; 16 * 1024];
            loop {
                match from_caller.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if inbound.send(Bytes::copy_from_slice(&chunk[..n])).await.is_err() {
                            return;
                        }
                    }
                }
            }
            inbound.disconnect();
        });
        tokio::spawn(async move {
            loop {
                match circuit.recv().await {
                    Ok(Received::Data(data)) => {
                        if to_caller.write_all(&data).await.is_err() {
                            circuit.disconnect();
                            break;
                        }
                    }
                    Ok(Received::Reset(_)) => {}
                    Ok(Received::Closed(_)) | Err(_) => break,
                }
            }
            let _ = to_caller.shutdown().await;
        });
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
