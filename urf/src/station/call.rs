// SPDX-License-Identifier: ISC

use bytes::Bytes;
use station_api::v1;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tonic::transport::Channel;

use super::Error;
use super::forward::{address, station};
use crate::circuit::{self};
use crate::transport::{self, Endpoint, Established};
use crate::types::circuit::Received;
use crate::types::station as callsign;

const QUEUE: usize = 8;
const CIRCUIT: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error(transparent)]
    Station(#[from] Error),
    #[error("the call ended: {0:?}")]
    Ended(v1::ended::Reason),
}

pub fn endpoint(endpoint: &Endpoint) -> v1::Endpoint {
    use v1::endpoint::Endpoint as E;
    let endpoint = match endpoint {
        Endpoint::Ax25 { port, dst, via, .. } => E::Ax25(v1::Ax25 {
            port: port.as_ref().map(ToString::to_string).unwrap_or_default(),
            destination: Some(address(*dst)),
            via: via.iter().copied().map(address).collect(),
        }),
        Endpoint::Netrom { dst, .. } => E::Netrom(v1::NetRom { destination: Some(address(*dst)) }),
        Endpoint::Rose { dst, called, .. } => {
            let digits = dst.to_string();
            let (dnic, number) = digits.split_at(4);
            E::Rose(v1::Rose {
                dnic: dnic.to_owned(),
                number: number.to_owned(),
                called: called.map(address),
            })
        }
    };
    v1::Endpoint { endpoint: Some(endpoint) }
}

fn protocol(endpoint: &Endpoint) -> transport::Protocol {
    match endpoint {
        Endpoint::Ax25 { .. } => transport::Protocol::Ax25,
        Endpoint::Netrom { .. } => transport::Protocol::Netrom,
        Endpoint::Rose { .. } => transport::Protocol::Rose,
    }
}

#[derive(Clone)]
pub struct Calls {
    client: v1::call_client::CallClient<Channel>,
}

pub struct Placed {
    pub source: callsign::Id,
    pub established: Established,
}

impl Calls {
    pub(super) fn new(channel: Channel) -> Self {
        Self { client: v1::call_client::CallClient::new(channel) }
    }

    pub async fn connect(&self, to: Endpoint) -> Result<Placed, Refused> {
        let (up, rx) = mpsc::channel(QUEUE);
        let first = v1::CallUp { message: Some(v1::call_up::Message::Endpoint(endpoint(&to))) };
        up.send(first).await.map_err(|_| Error::Malformed("call"))?;
        let mut client = self.client.clone();
        let mut down = client
            .connect(tokio_stream::wrappers::ReceiverStream::new(rx))
            .await
            .map_err(Error::from)?
            .into_inner();
        let source = match down.message().await.map_err(Error::from)? {
            Some(v1::CallDown { message: Some(v1::call_down::Message::Connected(connected)) }) => {
                station(connected.source)?
            }
            Some(v1::CallDown { message: Some(v1::call_down::Message::Ended(ended)) }) => {
                return Err(Refused::Ended(ended.reason()));
            }
            _ => return Err(Error::Malformed("call answer").into()),
        };
        let (near, far) = circuit::pair(CIRCUIT);
        let (sender, reader) = far.split();
        tokio::spawn(typed(reader, up));
        tokio::spawn(heard(down, sender));
        let port = match &to {
            Endpoint::Ax25 { port, .. } => port.clone(),
            Endpoint::Netrom { .. } | Endpoint::Rose { .. } => None,
        };
        let established = Established {
            id: transport::CircuitId(0),
            protocol: protocol(&to),
            port,
            circuit: near,
        };
        Ok(Placed { source, established })
    }
}

async fn typed(mut reader: Box<dyn circuit::Reader>, up: mpsc::Sender<v1::CallUp>) {
    while let Ok(Received::Data(data)) = reader.recv().await {
        let data = v1::CallUp { message: Some(v1::call_up::Message::Data(data.to_vec())) };
        if up.send(data).await.is_err() {
            return;
        }
    }
}

async fn heard(mut down: tonic::Streaming<v1::CallDown>, sender: circuit::Sender) {
    while let Some(Ok(message)) = down.next().await {
        match message.message {
            Some(v1::call_down::Message::Data(data)) => {
                if sender.send(Bytes::from(data)).await.is_err() {
                    return;
                }
            }
            Some(v1::call_down::Message::Ended(_)) | None => break,
            Some(v1::call_down::Message::Connected(_)) => {}
        }
    }
    sender.disconnect();
}
