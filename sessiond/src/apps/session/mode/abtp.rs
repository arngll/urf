// SPDX-License-Identifier: MIT

//! ABTP session mode.
//!
//! Design: [abtp-wiring](/docs/design/abtp-wiring.md)
//!
//! Handles inbound ABTP connections.  An ABTP session uses raw binary
//! transport with COBS framing and HMAC-SHA256 authenticated frames.
//! The sans-IO [`Inbound`] sequencer drives the protocol;
//! this module wires it to session IO and the message store.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use bytes::BytesMut;
use tokio_util::codec::Decoder;
use tracing::{info, warn};

use crate::core::services::forward::ForwardError;
use crate::mail::Rejection;
use crate::mail::abtp::Inbound;
use crate::mail::abtp::inbound::Step;
use crate::protocol::abtp::framing::{self, CobsFrameDecoder};
use crate::protocol::abtp::handshake;
use crate::types::abtp::Key;
use crate::types::station;

use super::{MailHandles, Mode, Next};
use crate::apps::session::State;
use crate::apps::tty::Tty;

pub(super) struct AbtpMode {
    mail: MailHandles,
}

struct Frames {
    decoder: CobsFrameDecoder,
    buf: BytesMut,
    chunk: [u8; 4096],
}

impl Frames {
    fn new() -> Self {
        Self { decoder: CobsFrameDecoder, buf: BytesMut::new(), chunk: [0; 4096] }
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
    pub fn new(mail: MailHandles) -> Self {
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
                let _ = tty.send_raw(&framing::encode(&handshake::refusal(&reason))).await;
                return None;
            }
        };
        info!("ABTP {remote}: authenticated");
        let mut inbound = Inbound::new(*key.as_bytes());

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
    ) -> Result<Key, String> {
        let frame = frames.next(tty, idle).await.ok_or("the caller hung up before its hello")?;
        let hello = handshake::hello(&frame).map_err(|e| e.to_string())?;
        if hello.id() != remote {
            return Err(format!("the hello names {}, the caller is {remote}", hello.id()));
        }
        let challenge = self
            .mail
            .identity
            .srp_challenge(remote.operator())
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("{remote} has no password here"))?;
        let frame = hello.challenge(&challenge.salt, &challenge.b_pub);
        tty.send_raw(&framing::encode(&frame)).await.map_err(|e| e.to_string())?;
        let frame = frames.next(tty, idle).await.ok_or("the caller hung up before its proof")?;
        let (a_pub, m1) = handshake::proof(&frame).map_err(|e| e.to_string())?;
        let proven = self
            .mail
            .identity
            .srp_prove(challenge.token, &a_pub, &m1)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| handshake::Error::BadProof.to_string())?;
        let confirmation = handshake::confirmation(&proven.server_proof);
        tty.send_raw(&framing::encode(&confirmation)).await.map_err(|e| e.to_string())?;
        handshake::key(&proven.session_key).map_err(|e| e.to_string())
    }

    async fn store(
        &self,
        remote: &station::Id,
        envelope: &crate::mail::abtp::Envelope,
        body: Vec<u8>,
    ) -> Result<(), String> {
        let bid = envelope.bid.clone();
        match self
            .mail
            .forward
            .receive_message(
                envelope.msg_type,
                envelope.from.clone(),
                envelope.to.clone(),
                envelope.at.clone(),
                envelope.bid.clone(),
                envelope.subject.clone(),
                body,
                Vec::new(),
            )
            .await
        {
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
                Err(e.to_string())
            }
        }
    }
}

impl Mode for AbtpMode {
    fn run<'a>(
        &'a mut self,
        tty: &'a mut Tty,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            tty.set_raw(true);
            let result = self.run_inner(tty, state).await;
            tty.set_raw(false);
            result
        })
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // Ephemeral mode — nothing to preserve.
    }
}
