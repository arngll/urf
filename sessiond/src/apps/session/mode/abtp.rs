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

use bytes::Bytes;
use log::{info, warn};

use crate::apps::forward::abtp::{Frames, Gone};
use crate::apps::forward::session::Link;
use crate::core::services::forward::ForwardError;
use crate::mail::Rejection;
use crate::mail::abtp::Inbound;
use crate::mail::abtp::inbound::Step;
use crate::protocol::abtp::framing;
use crate::protocol::abtp::handshake;
use crate::protocol::transport;
use crate::types::abtp::Key;
use crate::types::station;

use super::{Bridge, Leave, MailHandles, Mode};
use crate::apps::session::State;
use crate::apps::tty::Tty;
use async_trait::async_trait;

#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("the caller's {0} did not come: {1}")]
    Missing(&'static str, Gone),
    #[error(transparent)]
    Handshake(#[from] handshake::Error),
    #[error("the hello names {named}, the caller is {caller}")]
    WrongCaller { named: station::Id, caller: station::Id },
    #[error(transparent)]
    Identity(#[from] crate::identity::Error),
    #[error("{0} has no password here")]
    NoPassword(station::Id),
    #[error(transparent)]
    Link(#[from] transport::Error),
}

pub(super) struct AbtpMode {
    mail: MailHandles,
}

impl AbtpMode {
    pub(crate) fn new(mail: MailHandles) -> Self {
        Self { mail }
    }

    async fn run_inner(&self, tty: &mut Tty, state: &State) -> Option<Leave> {
        let remote = state.id.clone();
        let idle = state.idle_timeout;
        let mut link = Bridge::new(tty);
        let mut frames = Frames::default();
        let key = match self.identify(&mut link, &remote, &mut frames, idle).await {
            Ok(key) => key,
            Err(reason) => {
                warn!("ABTP {remote}: {reason}");
                let _ = link.send(framed(&handshake::refusal(&reason.to_string()))).await;
                return None;
            }
        };
        info!("ABTP {remote}: authenticated");
        let mut inbound = Inbound::new(&key);

        loop {
            let frame = match frames.next(&mut link, idle).await {
                Ok(frame) => frame,
                Err(Gone::HungUp) => return None,
                Err(gone) => {
                    warn!("ABTP {remote}: {gone}");
                    return None;
                }
            };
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
                    if link.send(framed(&frame)).await.is_err() {
                        return None;
                    }
                }
            }
        }
    }

    async fn identify(
        &self,
        link: &mut Bridge<'_>,
        remote: &station::Id,
        frames: &mut Frames,
        idle: Duration,
    ) -> Result<Key, Refusal> {
        let frame =
            frames.next(link, idle).await.map_err(|gone| Refusal::Missing("hello", gone))?;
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
        link.send(framed(&frame)).await?;
        let frame =
            frames.next(link, idle).await.map_err(|gone| Refusal::Missing("proof", gone))?;
        let (a_pub, m1) = handshake::proof(&frame)?;
        let proven = self
            .mail
            .identity
            .srp_prove(challenge.token, &a_pub, &m1)
            .ok_or(handshake::Error::BadProof)?;
        let confirmation = handshake::confirmation(&proven.server_proof);
        link.send(framed(&confirmation)).await?;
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

fn framed(frame: &[u8]) -> Bytes {
    Bytes::from(framing::encode(frame))
}

#[async_trait]
impl Mode for AbtpMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        tty.set_mode(crate::apps::tty::Mode::Raw);
        let result = self.run_inner(tty, state).await;
        tty.set_mode(crate::apps::tty::Mode::Cooked);
        result
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // Ephemeral mode — nothing to preserve.
    }
}
