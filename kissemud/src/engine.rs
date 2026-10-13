// SPDX-License-Identifier: ISC

//! The engine, spoken to directly over its session interface: a TNC
//! places a call with `Connect`, and answers one with `Listen` and
//! `Accept`.  Nothing else of the interface is needed.

use std::fmt;
use std::num::NonZeroU16;

use packet_api::packet_client::PacketClient;
use packet_api::{
    Ax25Endpoint, Endpoint, FromEngine, Inbound, Outbound, Station, endpoint, from_engine, inbound,
    outbound,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Channel;
use urf::types::station;

use crate::path::Path;

/// How much a circuit holds in either direction before it waits.
const QUEUE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paclen(NonZeroU16);

impl Paclen {
    const MAX: u16 = 256;

    pub(crate) fn get(self) -> usize {
        usize::from(self.0.get())
    }
}

impl Default for Paclen {
    fn default() -> Self {
        Self(NonZeroU16::new(236).unwrap())
    }
}

impl TryFrom<&str> for Paclen {
    type Error = ();

    fn try_from(text: &str) -> Result<Self, ()> {
        match text.parse::<u16>() {
            Ok(0) => Ok(Self(NonZeroU16::new(Self::MAX).unwrap())),
            Ok(n) if n < Self::MAX => Ok(Self(NonZeroU16::new(n).unwrap())),
            _ => Err(()),
        }
    }
}

impl fmt::Display for Paclen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.get() == Self::MAX { f.write_str("0") } else { self.0.fmt(f) }
    }
}

impl From<Paclen> for u32 {
    fn from(paclen: Paclen) -> Self {
        u32::from(paclen.0.get())
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("the engine refused: {0}")]
    Refused(String),
    #[error("the call failed: {0}")]
    Failed(String),
    #[error("the far end is busy: {0}")]
    Busy(String),
    #[error("the engine closed the stream without answering")]
    Unanswered,
}

/// A client of the engine at `address`: `unix:/path`, or the URL of
/// its TCP listener.
pub(crate) async fn dial(address: &str) -> Result<PacketClient<Channel>, tonic::transport::Error> {
    let channel = urf::dial::dial(address).await?;
    Ok(PacketClient::new(channel))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Outstanding {
    pub(crate) unsent: u32,
    pub(crate) unacked: u32,
    pub(crate) tries: u32,
}

/// What a circuit says, once it is up.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Data(Vec<u8>),
    Outstanding(Outstanding),
    Reset(String),
    Lost(String),
    Closed(String),
}

/// A circuit's sending half: what the TNC types goes up it, and a
/// disconnect ends it.  A placed call and a taken one send different
/// messages for the same things.
pub(crate) enum Uplink {
    Placed(mpsc::Sender<Outbound>),
    Taken(mpsc::Sender<Inbound>),
}

impl Uplink {
    pub(crate) async fn send(&self, data: Vec<u8>) {
        let _ = match self {
            Self::Placed(up) => {
                up.send(Outbound { message: Some(outbound::Message::Data(data)) }).await.is_ok()
            }
            Self::Taken(up) => {
                up.send(Inbound { message: Some(inbound::Message::Data(data)) }).await.is_ok()
            }
        };
    }

    pub(crate) async fn disconnect(&self) {
        let _ = match self {
            Self::Placed(up) => up
                .send(Outbound {
                    message: Some(outbound::Message::Disconnect(packet_api::Disconnect {})),
                })
                .await
                .is_ok(),
            Self::Taken(up) => up
                .send(Inbound {
                    message: Some(inbound::Message::Disconnect(packet_api::Disconnect {})),
                })
                .await
                .is_ok(),
        };
    }
}

/// A circuit that is up: the far end, the way up, and the events
/// coming down.
pub(crate) struct Circuit {
    pub(crate) remote: station::Id,
    pub(crate) up: Uplink,
    pub(crate) events: ReceiverStream<Event>,
}

/// Place a call from `from` along `path` over AX.25, on `port`.
pub(crate) async fn call(
    client: &mut PacketClient<Channel>,
    port: &str,
    from: &station::Id,
    path: &Path,
    paclen: Option<Paclen>,
) -> Result<Circuit, Error> {
    let (to_engine, from_us) = mpsc::channel(QUEUE);
    let endpoint = ax25_endpoint(port, from, path, paclen);
    to_engine
        .send(Outbound { message: Some(outbound::Message::Endpoint(endpoint)) })
        .await
        .map_err(|_| Error::Unanswered)?;
    let stream = client.dial(ReceiverStream::new(from_us)).await?.into_inner();
    established(stream, Uplink::Placed(to_engine)).await
}

/// Listen for calls to `id` over AX.25 on `port`.
pub(crate) async fn listen(
    client: &mut PacketClient<Channel>,
    port: &str,
    id: &station::Id,
) -> Result<u64, Error> {
    let reply = client
        .listen(packet_api::ListenRequest {
            listen: Some(packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
                station: Some(wire(id)),
                ports: vec![port.to_owned()],
            })),
            backlog: None,
        })
        .await?;
    Ok(reply.into_inner().listener)
}

pub(crate) async fn close_listener(client: &mut PacketClient<Channel>, listener: u64) {
    let _ = client.hangup(packet_api::CloseRequest { listener }).await;
}

/// Take the next call waiting at `listener`, which waits for one.
pub(crate) async fn accept(
    client: &mut PacketClient<Channel>,
    listener: u64,
    paclen: Option<Paclen>,
) -> Result<Circuit, Error> {
    let (to_engine, from_us) = mpsc::channel(QUEUE);
    to_engine.send(take(listener, paclen)).await.map_err(|_| Error::Unanswered)?;
    let stream = client.accept(ReceiverStream::new(from_us)).await?.into_inner();
    established(stream, Uplink::Taken(to_engine)).await
}

pub(crate) async fn send_ui(
    client: &mut PacketClient<Channel>,
    port: &str,
    src: &station::Id,
    path: &Path,
    data: &[u8],
) -> Result<(), Error> {
    client
        .send_msg(packet_api::SendMsgRequest {
            port: port.to_owned(),
            addressing: Some(packet_api::send_msg_request::Addressing::Ax25(
                packet_api::Ax25Datagram {
                    src: Some(wire(src)),
                    dst: Some(wire(&path.dst)),
                    via: path.via.iter().map(wire).collect(),
                    pid: None,
                },
            )),
            payload: data.to_vec(),
            ack: None,
        })
        .await?;
    Ok(())
}

pub(crate) async fn monitor(
    client: &mut PacketClient<Channel>,
    port: &str,
) -> Result<tonic::Streaming<packet_api::Event>, Error> {
    let request = packet_api::MonitorRequest {
        heard: false,
        frames: true,
        ports: vec![port.to_owned()],
        protocols: Vec::new(),
        stations: Vec::new(),
    };
    Ok(client.monitor(request).await?.into_inner())
}

/// The first message on a circuit's stream says whether there is a
/// circuit; after it, a task turns the rest into events.
async fn established(
    mut stream: tonic::Streaming<FromEngine>,
    up: Uplink,
) -> Result<Circuit, Error> {
    let remote = match stream.message().await?.and_then(|m| m.message) {
        Some(from_engine::Message::Established(e)) => match e.remote.and_then(|a| a.address) {
            Some(packet_api::address::Address::Station(station)) => {
                station::Id::try_from(&station)?
            }
            other => {
                return Err(Error::Failed(format!("the far end is not a station: {other:?}")));
            }
        },
        Some(from_engine::Message::Failed(f)) => {
            let reason = packet_api::FailureReason::try_from(f.reason);
            let said = reason
                .map_or_else(|_| format!("reason {}", f.reason), |r| r.as_str_name().to_owned());
            let said = format!("{said} {}", f.detail).trim().to_owned();
            return Err(match reason {
                Ok(packet_api::FailureReason::Busy | packet_api::FailureReason::Refused) => {
                    Error::Busy(said)
                }
                _ => Error::Failed(said),
            });
        }
        Some(other) => return Err(Error::Failed(format!("the engine said {other:?} first"))),
        None => return Err(Error::Unanswered),
    };
    let (events_tx, events) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        loop {
            let Some(event) = event_of(stream.message().await) else {
                continue;
            };
            let over = matches!(event, Event::Closed(_));
            if events_tx.send(event).await.is_err() || over {
                break;
            }
        }
    });
    Ok(Circuit { remote, up, events: ReceiverStream::new(events) })
}

fn event_of(message: Result<Option<FromEngine>, tonic::Status>) -> Option<Event> {
    match message {
        Ok(Some(FromEngine { message: Some(message) })) => event_said(message),
        Ok(Some(_)) => None,
        Ok(None) => Some(Event::Closed("the engine ended the stream".into())),
        Err(e) => Some(Event::Closed(format!("the stream broke: {e}"))),
    }
}

fn event_said(message: from_engine::Message) -> Option<Event> {
    Some(match message {
        from_engine::Message::Data(data) => Event::Data(data),
        from_engine::Message::Reset(r) => Event::Reset(r.detail),
        from_engine::Message::Outstanding(o) => {
            Event::Outstanding(Outstanding { unsent: o.unsent, unacked: o.unacked, tries: o.tries })
        }
        from_engine::Message::Close(c) => {
            let reason = packet_api::CloseReason::try_from(c.reason)
                .map_or_else(|_| format!("reason {}", c.reason), |r| r.as_str_name().to_owned());
            Event::Closed(format!("{reason} {}", c.detail).trim().to_owned())
        }
        from_engine::Message::Loss(l) => {
            let reason = packet_api::LossReason::try_from(l.reason)
                .map_or_else(|_| format!("reason {}", l.reason), |r| r.as_str_name().to_owned());
            Event::Lost(format!("{reason} {}", l.detail).trim().to_owned())
        }
        from_engine::Message::Established(_)
        | from_engine::Message::Failed(_)
        | from_engine::Message::LocalEcho(_) => return None,
    })
}

fn wire(id: &station::Id) -> Station {
    Station::from(id)
}

fn ax25_endpoint(port: &str, from: &station::Id, path: &Path, paclen: Option<Paclen>) -> Endpoint {
    Endpoint {
        endpoint: Some(endpoint::Endpoint::Ax25(Ax25Endpoint {
            dst: Some(wire(&path.dst)),
            src: Some(wire(from)),
            via: path.via.iter().map(wire).collect(),
            port: Some(port.to_owned()),
            paclen: paclen.map(u32::from),
            report_outstanding: true,
        })),
    }
}

fn take(listener: u64, paclen: Option<Paclen>) -> Inbound {
    Inbound {
        message: Some(inbound::Message::Take(packet_api::Take {
            listener,
            paclen: paclen.map(u32::from),
            report_outstanding: true,
        })),
    }
}

impl From<urf::types::station::WireError> for Error {
    fn from(e: urf::types::station::WireError) -> Self {
        Self::Failed(e.to_string())
    }
}

impl From<tonic::Status> for Error {
    fn from(status: tonic::Status) -> Self {
        Self::Refused(status.message().to_owned())
    }
}

impl fmt::Debug for Uplink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Placed(_) => "a placed call",
            Self::Taken(_) => "a taken call",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_names_its_port_and_the_paclen_the_engine_cuts_its_i_frames_to() {
        let id = |s| station::Id::try_from(s).unwrap();
        let path = Path { dst: id("W1AW"), via: vec![id("RELAY")] };
        let paclen = Paclen::try_from("128").unwrap();
        assert_eq!(
            ax25_endpoint("vhf", &id("N7LEM-7"), &path, Some(paclen)),
            Endpoint {
                endpoint: Some(endpoint::Endpoint::Ax25(Ax25Endpoint {
                    dst: Some(wire(&id("W1AW"))),
                    src: Some(wire(&id("N7LEM-7"))),
                    via: vec![wire(&id("RELAY"))],
                    port: Some("vhf".into()),
                    paclen: Some(128),
                    report_outstanding: true,
                })),
            }
        );
        assert_eq!(
            take(7, Some(paclen)),
            Inbound {
                message: Some(inbound::Message::Take(packet_api::Take {
                    listener: 7,
                    paclen: Some(128),
                    report_outstanding: true,
                }))
            }
        );
        assert_eq!(
            take(7, None),
            Inbound {
                message: Some(inbound::Message::Take(packet_api::Take {
                    listener: 7,
                    paclen: None,
                    report_outstanding: true,
                }))
            }
        );
    }

    #[test]
    fn the_frames_a_circuit_has_outstanding_are_an_event() {
        let counts = packet_api::Outstanding { unsent: 2, unacked: 3, tries: 1 };
        assert_eq!(
            event_of(Ok(Some(FromEngine {
                message: Some(from_engine::Message::Outstanding(counts))
            }))),
            Some(Event::Outstanding(Outstanding { unsent: 2, unacked: 3, tries: 1 }))
        );
    }

    #[test]
    fn data_the_engine_lost_is_an_event() {
        let loss = packet_api::Loss {
            reason: packet_api::LossReason::Reassembly.into(),
            detail: "segments that do not make a whole".into(),
        };
        assert_eq!(
            event_of(Ok(Some(FromEngine { message: Some(from_engine::Message::Loss(loss)) }))),
            Some(Event::Lost("LOSS_REASON_REASSEMBLY segments that do not make a whole".into()))
        );
        let bare = packet_api::Loss { reason: 99, detail: String::new() };
        assert_eq!(
            event_of(Ok(Some(FromEngine { message: Some(from_engine::Message::Loss(bare)) }))),
            Some(Event::Lost("reason 99".into()))
        );
    }

    #[test]
    fn a_circuit_says_its_data_its_resets_and_its_close() {
        let said = |message| event_of(Ok(Some(FromEngine { message: Some(message) })));
        assert_eq!(
            said(from_engine::Message::Data(b"hi\r".to_vec())),
            Some(Event::Data(b"hi\r".to_vec()))
        );
        assert_eq!(
            said(from_engine::Message::Reset(packet_api::Reset {
                reason: 1,
                detail: "SABM".into()
            })),
            Some(Event::Reset("SABM".into()))
        );
        assert_eq!(
            said(from_engine::Message::Close(packet_api::Close {
                reason: 1,
                detail: String::new()
            })),
            Some(Event::Closed("CLOSE_REASON_NORMAL".into()))
        );
        assert_eq!(event_of(Ok(None)), Some(Event::Closed("the engine ended the stream".into())));
        assert_eq!(event_of(Ok(Some(FromEngine { message: None }))), None);
    }
}
