// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use station_api::v1;
use tokio::sync::mpsc;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};

use super::Caller;
use stationd::table::Table;
use urf::circuit;
use urf::packetd::{Protocol as Packetd, ProtocolError};
use urf::session::Established;
use urf::station::sessions::Placed;
use urf::transport::Protocol;
use urf::transport::{Address, Endpoint, Port};
use urf::types::circuit::{Close, Reason, Received};
use urf::types::{port, rose, station};

const QUEUE: usize = 8;

#[derive(Clone)]
pub(crate) struct Calls {
    packetd: Option<Arc<Packetd>>,
    own: Arc<BTreeSet<station::Id>>,
}

impl Calls {
    pub(crate) fn new(packetd: Option<Arc<Packetd>>, own: BTreeSet<station::Id>) -> Self {
        Self { packetd, own: Arc::new(own) }
    }

    pub(crate) fn permitted(&self, caller: &Caller) -> Result<Placing, Refused> {
        if !caller.may_transmit {
            return Err(Refused::NotProved(caller.id));
        }
        let src = source(caller);
        if self.own.contains(&src) {
            return Err(Refused::OwnCallsign(src));
        }
        let packetd = self.packetd.clone().ok_or(Refused::NoPacketd)?;
        Ok(Placing { src, packetd })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refused {
    #[error("{0} has not proved they may transmit")]
    NotProved(station::Id),
    #[error("{0} is the station's own callsign")]
    OwnCallsign(station::Id),
    #[error("no packetd")]
    NoPacketd,
}

impl From<Refused> for Status {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::NotProved(_) | Refused::OwnCallsign(_) => {
                Status::permission_denied(refused.to_string())
            }
            Refused::NoPacketd => Status::failed_precondition(refused.to_string()),
        }
    }
}

pub(crate) struct Placing {
    src: station::Id,
    packetd: Arc<Packetd>,
}

impl Placing {
    pub(crate) fn src(&self) -> station::Id {
        self.src
    }

    pub(crate) fn ports(&self) -> BTreeMap<port::Num, Port> {
        self.packetd.ports()
    }

    pub(crate) async fn connect(&self, endpoint: Endpoint) -> Result<Established, ProtocolError> {
        self.packetd.connect(endpoint).await
    }
}

pub(crate) fn source(caller: &Caller) -> station::Id {
    caller.id.with_ssid(caller.id.ssid().flipped())
}

fn address(address: Option<v1::Address>, field: &str) -> Result<station::Id, Status> {
    let address = address.ok_or_else(|| Status::invalid_argument(format!("{field} is unset")))?;
    let text = match address.ssid {
        0 => address.callsign,
        ssid => format!("{}-{ssid}", address.callsign),
    };
    station::Id::parse(&text)
        .map_err(|e| Status::invalid_argument(format!("{field} {text:?}: {e}")))
}

fn endpoint(endpoint: v1::Endpoint, src: station::Id) -> Result<Endpoint, Status> {
    use v1::endpoint::Endpoint as E;
    match endpoint.endpoint {
        Some(E::Netrom(netrom)) => {
            Ok(Endpoint::Netrom { dst: address(netrom.destination, "destination")?, user: src })
        }
        Some(E::Ax25(ax25)) => {
            let port = (!ax25.port.is_empty())
                .then(|| urf::types::port::Name::parse(&ax25.port))
                .transpose()
                .map_err(|e| Status::invalid_argument(format!("port {:?}: {e}", ax25.port)))?;
            let via = ax25
                .via
                .into_iter()
                .map(|via| address(Some(via), "via"))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Endpoint::Ax25 { port, dst: address(ax25.destination, "destination")?, via, src })
        }
        Some(E::Rose(call)) => {
            let text = format!("{}{}", call.dnic, call.number);
            let dst = rose::Address::parse(&text)
                .map_err(|e| Status::invalid_argument(format!("address {text:?}: {e}")))?;
            let called = call.called.map(|called| address(Some(called), "called")).transpose()?;
            Ok(Endpoint::Rose { dst, user: src, called })
        }
        None => Err(Status::invalid_argument("endpoint is unset")),
    }
}

fn wire(id: station::Id) -> v1::Address {
    v1::Address { callsign: id.callsign().to_string(), ssid: u32::from(u8::from(id.ssid())) }
}

fn ended(reason: v1::ended::Reason) -> v1::CallDown {
    v1::CallDown {
        message: Some(v1::call_down::Message::Ended(v1::Ended { reason: reason.into() })),
    }
}

fn reason(close: &Close) -> v1::ended::Reason {
    match close.reason {
        Reason::Normal | Reason::Cleared { cause: 0, .. } => v1::ended::Reason::Disconnected,
        Reason::RemoteBusy => v1::ended::Reason::Busy,
        Reason::Timeout => v1::ended::Reason::NoAnswer,
        Reason::LinkFailure
        | Reason::DaemonShutdown
        | Reason::DaemonFailure
        | Reason::Cleared { .. } => v1::ended::Reason::Failed,
    }
}

fn unreached(why: &ProtocolError) -> v1::ended::Reason {
    use urf::packet::{ConnectFailed, Local, failed};
    let ProtocolError::NotEstablished(urf::packet::NotEstablished::Failed(connect)) = why else {
        return v1::ended::Reason::Failed;
    };
    match connect {
        ConnectFailed::Ax25(failed::Ax25::Refused)
        | ConnectFailed::Netrom(failed::Netrom::Refused) => v1::ended::Reason::Busy,
        ConnectFailed::Ax25(failed::Ax25::TimedOut)
        | ConnectFailed::Netrom(failed::Netrom::TimedOut) => v1::ended::Reason::NoAnswer,
        ConnectFailed::Local(Local::NoRoute) => v1::ended::Reason::NoRoute,
        ConnectFailed::Ax25(failed::Ax25::FrameReject)
        | ConnectFailed::Local(_)
        | ConnectFailed::Cleared { .. } => v1::ended::Reason::Failed,
    }
}

pub(super) struct Call {
    pub(super) calls: Calls,
    pub(super) caller: Caller,
    pub(super) placed: Option<(Table, u64)>,
}

fn called(endpoint: &Endpoint) -> (Protocol, Address) {
    match endpoint {
        Endpoint::Ax25 { dst, .. } => (Protocol::Ax25, Address::Station(*dst)),
        Endpoint::Netrom { dst, .. } => (Protocol::Netrom, Address::Station(*dst)),
        Endpoint::Rose { dst, .. } => (Protocol::Rose, Address::X121(*dst)),
    }
}

type Down = Pin<Box<dyn Stream<Item = Result<v1::CallDown, Status>> + Send>>;

#[tonic::async_trait]
impl v1::call_server::Call for Call {
    type ConnectStream = Down;

    async fn connect(
        &self,
        request: Request<Streaming<v1::CallUp>>,
    ) -> Result<Response<Down>, Status> {
        let mut up = request.into_inner();
        let Some(v1::CallUp { message: Some(v1::call_up::Message::Endpoint(first)) }) =
            up.message().await?
        else {
            return Err(Status::failed_precondition("a call names its endpoint first"));
        };
        let placing = self.calls.permitted(&self.caller)?;
        let src = placing.src();
        let endpoint = endpoint(first, src)?;
        log::info!("{} calls {endpoint} as {src}", self.caller.id);
        let (down, from_call) = mpsc::channel(QUEUE);
        let (protocol, called) = called(&endpoint);
        let established = match placing.connect(endpoint).await {
            Ok(established) => established,
            Err(e) => {
                log::info!("{}'s call failed: {e}", self.caller.id);
                let _ = down.send(Ok(ended(unreached(&e)))).await;
                return Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(
                    from_call,
                ))));
            }
        };
        let connected = v1::CallDown {
            message: Some(v1::call_down::Message::Connected(v1::Connected {
                source: Some(wire(src)),
            })),
        };
        let _ = down.send(Ok(connected)).await;
        let Established { circuit, port, .. } = established;
        let recorded = match &self.placed {
            Some((table, number)) => table
                .placed(*number, Placed { protocol, called, port })
                .await
                .map(|token| (table.clone(), *number, token)),
            None => None,
        };
        let (sender, reader) = circuit.split();
        tokio::spawn(typed(up, sender));
        tokio::spawn(async move {
            heard(reader, down).await;
            if let Some((table, number, token)) = recorded {
                table.call_ended(number, token);
            }
        });
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(from_call))))
    }
}

async fn typed(mut up: Streaming<v1::CallUp>, sender: circuit::Sender) {
    while let Some(Ok(message)) = up.next().await {
        if let Some(v1::call_up::Message::Data(data)) = message.message
            && sender.send(Bytes::from(data)).await.is_err()
        {
            return;
        }
    }
    sender.disconnect();
}

async fn heard(
    mut reader: Box<dyn circuit::Reader>,
    down: mpsc::Sender<Result<v1::CallDown, Status>>,
) {
    loop {
        let next = match reader.recv().await {
            Ok(Received::Data(data)) => {
                v1::CallDown { message: Some(v1::call_down::Message::Data(data.to_vec())) }
            }
            Ok(Received::Terminal(_) | Received::Reset(_) | Received::Lost(_)) => continue,
            Ok(Received::Closed(close)) => {
                let _ = down.send(Ok(ended(reason(&close)))).await;
                return;
            }
            Err(_) => {
                let _ = down.send(Ok(ended(v1::ended::Reason::Disconnected))).await;
                return;
            }
        };
        if down.send(Ok(next)).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
