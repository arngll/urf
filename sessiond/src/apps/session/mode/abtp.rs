// SPDX-License-Identifier: MIT

//! ABTP session mode.
//!
//! Design: [abtp-wiring](/docs/design/abtp-wiring.md)
//!
//! Handles inbound ABTP connections.  An ABTP session uses raw binary
//! transport with COBS framing and HMAC-SHA256 authenticated frames.
//! The sans-IO [`Inbound`] sequencer drives the protocol;
//! this module wires it to session IO and the message store.

use std::time::Duration;

use bytes::BytesMut;
use log::{info, warn};
use tokio_util::codec::Decoder;

use crate::core::services::forward::ForwardError;
use crate::mail::Rejection;
use crate::mail::abtp::Inbound;
use crate::mail::abtp::inbound::Step;
use crate::protocol::abtp::framing;
use crate::protocol::abtp::handshake;
use crate::protocol::transport::Delimited;
use crate::types::abtp::Key;
use crate::types::station;

use super::{MailHandles, Mode, Next};
use crate::apps::session::State;
use crate::apps::tty::Tty;
use async_trait::async_trait;

#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("the caller hung up before its {0}")]
    HungUp(&'static str),
    #[error(transparent)]
    Handshake(#[from] handshake::Error),
    #[error("the hello names {named}, the caller is {caller}")]
    WrongCaller { named: station::Id, caller: station::Id },
    #[error(transparent)]
    Identity(#[from] crate::identity::Error),
    #[error("{0} has no password here")]
    NoPassword(station::Id),
    #[error(transparent)]
    Tty(#[from] crate::apps::tty::Error),
}

pub(super) struct AbtpMode {
    mail: MailHandles,
}

struct Frames {
    decoder: Delimited<framing::DecodeError>,
    buf: BytesMut,
    chunk: [u8; 4096],
}

impl Frames {
    fn new() -> Self {
        Self { decoder: framing::frames(), buf: BytesMut::new(), chunk: [0; 4096] }
    }

    async fn next(&mut self, tty: &mut Tty, idle: Duration) -> Option<Vec<u8>> {
        loop {
            match self.decoder.decode(&mut self.buf) {
                Ok(Some(frame)) => return Some(frame),
                Ok(None) => {}
                Err(e) => {
                    warn!("ABTP: {e}");
                    return None;
                }
            }
            let read = tokio::time::timeout(idle, tty.read_raw_bytes(&mut self.chunk));
            match read.await {
                Err(_elapsed) => {
                    warn!("ABTP: nothing heard for {idle:?}");
                    return None;
                }
                Ok(Ok(0)) | Ok(Err(_)) => return None,
                Ok(Ok(n)) => self.buf.extend_from_slice(&self.chunk[..n]),
            }
        }
    }
}

impl AbtpMode {
    pub(crate) fn new(mail: MailHandles) -> Self {
        Self { mail }
    }

    async fn run_inner(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        let remote = state.id.clone();
        let idle = state.idle_limit();
        let mut frames = Frames::new();
        let key = match self.identify(tty, &remote, &mut frames, idle).await {
            Ok(key) => key,
            Err(reason) => {
                warn!("ABTP {remote}: {reason}");
                let _ =
                    tty.send_raw(&framing::encode(&handshake::refusal(&reason.to_string()))).await;
                return None;
            }
        };
        info!("ABTP {remote}: authenticated");
        let mut inbound = Inbound::new(&key);

        while let Some(frame) = frames.next(tty, idle).await {
            let steps = match inbound.on_frame(&frame) {
                Ok(steps) => steps,
                Err(e) => {
                    warn!("ABTP {remote}: {e}");
                    return None;
                }
            };
            for step in steps {
                let out = match step {
                    Step::Send(frame) => vec![frame],
                    Step::Store { envelope, body } => {
                        let outcome = self.store(&remote, &envelope, body).await;
                        match inbound.stored(outcome) {
                            Ok(frames) => frames,
                            Err(e) => {
                                warn!("ABTP {remote}: {e}");
                                return None;
                            }
                        }
                    }
                };
                for frame in out {
                    if tty.send_raw(&framing::encode(&frame)).await.is_err() {
                        return None;
                    }
                }
            }
        }
        None
    }

    async fn identify(
        &self,
        tty: &mut Tty,
        remote: &station::Id,
        frames: &mut Frames,
        idle: Duration,
    ) -> Result<Key, Refusal> {
        let frame = frames.next(tty, idle).await.ok_or(Refusal::HungUp("hello"))?;
        let hello = handshake::hello(&frame)?;
        if hello.id() != remote {
            return Err(Refusal::WrongCaller { named: hello.id().clone(), caller: remote.clone() });
        }
        let challenge = self
            .mail
            .identity
            .srp_challenge(remote.operator())?
            .ok_or_else(|| Refusal::NoPassword(remote.clone()))?;
        let frame = hello.challenge(&challenge.salt, &challenge.b_pub);
        tty.send_raw(&framing::encode(&frame)).await?;
        let frame = frames.next(tty, idle).await.ok_or(Refusal::HungUp("proof"))?;
        let (a_pub, m1) = handshake::proof(&frame)?;
        let proven = self
            .mail
            .identity
            .srp_prove(challenge.token, &a_pub, &m1)?
            .ok_or(handshake::Error::BadProof)?;
        let confirmation = handshake::confirmation(&proven.server_proof);
        tty.send_raw(&framing::encode(&confirmation)).await?;
        Ok(handshake::key(&proven.session_key)?)
    }

    async fn store(
        &self,
        remote: &station::Id,
        envelope: &crate::mail::abtp::Envelope,
        body: Vec<u8>,
    ) -> Result<(), ForwardError> {
        let bid = envelope.bid.as_ref().map_or_else(String::new, ToString::to_string);
        match self.mail.forward.receive_message(envelope.delivery(body.into())).await {
            Ok(msg_id) => {
                info!(
                    "ABTP {remote}: stored message #{msg_id} from {} to {} (bid={bid})",
                    envelope.from, envelope.to
                );
                Ok(())
            }
            Err(ForwardError::Rejected(Rejection::DuplicateBid(_))) => {
                info!("ABTP {remote}: already have bid={bid}");
                Ok(())
            }
            Err(e) => {
                warn!("ABTP {remote}: store rejected bid={bid}: {e}");
                Err(e)
            }
        }
    }
}

#[async_trait]
impl Mode for AbtpMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        tty.set_raw(true);
        let result = self.run_inner(tty, state).await;
        tty.set_raw(false);
        result
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // Ephemeral mode — nothing to preserve.
    }
}
