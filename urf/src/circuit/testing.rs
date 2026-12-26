// SPDX-License-Identifier: ISC

use tokio::sync::mpsc;

use super::Reader;
use crate::circuit::{Close, Received};

pub struct Scripted(pub mpsc::Receiver<Received>);

#[async_trait::async_trait]
impl Reader for Scripted {
    async fn recv(&mut self) -> Received {
        self.0.recv().await.unwrap_or_else(|| Received::Closed(Close::normal()))
    }
}

pub type Script = mpsc::Sender<Received>;
