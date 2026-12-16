// SPDX-License-Identifier: ISC

use crate::types::ax25::Frame;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use packet_api::v0 as v1;
use packet_api::v0::packet_server::{Packet, PacketServer};
use packet_api::v0::station_server::{Station, StationServer};
use tokio::sync::mpsc;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};
use tonic_types::{ErrorDetails, StatusExt};

use super::*;
use crate::types::station;

type Events<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn ax25(call: &str) -> v1::ax25::Address {
    station::Id::parse(call).unwrap().into()
}

fn observed_frame() -> Frame {
    use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};
    Frame {
        src: station::Id::parse("W1AW").expect("a station"),
        dst: station::Id::parse("APRS").expect("a station"),
        via: Vec::new(),
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: bytes::Bytes::from_static(b"hi"),
    }
}

fn ham(address: &str) -> v1::arngll::Address {
    crate::types::arngll::Address::parse(address).unwrap().into()
}

fn arngll_heard() -> v1::received::Protocol {
    v1::received::Protocol::Arngll(v1::arngll::Received {
        source: Some(ham("W1AW")),
        destination: Some(ham("N7LEM/1")),
        relay: Some(ham("VK2DOT")),
        direction: v1::arngll::Direction::FromRelay.into(),
        payload: b"hello".to_vec(),
    })
}

fn established() -> v1::Established {
    v1::Established {
        number: 7,
        protocol: Some(v1::established::Protocol::Ax25(v1::ax25::Established {
            remote: Some(ax25("W1AW")),
            local: Some(ax25("N7LEM")),
            via: Vec::new(),
            port: "vhf".into(),
            effective: None,
        })),
    }
}

fn event(event: v1::circuit_event::Event) -> Result<v1::CircuitEvent, Status> {
    Ok(v1::CircuitEvent { event: Some(event) })
}

fn refused(code: tonic::Code, reason: &str) -> Status {
    Status::with_error_details(
        code,
        reason,
        ErrorDetails::with_error_info(reason, "packet.v1", std::collections::HashMap::new()),
    )
}

#[derive(Default)]
pub struct Double {
    pub registrations: AtomicU64,
    pub outcome: Option<v1::circuit_event::Event>,
    pub forget_next_call: Mutex<bool>,
    pub stale: Mutex<bool>,
    pub station: Mutex<Configured>,
    pub monitor_refused: bool,
    pub called: Option<mpsc::UnboundedSender<&'static str>>,
    pub refuse_sends: bool,
}

impl Double {
    fn called(&self, what: &'static str) {
        if let Some(called) = &self.called {
            let _ = called.send(what);
        }
    }
}

#[derive(Default)]
pub struct Configured {
    generation: u64,
    identity: Option<v1::ConfigureRequest>,
    netrom: Vec<v1::netrom::Route>,
}

fn same_neighbour(a: &v1::netrom::Route, b: &v1::netrom::Route) -> bool {
    (&a.neighbour, &a.port) == (&b.neighbour, &b.port)
}

#[tonic::async_trait]
impl Packet for Double {
    type AttachStream = Events<v1::CircuitEvent>;
    type CallsStream = Events<v1::CallsEvent>;
    type DatagramStream = Events<v1::DatagramEvent>;
    type MonitorStream = Events<v1::MonitorEvent>;

    async fn register(
        &self,
        request: Request<v1::RegisterRequest>,
    ) -> Result<Response<v1::RegisterReply>, Status> {
        self.called("register");
        if request.into_inner().resume.is_some() && *self.stale.lock().unwrap() {
            *self.stale.lock().unwrap() = false;
            return Err(refused(tonic::Code::FailedPrecondition, "STALE_INSTANCE"));
        }
        let n = self.registrations.fetch_add(1, Ordering::Relaxed);
        Ok(Response::new(v1::RegisterReply {
            client: Some(v1::Client { descriptor: vec![1, n as u8] }),
            instance: vec![0; 16],
            ..Default::default()
        }))
    }

    async fn unregister(
        &self,
        _: Request<v1::UnregisterRequest>,
    ) -> Result<Response<v1::UnregisterReply>, Status> {
        self.called("unregister");
        Ok(Response::new(v1::UnregisterReply {}))
    }

    async fn connect(
        &self,
        _: Request<v1::ConnectRequest>,
    ) -> Result<Response<v1::ConnectReply>, Status> {
        self.called("connect");
        let mut forget = self.forget_next_call.lock().unwrap();
        if *forget {
            *forget = false;
            return Err(refused(tonic::Code::FailedPrecondition, "NOT_REGISTERED"));
        }
        Ok(Response::new(v1::ConnectReply {
            circuit: Some(v1::Circuit { descriptor: vec![2] }),
            number: 7,
        }))
    }

    async fn attach(
        &self,
        request: Request<Streaming<v1::AttachUp>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        self.called("attach");
        let mut up = request.into_inner();
        let (tx, rx) = mpsc::channel(8);
        let outcome = self.outcome.clone();
        tokio::spawn(async move {
            let _first = up.next().await;
            let _ = tx
                .send(event(v1::circuit_event::Event::Attached(v1::Attached {
                    state: v1::State::Connecting.into(),
                    established: None,
                    accepted: 0,
                })))
                .await;
            if let Some(outcome) = outcome {
                let _ = tx.send(event(outcome)).await;
                tx.closed().await;
                return;
            }
            let _ = tx.send(event(v1::circuit_event::Event::Established(established()))).await;
            while let Some(Ok(message)) = up.next().await {
                match message.message {
                    Some(v1::attach_up::Message::Data(data)) => {
                        let _ = tx.send(event(v1::circuit_event::Event::Data(data))).await;
                    }
                    Some(v1::attach_up::Message::Disconnect(_)) => {
                        let closed = v1::Closed {
                            cause: Some(v1::closed::Cause::Ax25(v1::ax25::Closed {
                                reason: v1::ax25::closed::Reason::Shutdown.into(),
                            })),
                        };
                        let _ = tx.send(event(v1::circuit_event::Event::Closed(closed))).await;
                        return;
                    }
                    _ => {}
                }
            }
        });
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx))))
    }

    async fn set_options(
        &self,
        _: Request<v1::SetOptionsRequest>,
    ) -> Result<Response<v1::SetOptionsReply>, Status> {
        self.called("set_options");
        Err(Status::unimplemented(""))
    }

    async fn disconnect(
        &self,
        _: Request<v1::DisconnectRequest>,
    ) -> Result<Response<v1::DisconnectReply>, Status> {
        self.called("disconnect");
        Ok(Response::new(v1::DisconnectReply { found: None }))
    }

    async fn abort(
        &self,
        _: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        self.called("abort");
        Ok(Response::new(v1::AbortReply { found: None }))
    }

    async fn listen(
        &self,
        _: Request<v1::ListenRequest>,
    ) -> Result<Response<v1::ListenReply>, Status> {
        self.called("listen");
        Ok(Response::new(v1::ListenReply {
            listener: Some(v1::Listener { descriptor: vec![3] }),
            ..Default::default()
        }))
    }

    async fn calls(
        &self,
        _: Request<v1::CallsRequest>,
    ) -> Result<Response<Self::CallsStream>, Status> {
        self.called("calls");
        let held = v1::Held {
            circuit: Some(v1::Circuit { descriptor: vec![4] }),
            number: 9,
            caller: Some(v1::Caller {
                protocol: Some(v1::caller::Protocol::Ax25(v1::ax25::Caller {
                    remote: Some(ax25("W1AW")),
                    local: Some(ax25("N7LEM")),
                    via: Vec::new(),
                    port: "vhf".into(),
                    version: v1::ax25::Version::Version20.into(),
                    on_layer3_link: false,
                })),
            }),
        };
        let first = tokio_stream::once(Ok(v1::CallsEvent {
            event: Some(v1::calls_event::Event::Held(held)),
        }));
        Ok(Response::new(Box::pin(first.chain(tokio_stream::pending()))))
    }

    async fn accept(
        &self,
        _: Request<v1::AcceptRequest>,
    ) -> Result<Response<v1::AcceptReply>, Status> {
        self.called("accept");
        Ok(Response::new(v1::AcceptReply { established: Some(established()) }))
    }

    async fn refuse(
        &self,
        _: Request<v1::RefuseRequest>,
    ) -> Result<Response<v1::RefuseReply>, Status> {
        self.called("refuse");
        Ok(Response::new(v1::RefuseReply {}))
    }

    async fn bind(&self, _: Request<v1::BindRequest>) -> Result<Response<v1::BindReply>, Status> {
        self.called("bind");
        Ok(Response::new(v1::BindReply { bind: Some(v1::Bind { descriptor: vec![5] }), number: 1 }))
    }

    async fn datagram(
        &self,
        request: Request<Streaming<v1::DatagramUp>>,
    ) -> Result<Response<Self::DatagramStream>, Status> {
        self.called("datagram");
        let mut up = request.into_inner();
        let (tx, rx) = mpsc::channel(8);
        let refuse_sends = self.refuse_sends;
        tokio::spawn(async move {
            let open = up.next().await;
            let arngll = matches!(
                open,
                Some(Ok(v1::DatagramUp {
                    message: Some(v1::datagram_up::Message::Open(v1::DatagramOpen {
                        filter: Some(v1::datagram_open::Filter::Arngll(_)),
                        ..
                    })),
                }))
            );
            let heard = v1::Received {
                at: None,
                protocol: Some(if arngll {
                    arngll_heard()
                } else {
                    v1::received::Protocol::Ax25(v1::ax25::UiFrame {
                        source: Some(ax25("W1AW")),
                        destination: Some(ax25("APRS")),
                        via: vec![v1::ax25::Digipeater {
                            address: Some(ax25("WIDE2")),
                            repeated: true,
                        }],
                        pid: 0xF0,
                        command: true,
                        poll: false,
                        info: b"!hi".to_vec(),
                    })
                }),
            };
            let _ = tx
                .send(Ok(v1::DatagramEvent {
                    event: Some(v1::datagram_event::Event::Received(heard)),
                }))
                .await;
            while let Some(Ok(message)) = up.next().await {
                if let Some(v1::datagram_up::Message::Send(send)) = message.message {
                    if refuse_sends {
                        let _ = tx.send(Err(Status::invalid_argument("no route to W1AW"))).await;
                        return;
                    }
                    let protocol = Some(if arngll {
                        v1::sent::Protocol::Arngll(v1::arngll::Sent {
                            acknowledged: true,
                            tries: 2,
                        })
                    } else {
                        v1::sent::Protocol::Ax25(v1::ax25::Sent {})
                    });
                    let sent = v1::Sent { sequence: send.sequence, protocol };
                    let _ = tx
                        .send(Ok(v1::DatagramEvent {
                            event: Some(v1::datagram_event::Event::Sent(sent)),
                        }))
                        .await;
                }
            }
        });
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx))))
    }

    async fn close(
        &self,
        _: Request<v1::CloseRequest>,
    ) -> Result<Response<v1::CloseReply>, Status> {
        self.called("close");
        Ok(Response::new(v1::CloseReply { found: None }))
    }

    async fn monitor(
        &self,
        _: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        self.called("monitor");
        if self.monitor_refused {
            return Err(Status::unimplemented("monitor"));
        }
        let seen = v1::Observed {
            port: "vhf".into(),
            at: Some(prost_types::Timestamp::default()),
            direction: v1::Direction::Received.into(),
            raw: Vec::new(),
            frame: Some(v1::observed::Frame::Ax25(v1::ax25::Frame::from(&observed_frame()))),
            layer3: None,
        };
        let first = tokio_stream::once(Ok(v1::MonitorEvent {
            event: Some(v1::monitor_event::Event::Observed(Box::new(seen))),
        }));
        Ok(Response::new(Box::pin(first.chain(tokio_stream::pending()))))
    }
}

#[tonic::async_trait]
impl Station for Double {
    async fn configure(
        &self,
        request: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        let mut identity = request.into_inner();
        let mut station = self.station.lock().unwrap();
        if identity.expected_generation.take().is_some_and(|g| g != station.generation) {
            return Err(refused(tonic::Code::Aborted, "CONFIGURATION_CHANGED"));
        }
        station.generation += 1;
        station.identity = Some(identity.clone());
        Ok(Response::new(v1::ConfigureReply {
            generation: station.generation,
            identity: Some(identity),
        }))
    }

    async fn configuration(
        &self,
        _: Request<v1::ConfigurationRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        let station = self.station.lock().unwrap();
        Ok(Response::new(v1::ConfigureReply {
            generation: station.generation,
            identity: station.identity.clone(),
        }))
    }

    async fn route_add(
        &self,
        request: Request<v1::RouteAddRequest>,
    ) -> Result<Response<v1::RouteAddReply>, Status> {
        let Some(v1::route_add_request::Protocol::Netrom(route)) = request.into_inner().protocol
        else {
            return Err(Status::unimplemented(""));
        };
        let mut station = self.station.lock().unwrap();
        station.netrom.retain(|r| !same_neighbour(r, &route));
        station.netrom.push(route);
        Ok(Response::new(v1::RouteAddReply {}))
    }

    async fn route_remove(
        &self,
        request: Request<v1::RouteRemoveRequest>,
    ) -> Result<Response<v1::RouteRemoveReply>, Status> {
        let Some(v1::route_remove_request::Protocol::Netrom(route)) = request.into_inner().protocol
        else {
            return Err(Status::unimplemented(""));
        };
        let mut station = self.station.lock().unwrap();
        let before = station.netrom.len();
        station.netrom.retain(|r| !same_neighbour(r, &route));
        if station.netrom.len() == before {
            return Err(refused(tonic::Code::NotFound, "ROUTE_NOT_FOUND"));
        }
        Ok(Response::new(v1::RouteRemoveReply {}))
    }

    async fn route_stat(
        &self,
        _: Request<v1::RouteStatRequest>,
    ) -> Result<Response<v1::RouteStatReply>, Status> {
        let station = self.station.lock().unwrap();
        Ok(Response::new(v1::RouteStatReply {
            destinations: Vec::new(),
            neighbours: station
                .netrom
                .iter()
                .map(|r| v1::netrom::Neighbour {
                    node: r.neighbour.clone(),
                    port: r.port.clone(),
                    quality: r.quality,
                    locked: true,
                    inp3: r.inp3,
                })
                .collect(),
            rose: Vec::new(),
        }))
    }

    async fn info(&self, _: Request<v1::InfoRequest>) -> Result<Response<v1::InfoReply>, Status> {
        Ok(Response::new(v1::InfoReply::default()))
    }

    async fn ports(
        &self,
        _: Request<v1::PortsRequest>,
    ) -> Result<Response<v1::PortsReply>, Status> {
        Ok(Response::new(v1::PortsReply {
            ports: vec![v1::Port { name: "vhf".into() }, v1::Port { name: "not a name".into() }],
        }))
    }

    async fn objects(
        &self,
        _: Request<v1::ObjectsRequest>,
    ) -> Result<Response<v1::ObjectsReply>, Status> {
        Ok(Response::new(v1::ObjectsReply::default()))
    }
}

pub async fn serve_at(double: Double) -> crate::dial::Address {
    serve_on(double, tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap())
}

pub fn serve_on(double: Double, listener: tokio::net::TcpListener) -> crate::dial::Address {
    let double = Arc::new(double);
    let address = listener.local_addr().unwrap().into();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(PacketServer::from_arc(double.clone()))
            .add_service(StationServer::from_arc(double))
            .serve_with_incoming(incoming),
    );
    address
}

pub async fn serve(double: Double) -> Channel {
    crate::dial::dial_lazy(&serve_at(double).await)
}
