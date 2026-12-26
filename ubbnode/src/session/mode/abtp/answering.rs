// SPDX-License-Identifier: ISC

use messagesd_client::forward::Gone;
use messagesd_client::forward::abtp::{Frames, framed};
use messagesd_client::forward::session::Link;
use tokio::time::Duration;
use urf::station;
use urf_forward::abtp::{Inbound, handshake, inbound};
use urf_mail::abtp::Key;
use userd_client::auth::AuthService;
use userd_client::{Unanswered, unless_answered};

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("the caller's {0} did not come: {1}")]
    Missing(&'static str, Gone),
    #[error(transparent)]
    Handshake(#[from] handshake::Error),
    #[error("the hello names {named}, the caller is {caller}")]
    WrongCaller { named: station::Id, caller: station::Id },
    #[error(transparent)]
    Unanswered(#[from] Unanswered),
    #[error("{0} has no password here")]
    NoPassword(station::Id),
    #[error(transparent)]
    Gone(#[from] Gone),
}

pub struct Answering<'a> {
    pub forward: &'a messagesd_client::forward::Handle,
    pub auth: &'a AuthService,
    pub remote: station::Id,
    pub idle: Duration,
}

pub async fn answer(answering: &Answering<'_>, link: &mut impl Link) {
    let remote = answering.remote;
    let mut frames = Frames::default();
    let key = match identify_caller(answering, link, &mut frames).await {
        Ok(key) => key,
        Err(reason) => {
            if !matches!(reason, Refusal::Unanswered(_)) {
                log::warn!("ABTP {remote}: {reason}");
            }
            let _ = link.send(framed(&handshake::refusal(&reason.to_string()))).await;
            return;
        }
    };
    log::info!("ABTP {remote}: authenticated");
    let mut inbound = Inbound::new(&key);
    loop {
        let frame = match frames.next(link, answering.idle).await {
            Ok(frame) => frame,
            Err(gone) => return ended(&remote, &gone),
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
                inbound::Step::Store(delivery) => {
                    let outcome = answering.forward.store(delivery, &remote).await;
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
                if let Err(gone) = link.send(framed(&frame)).await {
                    return ended(&remote, &gone);
                }
            }
        }
    }
}

fn ended(remote: &station::Id, gone: &Gone) {
    if *gone != Gone::HungUp {
        log::warn!("ABTP {remote}: {gone}");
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
    let challenge = unless_answered(*remote, answering.auth.challenge(remote.operator()))
        .await?
        .ok_or(Refusal::NoPassword(*remote))?;
    let frame = hello.challenge(&challenge.salt, &challenge.b_pub);
    link.send(framed(&frame)).await?;
    let frame =
        frames.next(link, answering.idle).await.map_err(|gone| Refusal::Missing("proof", gone))?;
    let (a_pub, m1) = handshake::proof(&frame)?;
    let checked = answering.auth.finish_srp_keyed(challenge.token, &a_pub, &m1);
    let proven = unless_answered(*remote, checked).await?.ok_or(handshake::Error::BadProof)?;
    let confirmation = handshake::confirmation(&proven.server_proof);
    link.send(framed(&confirmation)).await?;
    Ok(handshake::key(&proven.session_key)?)
}

#[cfg(test)]
mod tests;
