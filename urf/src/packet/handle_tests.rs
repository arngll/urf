// SPDX-License-Identifier: ISC

use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use packet_api::v1;
use packet_api::v1::packet_server::{Packet, PacketServer};
use packet_api::v1::station_server::{Station, StationServer};
use tokio::sync::mpsc;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};
use tonic_types::{ErrorDetails, StatusExt};

use bytes::Bytes;

use super::*;

type Events<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn ax25(call: &str) -> v1::ax25::Address {
    station::Id::parse(call).unwrap().into()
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
struct Double {
    registrations: AtomicU64,
    refuse_connect: bool,
    forget_next_call: Mutex<bool>,
    stale: Mutex<bool>,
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
        Ok(Response::new(v1::UnregisterReply {}))
    }

    async fn connect(
        &self,
        _: Request<v1::ConnectRequest>,
    ) -> Result<Response<v1::ConnectReply>, Status> {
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
        let mut up = request.into_inner();
        let (tx, rx) = mpsc::channel(8);
        let refuse = self.refuse_connect;
        tokio::spawn(async move {
            let _first = up.next().await;
            let _ = tx
                .send(event(v1::circuit_event::Event::Attached(v1::Attached {
                    state: v1::State::Connecting.into(),
                    established: None,
                    accepted: 0,
                })))
                .await;
            if refuse {
                let failed = v1::ConnectFailed {
                    cause: Some(v1::connect_failed::Cause::Ax25(v1::ax25::ConnectFailed {
                        reason: v1::ax25::connect_failed::Reason::Refused.into(),
                    })),
                };
                let _ = tx.send(event(v1::circuit_event::Event::ConnectFailed(failed))).await;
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
        Err(Status::unimplemented(""))
    }

    async fn disconnect(
        &self,
        _: Request<v1::DisconnectRequest>,
    ) -> Result<Response<v1::DisconnectReply>, Status> {
        Ok(Response::new(v1::DisconnectReply { found: None }))
    }

    async fn abort(
        &self,
        _: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        Ok(Response::new(v1::AbortReply { found: None }))
    }

    async fn listen(
        &self,
        _: Request<v1::ListenRequest>,
    ) -> Result<Response<v1::ListenReply>, Status> {
        Ok(Response::new(v1::ListenReply {
            listener: Some(v1::Listener { descriptor: vec![3] }),
            ..Default::default()
        }))
    }

    async fn calls(
        &self,
        _: Request<v1::CallsRequest>,
    ) -> Result<Response<Self::CallsStream>, Status> {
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
        Ok(Response::new(v1::AcceptReply { established: Some(established()) }))
    }

    async fn refuse(
        &self,
        _: Request<v1::RefuseRequest>,
    ) -> Result<Response<v1::RefuseReply>, Status> {
        Ok(Response::new(v1::RefuseReply {}))
    }

    async fn bind(&self, _: Request<v1::BindRequest>) -> Result<Response<v1::BindReply>, Status> {
        Ok(Response::new(v1::BindReply { bind: Some(v1::Bind { descriptor: vec![5] }), number: 1 }))
    }

    async fn datagram(
        &self,
        request: Request<Streaming<v1::DatagramUp>>,
    ) -> Result<Response<Self::DatagramStream>, Status> {
        let mut up = request.into_inner();
        let (tx, rx) = mpsc::channel(8);
        tokio::spawn(async move {
            let _open = up.next().await;
            let heard = v1::Received {
                at: None,
                protocol: Some(v1::received::Protocol::Ax25(v1::ax25::UiFrame {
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
                })),
            };
            let _ = tx
                .send(Ok(v1::DatagramEvent {
                    event: Some(v1::datagram_event::Event::Received(heard)),
                }))
                .await;
            while let Some(Ok(message)) = up.next().await {
                if let Some(v1::datagram_up::Message::Send(send)) = message.message {
                    let sent = v1::Sent { sequence: send.sequence, protocol: None };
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
        Ok(Response::new(v1::CloseReply { found: None }))
    }

    async fn monitor(
        &self,
        _: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        let seen = v1::Observed {
            port: "vhf".into(),
            at: None,
            direction: v1::Direction::Received.into(),
            raw: vec![1, 2, 3],
            frame: None,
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
        _: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        Err(Status::unimplemented(""))
    }

    async fn configuration(
        &self,
        _: Request<v1::ConfigurationRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        Err(Status::unimplemented(""))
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

    async fn routes(
        &self,
        _: Request<v1::RoutesRequest>,
    ) -> Result<Response<v1::RoutesReply>, Status> {
        Ok(Response::new(v1::RoutesReply::default()))
    }

    async fn objects(
        &self,
        _: Request<v1::ObjectsRequest>,
    ) -> Result<Response<v1::ObjectsReply>, Status> {
        Ok(Response::new(v1::ObjectsReply::default()))
    }
}

async fn serve(double: Double) -> Channel {
    let double = Arc::new(double);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(PacketServer::from_arc(double.clone()))
            .add_service(StationServer::from_arc(double))
            .serve_with_incoming(incoming),
    );
    tonic::transport::Endpoint::from_shared(address).unwrap().connect_lazy()
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

fn id(call: &str) -> station::Id {
    station::Id::parse(call).unwrap()
}

fn w1aw() -> Ends {
    Ends::Ax25 { remote: id("W1AW"), local: id("N7LEM"), via: Vec::new(), port: Some(vhf()) }
}

fn call() -> Connect {
    Connect::Ax25 {
        destination: id("W1AW"),
        source: id("N7LEM"),
        via: Vec::new(),
        port: Some(vhf()),
    }
}

#[tokio::test]
async fn a_call_placed_comes_up_moves_data_and_closes_when_disconnected() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let mut circuit = handle.connect(call()).await.unwrap();
    assert_eq!(circuit.established().await, Ok(Established { number: 7, ends: w1aw() }));
    circuit.send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(circuit.recv().await, Event::Data(Bytes::from_static(b"hi")));
    assert_eq!(circuit.disconnect().await, Closed::Shutdown);
}

#[tokio::test]
async fn a_call_refused_says_so() {
    let double = Double { refuse_connect: true, ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let mut circuit = handle.connect(call()).await.unwrap();
    assert_eq!(circuit.established().await, Err(ConnectFailed::Refused));
}

#[tokio::test]
async fn a_held_call_is_named_and_accepted() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let mut listener = handle
        .listen(Listen::Ax25 { address: Some(id("N7LEM")), ports: Vec::new() })
        .await
        .unwrap();
    let held = listener.next().await;
    assert_eq!(held.caller(), &w1aw());
    let mut circuit = held.accept().await.unwrap();
    assert_eq!(circuit.established().await, Ok(Established { number: 7, ends: w1aw() }));
}

#[tokio::test]
async fn a_bind_hears_ui_frames_and_sends_them() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let mut bind = handle.bind(vhf(), id("N7LEM-10"), vec![0xF0]).await.unwrap();
    let heard = bind.recv().await.unwrap();
    assert_eq!(
        heard,
        Received::Ui {
            port: vhf(),
            at: None,
            ui: Ui {
                source: id("W1AW"),
                destination: id("APRS"),
                via: vec![(id("WIDE2"), true)],
                pid: 0xF0,
                info: Bytes::from_static(b"!hi"),
            },
        }
    );
    let pid = ClientPid::try_from(0xF0).unwrap();
    bind.send_ui(id("APZURF"), &[id("WIDE2-1")], pid, Bytes::from_static(b">x")).await.unwrap();
}

#[tokio::test]
async fn the_monitor_and_the_ports_are_read_as_named() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    assert_eq!(handle.ports().await.unwrap(), vec![vhf()]);
    let mut monitor = handle.monitor(Vec::new()).await.unwrap();
    let seen = monitor.next().await;
    assert_eq!(
        (seen.port, seen.transmitted, seen.raw),
        (vhf(), false, Bytes::from_static(&[1, 2, 3]))
    );
}

#[tokio::test]
async fn a_client_the_engine_does_not_know_registers_again_and_carries_on() {
    let double = Double { forget_next_call: Mutex::new(true), ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let generation = handle.generation();
    let mut circuit = handle.connect(call()).await.unwrap();
    assert!(circuit.established().await.is_ok());
    assert_eq!(handle.generation(), generation);
}

#[tokio::test]
async fn a_client_of_a_restarted_engine_registers_anew() {
    let double =
        Double { forget_next_call: Mutex::new(true), stale: Mutex::new(true), ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let mut changed = handle.instance();
    handle.connect(call()).await.unwrap();
    assert!(changed.has_changed().unwrap());
    assert_eq!(*changed.borrow_and_update(), 1);
}
