// SPDX-License-Identifier: ISC

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::arngll::relay::{Ack, acknowledger};
use protocol::arngll::retry::{Expired, Transmit};
use protocol::arngll::{Direction, FrameInfo};
use tokio::sync::mpsc;

use urf::packet::link::Mode;

use crate::acks::{Awaited, Timer};
use crate::security::{NotSent, Outgoing};
use crate::{port, switch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) acknowledgment: Option<Ack>,
    pub(crate) tries: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Relaying {
    pub(crate) port: port::Num,
    pub(crate) frame: FrameInfo,
    pub(crate) raw: Bytes,
}

struct Waiting<'a> {
    acks: &'a Awaited,
    heard: mpsc::UnboundedReceiver<Ack>,
}

impl<'a> Waiting<'a> {
    fn new(acks: &'a Awaited, port: port::Num, ack: Ack) -> Self {
        Self { acks, heard: acks.expect(port, ack) }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.heard.close();
        self.acks.forget_closed();
    }
}

pub(crate) async fn send(
    switch: &switch::Handle,
    timer: &dyn Timer,
    (port, mac): (port::Num, &port::Mac),
    frame: &Outgoing<'_>,
    mode: Option<Mode>,
) -> Result<Sent, NotSent> {
    let info = frame.info();
    let asks = acknowledger(info).is_some();
    let held = asks.then(|| switch.acks().hold()).flatten();
    if asks && held.is_none() {
        crate::metrics::record_ack_not_awaited();
    }
    let policy = mac.arngll().retry;
    let toward_relay = matches!(info.relay(), Some((_, Direction::Inbound)));
    let mut transmit = Transmit::first(if toward_relay { policy.through_relay() } else { policy });
    loop {
        let waiting = frame.send(|raw| {
            let ack = held.as_ref().and_then(|_| Ack::to_await(info, &raw));
            let waiting = ack.map(|ack| Waiting::new(switch.acks(), port, ack));
            switch.transmit_arngll((port, mac), raw, mode).map(|()| waiting)
        })??;
        let awaiting = transmit.sent();
        let Some(mut waiting) = waiting else {
            return Ok(Sent { acknowledgment: None, tries: awaiting.acknowledged().get() });
        };
        tokio::select! {
            biased;
            Some(ack) = waiting.heard.recv() => {
                let tries = awaiting.acknowledged().get();
                tracing::info!(port = %port, from = %ack.from.to_callsign(), tries,
                    "ARNGLL: acknowledged");
                return Ok(Sent { acknowledgment: Some(ack), tries });
            }
            () = elapse_clear(timer, mac, awaiting.ack_timeout()) => {}
        }
        match awaiting.expired() {
            Expired::Again(again) => transmit = again,
            Expired::GaveUp { tries } => {
                return Ok(Sent { acknowledgment: None, tries: tries.get() });
            }
        }
    }
}

pub(crate) async fn relay(
    switch: switch::Handle,
    timer: Arc<dyn Timer>,
    mut relaying: mpsc::Receiver<Relaying>,
) {
    let mut under_way: Vec<Weak<Relaying>> = Vec::new();
    while let Some(onward) = relaying.recv().await {
        under_way.retain(|relaying| relaying.strong_count() > 0);
        if under_way.iter().filter_map(Weak::upgrade).any(|relaying| *relaying == onward) {
            tracing::debug!(port = %onward.port, to = %onward.frame.dst().to_callsign(),
                "ARNGLL: already being relayed");
            continue;
        }
        let onward = Arc::new(onward);
        under_way.push(Arc::downgrade(&onward));
        let (switch, timer) = (switch.clone(), Arc::clone(&timer));
        tokio::spawn(async move { send_on(&switch, timer.as_ref(), &onward).await });
    }
}

async fn send_on(switch: &switch::Handle, timer: &dyn Timer, onward: &Relaying) {
    let Relaying { port, frame, raw } = onward;
    let Some(mac) = switch.mac(*port) else {
        return;
    };
    let to = frame.dst().to_callsign();
    let onward = Outgoing::unsealed(frame.clone(), raw.clone());
    match send(switch, timer, (*port, mac), &onward, None).await {
        Ok(Sent { acknowledgment: Some(ack), .. }) => {
            let ack = ack.frame().to_vec(&[]).into();
            if let Err(refused) = switch.transmit_arngll((*port, mac), ack, None) {
                tracing::debug!(port = %mac.name(), %to, %refused, "ARNGLL: Ack not relayed");
            }
        }
        Ok(Sent { acknowledgment: None, tries }) => {
            tracing::debug!(port = %mac.name(), %to, tries, "ARNGLL: relayed, not acknowledged");
        }
        Err(refused) => {
            tracing::debug!(port = %mac.name(), %to, %refused, "ARNGLL: not relayed");
        }
    }
}

async fn elapse_clear(timer: &dyn Timer, mac: &port::Mac, after: Duration) {
    let mut left = after;
    let mut seen = mac.busy(Instant::now());
    loop {
        timer.elapse(left).await;
        left = mac.busy(Instant::now()).added_since(seen);
        if left.is_zero() {
            return;
        }
        seen = mac.clear().await;
    }
}
