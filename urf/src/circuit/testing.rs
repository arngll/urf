// SPDX-License-Identifier: ISC

use tokio::sync::mpsc;

use super::{Error, Reader};
use crate::types::circuit::Received;

pub struct Scripted(pub mpsc::Receiver<Result<Received, Error>>);

#[async_trait::async_trait]
impl Reader for Scripted {
    async fn recv(&mut self) -> Result<Received, Error> {
        self.0.recv().await.unwrap_or(Err(Error::Disconnected))
    }
}

pub type Script = mpsc::Sender<Result<Received, Error>>;
