// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;

use tokio::sync::{broadcast, oneshot};
use tokio_util::sync::CancellationToken;

use super::{NotConnected, Protocol, circuit::Adapted, listening};
use crate::circuit::Circuit;
use crate::packet::{self, Handed, Handle};
use crate::session::Info;
use crate::wire::monitor::Event;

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
    pub protocol: Protocol,
}

impl Call {
    pub async fn answer(
        connection: OwnedFd,
        monitor: broadcast::Sender<Event>,
    ) -> Result<Self, Unanswered> {
        let (client, mut handed) = Handle::handed(connection).await?;
        let (calling, answered) = match &mut handed {
            Handed::Ax25(rung) => (listening::calling(rung), listening::answered(rung).await),
            Handed::Netrom(rung) => (listening::calling(rung), listening::answered(rung).await),
            Handed::Rose(rung) => (listening::calling(rung), listening::answered(rung).await),
        };
        let listening::Answered { id, adapted } = answered?;
        let Adapted { circuit, over, paclen } = adapted;
        let info = Info { circuit: id, ..calling };
        let protocol = Protocol::over(client, monitor).await;
        Ok(Self { info, circuit, over, paclen, protocol })
    }
}
