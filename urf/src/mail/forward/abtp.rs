// SPDX-License-Identifier: ISC

use bytes::{Bytes, BytesMut};
use tokio::time::Duration;
use tokio_util::codec::Decoder;

use crate::circuit::Delimited;
use crate::circuit::Received;
use crate::mail::abtp::Inbound;
use crate::mail::abtp::inbound;
use crate::mail::forward::Rejection;
use crate::mail::forward::session::Link;
use crate::mail::protocol::abtp::framing;
use crate::mail::protocol::abtp::handshake;
use crate::types::abtp::Key;
use crate::types::station;

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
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
    Link(#[from] crate::circuit::Error),
}

pub struct Answering<'a> {
    pub forward: &'a crate::mail::forward::Handle,
    pub identity: &'a crate::identity::Local,
    pub remote: station::Id,
    pub idle: Duration,
}

pub async fn answer(answering: &Answering<'_>, link: &mut impl Link) {
    let remote = answering.remote;
    let mut frames = Frames::default();
    let key = match identify_caller(answering, link, &mut frames).await {
        Ok(key) => key,
        Err(reason) => {
            log::warn!("ABTP {remote}: {reason}");
            let _ = link.send(framed(&handshake::refusal(&reason.to_string()))).await;
            return;
        }
    };
    log::info!("ABTP {remote}: authenticated");
    let mut inbound = Inbound::new(&key);
    loop {
        let frame = match frames.next(link, answering.idle).await {
            Ok(frame) => frame,
            Err(Gone::HungUp) => return,
            Err(gone) => {
                log::warn!("ABTP {remote}: {gone}");
                return;
            }
        };
        let steps = match inbound.on_frame(&frame) {
            Ok(steps) => steps,
            Err(e) => {
                log::warn!("ABTP {remote}: {e}");
                return;
            }
        };
        for step in steps {
            let out = match step {
                inbound::Step::Send(frame) => vec![frame],
                inbound::Step::Store { envelope, body } => {
                    let outcome = store(answering, &envelope, body).await;
                    match inbound.stored(outcome) {
                        Ok(frames) => frames,
                        Err(e) => {
                            log::warn!("ABTP {remote}: {e}");
                            return;
                        }
                    }
                }
            };
            for frame in out {
                if link.send(framed(&frame)).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn identify_caller(
    answering: &Answering<'_>,
    link: &mut impl Link,
    frames: &mut Frames,
) -> Result<Key, Refusal> {
    let remote = &answering.remote;
    let frame =
        frames.next(link, answering.idle).await.map_err(|gone| Refusal::Missing("hello", gone))?;
    let hello = handshake::hello(&frame)?;
    if hello.id() != remote {
        return Err(Refusal::WrongCaller { named: *hello.id(), caller: *remote });
    }
    let challenge = answering
        .identity
        .srp_challenge(remote.operator())?
        .ok_or_else(|| Refusal::NoPassword(*remote))?;
    let frame = hello.challenge(&challenge.salt, &challenge.b_pub);
    link.send(framed(&frame)).await?;
    let frame =
        frames.next(link, answering.idle).await.map_err(|gone| Refusal::Missing("proof", gone))?;
    let (a_pub, m1) = handshake::proof(&frame)?;
    let proven = answering
        .identity
        .srp_prove(challenge.token, &a_pub, &m1)
        .ok_or(handshake::Error::BadProof)?;
    let confirmation = handshake::confirmation(&proven.server_proof);
    link.send(framed(&confirmation)).await?;
    Ok(handshake::key(&proven.session_key)?)
}

async fn store(
    answering: &Answering<'_>,
    envelope: &crate::mail::abtp::Envelope,
    body: Vec<u8>,
) -> Result<(), crate::mail::forward::Error> {
    let remote = answering.remote;
    let bid = envelope.bid.as_ref().map_or_else(String::new, ToString::to_string);
    match answering.forward.receive_message(envelope.delivery(body.into())).await {
        Ok(msg_id) => {
            log::info!(
                "ABTP {remote}: stored message #{msg_id} from {} to {} (bid={bid})",
                envelope.from,
                envelope.to
            );
            Ok(())
        }
        Err(crate::mail::forward::Error::Rejected(Rejection::DuplicateBid(_))) => {
            log::info!("ABTP {remote}: already have bid={bid}");
            Ok(())
        }
        Err(e) => {
            log::warn!("ABTP {remote}: store rejected bid={bid}: {e}");
            Err(e)
        }
    }
}

pub fn framed(frame: &[u8]) -> Bytes {
    Bytes::from(framing::encode(frame))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Gone {
    #[error("no answer in {}s", .0.as_secs())]
    Silent(Duration),
    #[error("link reset {0}")]
    Reset(String),
    #[error("data lost ({0})")]
    Lost(String),
    #[error("the partner hung up")]
    HungUp,
    #[error("{0}")]
    Malformed(String),
}

pub struct Frames {
    decoder: Delimited<framing::DecodeError>,
    buf: BytesMut,
}

impl Default for Frames {
    fn default() -> Self {
        Self { decoder: framing::frames(), buf: BytesMut::new() }
    }
}

impl Frames {
    pub async fn next(&mut self, link: &mut impl Link, wait: Duration) -> Result<Vec<u8>, Gone> {
        loop {
            if let Some(frame) =
                self.decoder.decode(&mut self.buf).map_err(|e| Gone::Malformed(e.to_string()))?
            {
                return Ok(frame);
            }
            let received =
                tokio::time::timeout(wait, link.recv()).await.map_err(|_| Gone::Silent(wait))?;
            self.take(received)?;
        }
    }

    fn take(&mut self, received: Result<Received, crate::circuit::Error>) -> Result<(), Gone> {
        match received {
            Ok(Received::Data(data)) => self.buf.extend_from_slice(&data),
            Ok(Received::Reset(reset)) => return Err(Gone::Reset(reset.to_string())),
            Ok(Received::Lost(loss)) => return Err(Gone::Lost(loss.to_string())),
            Ok(Received::Terminal(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => return Err(Gone::HungUp),
        }
        Ok(())
    }
}
