// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;

use tokio::sync::{broadcast, oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::{NotConnected, Protocol, circuit::Adapted, listening};
use crate::circuit::Circuit;
use crate::monitor::wire::Event;
use crate::packet::{self, Handed, Handle};
use crate::session::{Info, Link};

#[derive(Debug, thiserror::Error)]
pub enum Unanswered {
    #[error(transparent)]
    Client(#[from] packet::Error),
    #[error(transparent)]
    NotConnected(#[from] NotConnected),
}

pub struct Call {
    pub info: Info,
    pub circuit: Circuit,
    pub over: CancellationToken,
    pub paclen: oneshot::Receiver<u32>,
    pub link: watch::Receiver<Link>,
    pub protocol: Protocol,
}

impl Call {
    pub async fn answer(
        connection: OwnedFd,
        monitor: broadcast::Sender<Event>,
    ) -> Result<Self, Unanswered> {
        let (client, mut handed) = Handle::handed(connection).await?;
        let (info, answered) = match &mut handed {
            Handed::Ax25(rung) => (listening::calling(rung), listening::answered(rung).await),
            Handed::Netrom(rung) => (listening::calling(rung), listening::answered(rung).await),
            Handed::Rose(rung) => (listening::calling(rung), listening::answered(rung).await),
        };
        let Adapted { circuit, over, paclen, link } = answered?.adapted;
        let protocol = Protocol::over(client, monitor).await;
        Ok(Self { info, circuit, over, paclen, link, protocol })
    }
}
