// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use protocol::arngll::FrameInfo;
use protocol::arngll::relay::{Ack, acknowledger, acknowledgment};
use protocol::arngll::retry::{Expired, Transmit};
use tokio::sync::oneshot;

use urf::packet::link::Mode;

use crate::acks::{Awaited, Timer};
use crate::security::NotSent;
use crate::{port, switch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) acknowledged: bool,
    pub(crate) tries: u32,
}

struct Awaiting<'a> {
    acks: &'a Awaited,
    port: port::Num,
    ack: Ack,
    heard: oneshot::Receiver<()>,
}

impl<'a> Awaiting<'a> {
    fn new(acks: &'a Awaited, port: port::Num, ack: Ack) -> Self {
        Self { acks, port, ack, heard: acks.expect(port, ack) }
    }
}

impl Drop for Awaiting<'_> {
    fn drop(&mut self) {
        self.heard.close();
        self.acks.forget(self.port, self.ack);
    }
}

pub(crate) async fn send(
    switch: &switch::Handle,
    timer: &dyn Timer,
    (port, mac): (port::Num, &port::Mac),
    info: &FrameInfo,
    payload: &[u8],
    mode: Option<Mode>,
) -> Result<Sent, NotSent> {
    let Some(from) = acknowledger(info) else {
        mac.send_arngll(info, payload, |frame| switch.transmit_on_port(port, frame, mode))?;
        return Ok(Sent { acknowledged: false, tries: 1 });
    };
    let mut transmit = Transmit::first(mac.arngll().retry);
    loop {
        let mut awaited = mac.send_arngll(info, payload, |frame| {
            let ack = Ack { acs: acknowledgment(&frame), from };
            let awaited = Awaiting::new(switch.acks(), port, ack);
            switch.transmit_on_port(port, frame, mode);
            awaited
        })?;
        let awaiting = transmit.sent();
        tokio::select! {
            biased;
            Ok(()) = &mut awaited.heard => {
                let tries = awaiting.acknowledged().get();
                tracing::info!(port = %port, from = %from.to_callsign(), tries,
                    "ARNGLL: acknowledged");
                return Ok(Sent { acknowledged: true, tries });
            }
            () = elapse_clear(timer, mac, awaiting.ack_timeout()) => {}
        }
        match awaiting.expired() {
            Expired::Again(again) => transmit = again,
            Expired::GaveUp { tries } => {
                return Ok(Sent { acknowledged: false, tries: tries.get() });
            }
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
