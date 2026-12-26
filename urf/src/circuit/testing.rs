// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

use super::{Error, Outbound, Outgoing, Reader};
use crate::circuit::{Close, Received};

pub struct Scripted(pub mpsc::Receiver<Received>);

#[async_trait::async_trait]
impl Reader for Scripted {
    async fn recv(&mut self) -> Received {
        self.0.recv().await.unwrap_or_else(|| Received::Closed(Close::normal()))
    }
}

pub type Script = mpsc::Sender<Received>;

pub struct OnePacketEvery {
    pub interval: Duration,
    pub packets: u32,
    pub began: Instant,
}

#[async_trait::async_trait]
impl Outbound for OnePacketEvery {
    async fn outgoing(&self) -> Result<Outgoing, Error> {
        let gone = self.began.elapsed().as_secs() / self.interval.as_secs();
        let unsent = self.packets.saturating_sub(u32::try_from(gone).unwrap());
        Ok(Outgoing { sent: 8, accepted: 8, unsent, unacknowledged: 0, resets: 0 })
    }
}
