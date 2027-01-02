// SPDX-License-Identifier: ISC

pub mod example;

use std::collections::VecDeque;
use std::io;
use std::num::NonZeroU16;
use std::os::fd::{AsFd, OwnedFd};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use packet_api::v1;
use packet_api::v1::control_server::{Control, ControlServer};
use packet_api::v1::packet_server::{Packet, PacketServer};
use packet_api::v1::station_server::{Station, StationServer};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::TcpListenerStream;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::{Stream, StreamExt};
use tonic::transport::Channel;
use tonic::transport::server::Router;
use tonic::{Request, Response, Status, Streaming};

use crate::handover::{self, MATCHED, Tie, Tied};
use crate::packet::calls::{
    Ax25, Circuit, CircuitStatus, Figures, HandedCall, Netrom, Protocol, Ring, Ringing, Rose,
};
use crate::packet::link::{Offers, Port};
use crate::packet::wire::{Malformed, State};
use crate::rose::wire::{CallStatus, SwitchedCall};
use crate::station::wire::{
    Neighbor, NeighborRemove, NeighborStatus, RouteAdd, RouteRemove, Routes,
};
use crate::{ax25, netrom, port};

type Events<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[derive(Clone, Default)]
pub struct Double {
    pub called: Option<mpsc::UnboundedSender<&'static str>>,
    pub recording: Option<Recorder>,
}

#[derive(Clone, Default)]
pub struct Recorder(Arc<Mutex<Recorded>>);

#[derive(Default)]
struct Recorded {
    binds: Vec<v1::BindRequest>,
    closes: Vec<v1::CloseRequest>,
    sent: Vec<v1::SendPktRequest>,
    refused: Vec<crate::station::Pattern>,
    endpoints: Vec<Feed<v1::ax25::ListenEvent>>,
    netrom: Vec<Feed<v1::netrom::ListenEvent>>,
    unroutable: Vec<crate::station::Id>,
    longest: VecDeque<usize>,
    registrations: Vec<mpsc::UnboundedSender<Result<v1::RegisterReply, Status>>>,
    circuits_as: Option<ax25::wire::Established>,
    connects: Vec<v1::ax25::ConnectRequest>,
    holds_calls: bool,
    on_disconnect: OnDisconnect,
    held_calls: Vec<Held>,
    writes: watch::Sender<Writes>,
    rose: Vec<Feed<v1::rose::ListenEvent>>,
    arngll: Vec<Feed<v1::arngll::ListenEvent>>,
    unacknowledged: bool,
    groups_set: Vec<v1::SetGroupsRequest>,
    ports: Option<Vec<Port>>,
    rose_circuits_as: Option<crate::rose::wire::Established>,
    rose_clear: Option<v1::rose::Cleared>,
    rose_connects: Vec<v1::rose::ConnectRequest>,
    identity: Option<v1::Identity>,
    configures: Vec<v1::ConfigureRequest>,
    steps: Vec<&'static str>,
    identity_refused: Option<&'static str>,
    serve_clients_refused: Option<v1::ErrorReason>,
    route_stat_refused_once: Option<v1::ErrorReason>,
    netrom_circuits_as: Option<netrom::wire::Established>,
    netrom_connects: Vec<v1::netrom::ConnectRequest>,
    answers: Vec<v1::AnswerRequest>,
    rejects: Vec<v1::RejectRequest>,
    lines: Vec<Line>,
    numbered: u64,
    watches: Vec<v1::MonitorRequest>,
    watchers: Vec<mpsc::UnboundedSender<Result<v1::MonitorEvent, Status>>>,
    refuses_raw: bool,
    tests: Vec<v1::ax25::TestRequest>,
    test_answers: VecDeque<v1::ax25::TestReply>,
    queries: Vec<v1::ax25::QueryRequest>,
    query_answers: VecDeque<v1::ax25::QueryReply>,
    figures: Option<Figures>,
    routes: Option<Routes>,
    neighbors: Option<Vec<NeighborStatus>>,
    switched: Vec<SwitchedCall>,
    neighbor_links: Vec<ax25::wire::NeighborLink>,
    call: Option<CallStatus>,
    neighbors_added: Vec<v1::NeighborAddRequest>,
    neighbors_removed: Vec<v1::NeighborRemoveRequest>,
    routes_added: Vec<v1::RouteAddRequest>,
    routes_removed: Vec<v1::RouteRemoveRequest>,
    ringing: Vec<Rang>,
    hands: Vec<v1::HandRequest>,
    hands_refused: Option<v1::ErrorReason>,
    descriptor_socket: Option<UnixStream>,
    links_left: u32,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum OnDisconnect {
    #[default]
    Closes,
    StaysOpen,
}

struct Rang {
    endpoint: usize,
    call: HandedCall,
}

impl Rang {
    fn number(&self) -> u64 {
        match &self.call {
            HandedCall::Ax25(ring) => ring.number,
            HandedCall::Netrom(ring) => ring.number,
            HandedCall::Rose(ring) => ring.number,
        }
    }

    fn is_asked(&self, asked: &v1::hand_request::Ringing) -> bool {
        use v1::hand_request::Ringing as R;
        match (&self.call, asked) {
            (HandedCall::Ax25(ring), R::Ax25(asked)) => ring.ringing.as_ref() == asked.descriptor,
            (HandedCall::Netrom(ring), R::Netrom(asked)) => {
                ring.ringing.as_ref() == asked.descriptor
            }
            (HandedCall::Rose(ring), R::Rose(asked)) => ring.ringing.as_ref() == asked.descriptor,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Writes {
    #[default]
    Taken,
    Held,
}

type ToClient<E> = mpsc::UnboundedSender<Result<E, Status>>;
type FromDouble<E> = mpsc::UnboundedReceiver<Result<E, Status>>;

enum Carriage {
    Ax25(ToClient<v1::ax25::AttachEvent>),
    Netrom(ToClient<v1::netrom::AttachEvent>),
    Rose(ToClient<v1::rose::AttachEvent>),
}

enum Waiting {
    Ax25(FromDouble<v1::ax25::AttachEvent>),
    Netrom(FromDouble<v1::netrom::AttachEvent>),
    Rose(FromDouble<v1::rose::AttachEvent>),
}

#[derive(Clone)]
enum Ended {
    Ax25(v1::ax25::Closed),
    Netrom(v1::netrom::Closed),
    Rose(v1::rose::Closed),
}

#[derive(Clone)]
enum Held {
    Ax25(ToClient<v1::ax25::ConnectEvent>),
    Netrom(ToClient<v1::netrom::ConnectEvent>),
    Rose(ToClient<v1::rose::ConnectEvent>),
}

#[derive(Clone, Copy)]
enum Setting {
    Ax25(v1::ax25::Option),
    Netrom(v1::netrom::Option),
    Rose(v1::rose::Option),
}

fn rose_event(event: v1::rose::attach_event::Event) -> v1::rose::AttachEvent {
    v1::rose::AttachEvent { event: Some(event) }
}

fn cleared() -> v1::rose::Cleared {
    v1::rose::Cleared { cause: 0, diagnostic: 0, local: false, failed_at: None }
}

fn netrom_event(event: v1::netrom::attach_event::Event) -> v1::netrom::AttachEvent {
    v1::netrom::AttachEvent { event: Some(event) }
}

fn ax25_asked(request: v1::ax25::AttachRequest) -> Asked {
    match request.message {
        Some(v1::ax25::attach_request::Message::Data(packet)) => written(packet),
        Some(v1::ax25::attach_request::Message::Control(v1::ax25::Control {
            request: Some(v1::ax25::control::Request::SetOption(option)),
        })) => Asked::Set(Setting::Ax25(option)),
        Some(v1::ax25::attach_request::Message::Control(v1::ax25::Control {
            request: Some(v1::ax25::control::Request::GetOption(_)),
        })) => Asked::Get,
        Some(v1::ax25::attach_request::Message::Control(v1::ax25::Control {
            request: Some(v1::ax25::control::Request::Disconnect(_)),
        })) => Asked::Disconnect(None),
        Some(v1::ax25::attach_request::Message::Control(v1::ax25::Control {
            request: Some(v1::ax25::control::Request::Reset(_)),
        })) => Asked::Reset(v1::rose::ResetRequest::default()),
        Some(v1::ax25::attach_request::Message::Flush(_)) => Asked::Flush,
        _ => Asked::Other,
    }
}

fn netrom_asked(request: v1::netrom::AttachRequest) -> Asked {
    match request.message {
        Some(v1::netrom::attach_request::Message::Data(data)) => Asked::Data(data),
        Some(v1::netrom::attach_request::Message::Control(v1::netrom::Control {
            request: Some(v1::netrom::control::Request::SetOption(option)),
        })) => Asked::Set(Setting::Netrom(option)),
        Some(v1::netrom::attach_request::Message::Control(v1::netrom::Control {
            request: Some(v1::netrom::control::Request::GetOption(_)),
        })) => Asked::Get,
        Some(v1::netrom::attach_request::Message::Control(v1::netrom::Control {
            request: Some(v1::netrom::control::Request::Disconnect(_)),
        })) => Asked::Disconnect(None),
        Some(v1::netrom::attach_request::Message::Control(v1::netrom::Control {
            request: Some(v1::netrom::control::Request::Reset(_)),
        })) => Asked::Reset(v1::rose::ResetRequest::default()),
        Some(v1::netrom::attach_request::Message::Flush(_)) => Asked::Flush,
        _ => Asked::Other,
    }
}

fn rose_asked(request: v1::rose::AttachRequest) -> Asked {
    match request.message {
        Some(v1::rose::attach_request::Message::Data(data)) => Asked::Data(data),
        Some(v1::rose::attach_request::Message::Qualified(data)) => Asked::Qualified(data),
        Some(v1::rose::attach_request::Message::Control(v1::rose::Control {
            request: Some(v1::rose::control::Request::SetOption(option)),
        })) => Asked::Set(Setting::Rose(option)),
        Some(v1::rose::attach_request::Message::Control(v1::rose::Control {
            request: Some(v1::rose::control::Request::GetOption(_)),
        })) => Asked::Get,
        Some(v1::rose::attach_request::Message::Control(v1::rose::Control {
            request: Some(v1::rose::control::Request::Disconnect(disconnect)),
        })) => Asked::Disconnect(disconnect.clear),
        Some(v1::rose::attach_request::Message::Control(v1::rose::Control {
            request: Some(v1::rose::control::Request::Interrupt(data)),
        })) => Asked::Interrupt(data),
        Some(v1::rose::attach_request::Message::Control(v1::rose::Control {
            request: Some(v1::rose::control::Request::Reset(reset)),
        })) => Asked::Reset(reset),
        Some(v1::rose::attach_request::Message::Flush(_)) => Asked::Flush,
        _ => Asked::Other,
    }
}

fn netrom_disconnected() -> v1::netrom::Closed {
    let ended = v1::netrom::Ended { reason: v1::netrom::ended::Reason::Disconnected.into() };
    v1::netrom::Closed { cause: Some(v1::netrom::closed::Cause::Netrom(ended)) }
}

fn netrom_refused() -> v1::netrom::Failed {
    let reason = v1::netrom::not_connected::Reason::Refused.into();
    let refused = v1::netrom::NotConnected { reason };
    v1::netrom::Failed { cause: Some(v1::netrom::failed::Cause::Netrom(refused)) }
}

fn netrom_unrouted() -> v1::netrom::Failed {
    let local = v1::Local { reason: v1::local::Reason::NoRoute.into() };
    v1::netrom::Failed { cause: Some(v1::netrom::failed::Cause::Local(local)) }
}

fn written(v1::ax25::Data { data, pid }: v1::ax25::Data) -> Asked {
    match pid {
        Some(pid) => u8::try_from(pid)
            .map_or(Asked::Other, |pid| Asked::Under(ax25::wire::Under { pid, data })),
        None => Asked::Data(data),
    }
}

impl Carriage {
    fn data(&self, data: Bytes) {
        match self {
            Self::Ax25(to) => drop(to.send(Ok(attach_event(v1::ax25::attach_event::Event::Data(
                v1::ax25::Data { data, pid: None },
            ))))),
            Self::Netrom(to) => {
                drop(to.send(Ok(netrom_event(v1::netrom::attach_event::Event::Data(data)))))
            }
            Self::Rose(to) => {
                drop(to.send(Ok(rose_event(v1::rose::attach_event::Event::Data(data)))))
            }
        }
    }

    fn under(&self, packet: ax25::wire::Under) {
        if let Self::Ax25(to) = self {
            let packet = v1::ax25::attach_event::Event::Data(packet.into());
            let _ = to.send(Ok(attach_event(packet)));
        }
    }

    fn set(&self, setting: Setting) {
        match (self, setting) {
            (Self::Ax25(to), Setting::Ax25(option)) => {
                let response = v1::ax25::control_response::Response::Option(option);
                let response = v1::ax25::ControlResponse { response: Some(response) };
                let _ =
                    to.send(Ok(attach_event(v1::ax25::attach_event::Event::Response(response))));
            }
            (Self::Netrom(to), Setting::Netrom(option)) => {
                let response = v1::netrom::control_response::Response::Option(option);
                let response = v1::netrom::ControlResponse { response: Some(response) };
                let _ =
                    to.send(Ok(netrom_event(v1::netrom::attach_event::Event::Response(response))));
            }
            (Self::Rose(to), Setting::Rose(option)) => {
                let response = v1::rose::control_response::Response::Option(option);
                let response = v1::rose::ControlResponse { response: Some(response) };
                let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Response(response))));
            }
            (Self::Ax25(_), Setting::Netrom(_) | Setting::Rose(_))
            | (Self::Netrom(_), Setting::Ax25(_) | Setting::Rose(_))
            | (Self::Rose(_), Setting::Ax25(_) | Setting::Netrom(_)) => {}
        }
    }

    fn option_not_live(&self) {
        let reason = v1::option_refused::Reason::NotLive.into();
        let refused = v1::OptionRefused { reason };
        match self {
            Self::Ax25(to) => {
                let response = v1::ax25::control_response::Response::Refused(refused);
                let response = v1::ax25::ControlResponse { response: Some(response) };
                let _ =
                    to.send(Ok(attach_event(v1::ax25::attach_event::Event::Response(response))));
            }
            Self::Netrom(to) => {
                let response = v1::netrom::control_response::Response::Refused(refused);
                let response = v1::netrom::ControlResponse { response: Some(response) };
                let _ =
                    to.send(Ok(netrom_event(v1::netrom::attach_event::Event::Response(response))));
            }
            Self::Rose(to) => {
                let response = v1::rose::control_response::Response::Refused(refused);
                let response = v1::rose::ControlResponse { response: Some(response) };
                let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Response(response))));
            }
        }
    }

    fn reset(&self, cause: crate::rose::wire::Cause) {
        if let Self::Rose(to) = self {
            let reset = v1::rose::Reset { cause: Some(cause.into()) };
            let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Reset(reset))));
        }
    }

    fn goes_through(&self, through: ax25::wire::NeighborLinked) {
        if let Self::Netrom(to) = self {
            let through = v1::netrom::attach_event::Event::Through(through.into());
            let _ = to.send(Ok(netrom_event(through)));
        }
    }

    fn qualified(&self, data: Bytes) {
        if let Self::Rose(to) = self {
            let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Qualified(data))));
        }
    }

    fn interrupt(&self, data: Bytes) {
        if let Self::Rose(to) = self {
            let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Interrupt(data))));
        }
    }

    fn interrupting(&self) {
        if let Self::Rose(to) = self {
            let interrupting =
                v1::rose::control_response::Response::Interrupting(v1::rose::Interrupting {});
            let response = v1::rose::ControlResponse { response: Some(interrupting) };
            let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Response(response))));
        }
    }

    fn resetting(&self) {
        match self {
            Self::Ax25(to) => {
                let resetting = v1::ax25::control_response::Response::Resetting(v1::Resetting {});
                let response = v1::ax25::ControlResponse { response: Some(resetting) };
                let _ =
                    to.send(Ok(attach_event(v1::ax25::attach_event::Event::Response(response))));
            }
            Self::Netrom(to) => {
                let reason = v1::reset_refused::Reason::NoReset.into();
                let refused = v1::ResetRefused { reason };
                let refused = v1::netrom::control_response::Response::ResetRefused(refused);
                let response = v1::netrom::ControlResponse { response: Some(refused) };
                let _ =
                    to.send(Ok(netrom_event(v1::netrom::attach_event::Event::Response(response))));
            }
            Self::Rose(to) => {
                let resetting = v1::rose::control_response::Response::Resetting(v1::Resetting {});
                let response = v1::rose::ControlResponse { response: Some(resetting) };
                let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Response(response))));
            }
        }
    }

    fn disconnecting(&self) {
        match self {
            Self::Ax25(to) => {
                let response =
                    v1::ax25::control_response::Response::Disconnecting(v1::ax25::Disconnecting {});
                let response = v1::ax25::ControlResponse { response: Some(response) };
                let _ =
                    to.send(Ok(attach_event(v1::ax25::attach_event::Event::Response(response))));
            }
            Self::Netrom(to) => {
                let response = v1::netrom::control_response::Response::Disconnecting(
                    v1::netrom::Disconnecting {},
                );
                let response = v1::netrom::ControlResponse { response: Some(response) };
                let _ =
                    to.send(Ok(netrom_event(v1::netrom::attach_event::Event::Response(response))));
            }
            Self::Rose(to) => {
                let response =
                    v1::rose::control_response::Response::Disconnecting(v1::rose::Disconnecting {});
                let response = v1::rose::ControlResponse { response: Some(response) };
                let _ = to.send(Ok(rose_event(v1::rose::attach_event::Event::Response(response))));
            }
        }
    }

    fn disconnected(&self) -> Ended {
        match self {
            Self::Ax25(_) => Ended::Ax25(disconnected()),
            Self::Netrom(_) => Ended::Netrom(netrom_disconnected()),
            Self::Rose(_) => {
                let cause = Some(v1::rose::closed::Cause::Rose(cleared()));
                Ended::Rose(v1::rose::Closed { cause })
            }
        }
    }

    fn ends(&self, ended: Ended) {
        match (self, ended) {
            (Self::Ax25(to), Ended::Ax25(closed)) => {
                drop(to.send(Ok(attach_event(v1::ax25::attach_event::Event::Closed(closed)))));
            }
            (Self::Netrom(to), Ended::Netrom(closed)) => {
                drop(to.send(Ok(netrom_event(v1::netrom::attach_event::Event::Closed(closed)))));
            }
            (Self::Rose(to), Ended::Rose(closed)) => {
                drop(to.send(Ok(rose_event(v1::rose::attach_event::Event::Closed(closed)))));
            }
            (Self::Ax25(_), Ended::Netrom(_) | Ended::Rose(_))
            | (Self::Netrom(_), Ended::Ax25(_) | Ended::Rose(_))
            | (Self::Rose(_), Ended::Ax25(_) | Ended::Netrom(_)) => {}
        }
    }
}

enum Asked {
    Data(Bytes),
    Under(ax25::wire::Under),
    Qualified(Bytes),
    Flush,
    Interrupt(Bytes),
    Reset(v1::rose::ResetRequest),
    Set(Setting),
    Get,
    Disconnect(Option<v1::rose::Clear>),
    Other,
}

struct Line {
    descriptor: Bytes,
    to_client: Option<Carriage>,
    stream: Option<Waiting>,
    written: Vec<Bytes>,
    written_under: Vec<ax25::wire::Under>,
    qualified: Vec<Bytes>,
    flushes: Vec<usize>,
    interrupts: Vec<Bytes>,
    resets: Vec<v1::rose::ResetRequest>,
    options: Vec<Setting>,
    disconnects: usize,
    aborts: usize,
    clears: Vec<Option<v1::rose::Clear>>,
    ended: Option<Ended>,
}

impl Line {
    fn closes(&mut self) {
        if let Some(to_client) = &self.to_client {
            self.ends(to_client.disconnected());
        }
    }

    fn ends(&mut self, ended: Ended) {
        if let Some(to_client) = self.to_client.take() {
            to_client.ends(ended.clone());
            self.ended = Some(ended);
        }
    }

    fn interrupted(&mut self, data: Bytes) {
        self.interrupts.push(data);
        if let Some(to_client) = &self.to_client {
            to_client.interrupting();
        }
    }

    fn reset(&mut self, asked: v1::rose::ResetRequest) {
        self.resets.push(asked);
        if let Some(to_client) = &self.to_client {
            to_client.resetting();
        }
    }
}

fn attach_event(event: v1::ax25::attach_event::Event) -> v1::ax25::AttachEvent {
    v1::ax25::AttachEvent { event: Some(event) }
}

fn disconnected() -> v1::ax25::Closed {
    let ended = v1::ax25::Ended { reason: v1::ax25::ended::Reason::Disconnected.into() };
    v1::ax25::Closed { cause: Some(v1::ax25::closed::Cause::Ax25(ended)) }
}

fn refused() -> v1::ax25::Failed {
    let refused =
        v1::ax25::NotConnected { reason: v1::ax25::not_connected::Reason::Refused.into() };
    v1::ax25::Failed { cause: Some(v1::ax25::failed::Cause::Ax25(refused)) }
}

struct Feed<E> {
    descriptor: Bytes,
    events: mpsc::UnboundedSender<Result<E, Status>>,
    stream: Option<mpsc::UnboundedReceiver<Result<E, Status>>>,
}

impl<E> Feed<E> {
    fn new(descriptor: Bytes) -> Self {
        let (events, stream) = mpsc::unbounded_channel();
        Self { descriptor, events, stream: Some(stream) }
    }

    fn is_heard(&self) -> bool {
        !self.events.is_closed()
    }
}

fn listened<E: Send + 'static>(
    feeds: &mut [Feed<E>],
    descriptor: Option<&Bytes>,
) -> Result<Response<Events<E>>, Status> {
    let feed = feeds.iter_mut().find(|feed| Some(&feed.descriptor) == descriptor);
    let stream = feed.and_then(|feed| feed.stream.take());
    let stream = stream.ok_or_else(|| Status::not_found("no such endpoint"))?;
    Ok(Response::new(Box::pin(UnboundedReceiverStream::new(stream))))
}

impl Recorded {
    fn needs_registration(&self) -> Result<(), Status> {
        if self.registrations.is_empty() {
            return Err(crate::packet::status::refused(
                v1::ErrorReason::NotRegistered,
                "the registration is over",
            ));
        }
        Ok(())
    }

    fn number(&mut self) -> u64 {
        self.numbered += 1;
        self.numbered
    }

    fn descriptor(&mut self, kind: u8) -> Bytes {
        let number = self.number().to_be_bytes();
        Bytes::from([&[kind][..], &number[..]].concat())
    }

    fn ring<P: Protocol>(&mut self, caller: P::Caller) -> Ring<P> {
        let ringing = Ringing::new(self.descriptor(b'r'));
        Ring { ringing, number: self.number(), caller }
    }

    fn hand(&mut self, double: Double, asked: v1::HandRequest) -> Result<v1::HandReply, Status> {
        let refused =
            |reason| crate::packet::status::refused(reason, "the call is not handed over");
        self.hands.push(asked.clone());
        if let Some(reason) = self.hands_refused {
            return Err(refused(reason));
        }
        let ringing = asked.ringing.ok_or_else(|| Status::invalid_argument("ringing"))?;
        let rang = self.ringing.iter().position(|rang| rang.is_asked(&ringing));
        let rang = rang.ok_or_else(|| refused(v1::ErrorReason::UnknownDescriptor))?;
        let no_socket = || refused(v1::ErrorReason::NoDescriptorSocket);
        let socket = self.descriptor_socket.take().ok_or_else(no_socket)?;
        let rang = self.ringing.remove(rang);
        let known_as = rang.number();
        let passed = connection(double, Some(self.handed(rang)));
        handover::send(&socket, known_as, passed.as_fd()).map_err(|_| no_socket())?;
        self.descriptor_socket = Some(socket);
        Ok(v1::HandReply {})
    }

    fn handed(&mut self, Rang { endpoint, call }: Rang) -> HandedCall {
        match call {
            HandedCall::Ax25(ring) => {
                if let Some(feed) = self.endpoints.get(endpoint) {
                    let handed = v1::ax25::Handed { ringing: Some(ring.ringing.into()) };
                    let event = Some(v1::ax25::listen_event::Event::Handed(handed));
                    let _ = feed.events.send(Ok(v1::ax25::ListenEvent { event }));
                }
                HandedCall::Ax25(self.ring(ring.caller))
            }
            HandedCall::Netrom(ring) => {
                if let Some(feed) = self.netrom.get(endpoint) {
                    let handed = v1::netrom::Handed { ringing: Some(ring.ringing.into()) };
                    let event = Some(v1::netrom::listen_event::Event::Handed(handed));
                    let _ = feed.events.send(Ok(v1::netrom::ListenEvent { event }));
                }
                HandedCall::Netrom(self.ring(ring.caller))
            }
            HandedCall::Rose(ring) => {
                if let Some(feed) = self.rose.get(endpoint) {
                    let handed = v1::rose::Handed { ringing: Some(ring.ringing.into()) };
                    let event = Some(v1::rose::listen_event::Event::Handed(handed));
                    let _ = feed.events.send(Ok(v1::rose::ListenEvent { event }));
                }
                HandedCall::Rose(self.ring(ring.caller))
            }
        }
    }

    fn open(&mut self, to_client: Carriage, stream: Waiting) -> Bytes {
        let descriptor = self.descriptor(b'c');
        self.lines.push(Line {
            descriptor: descriptor.clone(),
            to_client: Some(to_client),
            stream: Some(stream),
            written: Vec::new(),
            written_under: Vec::new(),
            qualified: Vec::new(),
            flushes: Vec::new(),
            interrupts: Vec::new(),
            resets: Vec::new(),
            options: Vec::new(),
            disconnects: 0,
            aborts: 0,
            clears: Vec::new(),
            ended: None,
        });
        descriptor
    }

    fn rose_line(&mut self) -> Result<v1::rose::Connected, v1::rose::Failed> {
        let clear = self.rose_clear.clone().unwrap_or_else(cleared);
        let refused = || v1::rose::Failed { cause: Some(v1::rose::failed::Cause::Rose(clear)) };
        let established = self.rose_circuits_as.clone().ok_or_else(refused)?;
        let (to_client, stream) = mpsc::unbounded_channel();
        let descriptor = self.open(Carriage::Rose(to_client), Waiting::Rose(stream));
        Ok(v1::rose::Connected {
            circuit: Some(v1::rose::Circuit { descriptor }),
            number: self.number(),
            established: Some(established.into()),
        })
    }

    fn line(&mut self) -> Result<v1::ax25::Connected, v1::ax25::Failed> {
        let established = self.circuits_as.clone().ok_or_else(refused)?;
        let (to_client, stream) = mpsc::unbounded_channel();
        let descriptor = self.open(Carriage::Ax25(to_client), Waiting::Ax25(stream));
        Ok(v1::ax25::Connected {
            circuit: Some(v1::ax25::Circuit { descriptor }),
            number: self.number(),
            established: Some(established.into()),
        })
    }

    fn netrom_line(&mut self) -> Result<v1::netrom::Connected, v1::netrom::Failed> {
        let established = self.netrom_circuits_as.clone().ok_or_else(netrom_refused)?;
        let (to_client, stream) = mpsc::unbounded_channel();
        let descriptor = self.open(Carriage::Netrom(to_client), Waiting::Netrom(stream));
        Ok(v1::netrom::Connected {
            circuit: Some(v1::netrom::Circuit { descriptor }),
            number: self.number(),
            established: Some(established.into()),
        })
    }

    fn answered(&mut self, asked: &v1::AnswerRequest) -> v1::answer_reply::Protocol {
        match asked.protocol {
            Some(v1::answer_request::Protocol::Rose(_)) => {
                let outcome = match self.rose_line() {
                    Ok(connected) => v1::rose::answered::Outcome::Connected(Box::new(connected)),
                    Err(failed) => v1::rose::answered::Outcome::Failed(failed),
                };
                v1::answer_reply::Protocol::Rose(v1::rose::Answered { outcome: Some(outcome) })
            }
            Some(v1::answer_request::Protocol::Netrom(_)) => {
                let outcome = match self.netrom_line() {
                    Ok(connected) => v1::netrom::answered::Outcome::Connected(Box::new(connected)),
                    Err(failed) => v1::netrom::answered::Outcome::Failed(failed),
                };
                v1::answer_reply::Protocol::Netrom(v1::netrom::Answered { outcome: Some(outcome) })
            }
            Some(v1::answer_request::Protocol::Ax25(_)) | None => {
                let outcome = match self.line() {
                    Ok(connected) => v1::ax25::answered::Outcome::Connected(Box::new(connected)),
                    Err(failed) => v1::ax25::answered::Outcome::Failed(failed),
                };
                v1::answer_reply::Protocol::Ax25(v1::ax25::Answered { outcome: Some(outcome) })
            }
        }
    }

    fn line_at(&mut self, descriptor: &Bytes) -> Option<&mut Line> {
        self.lines.iter_mut().find(|line| line.descriptor == *descriptor)
    }

    fn ended(&mut self, descriptor: &Bytes) -> Option<Ended> {
        self.line_at(descriptor)?.ended.clone()
    }

    fn stat<P: Protocol>(
        &mut self,
        descriptor: Bytes,
        established: Option<P::Established>,
    ) -> Result<CircuitStatus<P>, Status> {
        let unimplemented = || Status::unimplemented("circuit_stat");
        let figures = self.figures.ok_or_else(unimplemented)?;
        self.status(descriptor, established.ok_or_else(unimplemented)?, figures)
    }

    fn status<P: Protocol>(
        &mut self,
        descriptor: Bytes,
        established: P::Established,
        figures: Figures,
    ) -> Result<CircuitStatus<P>, Status> {
        if self.line_at(&descriptor).is_none() {
            let unknown = crate::packet::status::refused(
                v1::ErrorReason::UnknownDescriptor,
                "no such circuit",
            );
            return Err(unknown);
        }
        Ok(CircuitStatus {
            number: 0,
            circuit: Some(Circuit::new(descriptor)),
            inbound: false,
            attached: true,
            state: State::Connected,
            since: jiff::Timestamp::UNIX_EPOCH,
            established,
            figures,
            call: None,
            ended: None,
            effective_packet_size: None,
        })
    }

    fn at_the_stations_address(&self, asked: &v1::BindRequest) -> Result<(), Status> {
        let identity = self.identity.clone().unwrap_or_default();
        let station = match &asked.protocol {
            Some(v1::bind_request::Protocol::Netrom(bind)) => {
                let name =
                    crate::netrom::wire::Name::try_from(bind.name.clone().unwrap_or_default())?;
                let node = identity.netrom.map(crate::netrom::wire::Node::try_from).transpose()?;
                node.map(|node| name.is_at(&node.all_addresses()))
            }
            Some(v1::bind_request::Protocol::Rose(bind)) => {
                let name =
                    crate::rose::wire::Name::try_from(bind.name.clone().unwrap_or_default())?;
                let node = identity.rose.map(crate::rose::wire::Node::try_from).transpose()?;
                node.map(|node| node.all_addresses().contains(name.address()))
            }
            Some(v1::bind_request::Protocol::Ax25(_) | v1::bind_request::Protocol::Arngll(_))
            | None => Some(true),
        };
        let (reason, why) = match station {
            Some(true) => return Ok(()),
            Some(false) => {
                (v1::ErrorReason::AddressNotAvailable, "the address is not one of the station's")
            }
            None => (v1::ErrorReason::NotConfigured, "the station's identity names no such node"),
        };
        Err(crate::packet::status::refused(reason, why))
    }

    fn refuses(&self, asked: &v1::BindRequest) -> bool {
        let station = match &asked.protocol {
            Some(v1::bind_request::Protocol::Ax25(bind)) => {
                bind.name.as_ref().and_then(|name| name.station.clone())
            }
            Some(v1::bind_request::Protocol::Netrom(bind)) => {
                bind.name.as_ref().and_then(|name| name.station.clone())
            }
            Some(v1::bind_request::Protocol::Rose(bind)) => {
                let ax25 = bind.name.as_ref().and_then(|name| name.ax25.clone());
                let id = ax25.and_then(|ax25| crate::station::Id::try_from(ax25).ok());
                id.map(|id| crate::station::Pattern::from(id).into())
            }
            _ => None,
        };
        self.refused.iter().any(|pattern| station == Some((*pattern).into()))
    }

    fn bound(&mut self, asked: &v1::BindRequest) -> v1::bound::Protocol {
        let descriptor = self.descriptor(b'e');
        let number = self.number();
        let answer_time = Some(prost_types::Duration { seconds: 5, nanos: 0 });
        if matches!(asked.protocol, Some(v1::bind_request::Protocol::Arngll(_))) {
            self.arngll.push(Feed::new(descriptor.clone()));
            let endpoint = Some(v1::arngll::Endpoint { descriptor });
            return v1::bound::Protocol::Arngll(v1::arngll::Bound { endpoint, number });
        }
        if matches!(asked.protocol, Some(v1::bind_request::Protocol::Rose(_))) {
            self.rose.push(Feed::new(descriptor.clone()));
            let endpoint = Some(v1::rose::Endpoint { descriptor });
            let bound = v1::rose::Bound { endpoint, number, backlog: 16, answer_time };
            return v1::bound::Protocol::Rose(bound);
        }
        if matches!(asked.protocol, Some(v1::bind_request::Protocol::Netrom(_))) {
            self.netrom.push(Feed::new(descriptor.clone()));
            let endpoint = Some(v1::netrom::Endpoint { descriptor });
            let bound = v1::netrom::Bound { endpoint, number, backlog: 16, answer_time };
            return v1::bound::Protocol::Netrom(bound);
        }
        self.endpoints.push(Feed::new(descriptor.clone()));
        let endpoint = Some(v1::ax25::Endpoint { descriptor });
        v1::bound::Protocol::Ax25(v1::ax25::Bound { endpoint, number, backlog: 16, answer_time })
    }

    fn routes_to(&self, dial: Option<&v1::netrom::Dial>) -> bool {
        let Some(v1::netrom::dial::Destination::Node(node)) =
            dial.and_then(|dial| dial.destination.clone())
        else {
            return true;
        };
        let node = crate::station::Id::try_from(node).ok();
        !node.is_some_and(|node| self.unroutable.contains(&node))
    }

    fn routes(&self, asked: &v1::SendPktRequest) -> bool {
        let Some(v1::send_pkt_request::Packet::Netrom(datagram)) = &asked.packet else {
            return true;
        };
        let to = datagram.destination.clone().and_then(|to| crate::station::Id::try_from(to).ok());
        !to.is_some_and(|to| self.unroutable.contains(&to))
    }

    fn fits(&mut self, asked: &v1::SendPktRequest) -> Result<(), Status> {
        let (field, length) = match &asked.packet {
            Some(v1::send_pkt_request::Packet::Netrom(send)) => ("netrom.info", send.info.len()),
            Some(v1::send_pkt_request::Packet::Ax25(send)) => ("ax25.info", send.info.len()),
            Some(v1::send_pkt_request::Packet::Arngll(send)) => {
                ("arngll.payload", send.payload.len())
            }
            _ => return Ok(()),
        };
        match self.longest.front().copied() {
            Some(longest) if length > longest => {
                if self.longest.len() > 1 {
                    self.longest.pop_front();
                }
                let why = format!("{length} bytes is more than the {longest} of a frame");
                Err(crate::packet::status::too_long(&Malformed::new(field, why), longest))
            }
            _ => Ok(()),
        }
    }

    fn add_neighbor(
        &mut self,
        asked: v1::NeighborAddRequest,
    ) -> Result<v1::NeighborAddReply, Status> {
        self.neighbors_added.push(asked.clone());
        let configured = v1::NeighborStatus {
            neighbor: asked.neighbor,
            configured: true,
            ..v1::NeighborStatus::default()
        };
        let configured: NeighborStatus =
            configured.try_into().map_err(|_| Status::invalid_argument("neighbor"))?;
        let neighbors = self.neighbors.get_or_insert_default();
        neighbors.retain(|status| !same_neighbor(&status.neighbor, &configured.neighbor));
        neighbors.push(configured);
        Ok(v1::NeighborAddReply {})
    }

    fn remove_neighbor(
        &mut self,
        asked: v1::NeighborRemoveRequest,
    ) -> Result<v1::NeighborRemoveReply, Status> {
        self.neighbors_removed.push(asked.clone());
        let removed =
            NeighborRemove::try_from(asked).map_err(|_| Status::invalid_argument("neighbor"))?;
        let neighbors = self.neighbors.get_or_insert_default();
        let before = neighbors.len();
        neighbors.retain(|status| {
            !(status.configured
                && status.neighbor.port == removed.port
                && status.neighbor.address == removed.address)
        });
        if neighbors.len() == before {
            let refusal = "no such neighbor";
            return Err(crate::packet::status::refused(v1::ErrorReason::NeighborNotFound, refusal));
        }
        Ok(v1::NeighborRemoveReply {})
    }

    fn neighbor_stat(
        &mut self,
        _: v1::NeighborStatRequest,
    ) -> Result<v1::NeighborStatReply, Status> {
        let neighbors =
            self.neighbors.clone().ok_or_else(|| Status::unimplemented("neighbor_stat"))?;
        let neighbors = neighbors.into_iter().map(Into::into).collect();
        Ok(v1::NeighborStatReply { neighbors })
    }

    fn objects(&self) -> v1::ObjectsReply {
        let switched = self.switched.iter().cloned().map(Into::into).collect();
        let neighbor_links = self.neighbor_links.iter().cloned().map(Into::into).collect();
        v1::ObjectsReply { switched, neighbor_links, ..v1::ObjectsReply::default() }
    }

    fn add_route(&mut self, asked: v1::RouteAddRequest) -> Result<v1::RouteAddReply, Status> {
        self.routes_added.push(asked.clone());
        let added = RouteAdd::try_from(asked).map_err(|_| Status::invalid_argument("route"))?;
        let routes = self.routes.get_or_insert_default();
        match added {
            RouteAdd::Rose(route) => {
                if !routes.rose.iter().any(|listed| listed.same_as(&route)) {
                    routes.rose.push(route);
                }
            }
            RouteAdd::RoseNode(node) => {
                match routes.rose_nodes.iter_mut().find(|listed| listed.ax25 == node.ax25) {
                    Some(listed) => *listed = node,
                    None => routes.rose_nodes.push(node),
                }
            }
        }
        Ok(v1::RouteAddReply {})
    }

    fn remove_route(
        &mut self,
        asked: v1::RouteRemoveRequest,
    ) -> Result<v1::RouteRemoveReply, Status> {
        self.routes_removed.push(asked.clone());
        let removed =
            RouteRemove::try_from(asked).map_err(|_| Status::invalid_argument("route"))?;
        let routes = self.routes.get_or_insert_default();
        let before = routes.rose.len() + routes.rose_nodes.len();
        match removed {
            RouteRemove::Forget(_) => {
                return Err(Status::unimplemented("forgetting a NET/ROM destination"));
            }
            RouteRemove::Rose(route) => routes.rose.retain(|listed| !listed.same_as(&route)),
            RouteRemove::RoseNode(node) => routes.rose_nodes.retain(|listed| *listed != node),
        }
        if routes.rose.len() + routes.rose_nodes.len() == before {
            let refusal = "no such route";
            return Err(crate::packet::status::refused(v1::ErrorReason::RouteNotFound, refusal));
        }
        Ok(v1::RouteRemoveReply {})
    }

    fn configure(&mut self, asked: v1::ConfigureRequest) -> Result<v1::ConfigureReply, Status> {
        if let Some(why) = self.identity_refused {
            return Err(crate::packet::status::refused(v1::ErrorReason::ProtocolNotOffered, why));
        }
        self.identity = asked.identity.clone();
        self.configures.push(asked);
        Ok(v1::ConfigureReply { generation: 1 })
    }

    fn route_stat(&mut self, _: v1::RouteStatRequest) -> Result<v1::RouteStatReply, Status> {
        if let Some(reason) = self.route_stat_refused_once.take() {
            return Err(crate::packet::status::refused(reason, "no such client"));
        }
        let routes = self.routes.clone().ok_or_else(|| Status::unimplemented("route_stat"))?;
        Ok(routes.into())
    }
}

fn same_neighbor(listed: &Neighbor, neighbor: &Neighbor) -> bool {
    listed.port == neighbor.port && listed.address == neighbor.address
}

impl Recorder {
    fn recorded(&self) -> MutexGuard<'_, Recorded> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn binds(&self) -> Vec<v1::BindRequest> {
        self.recorded().binds.clone()
    }

    pub fn closes(&self) -> Vec<v1::CloseRequest> {
        self.recorded().closes.clone()
    }

    pub fn sent(&self) -> Vec<v1::SendPktRequest> {
        self.recorded().sent.clone()
    }

    pub fn refuse_binds_at(&self, stations: Vec<crate::station::Pattern>) {
        self.recorded().refused = stations;
    }

    pub fn hears(&self, endpoint: usize, packet: ax25::wire::Received) {
        let event = v1::ax25::listen_event::Event::Received(packet.into());
        self.tells(endpoint, event);
    }

    pub fn tells(&self, endpoint: usize, event: v1::ax25::listen_event::Event) {
        let recorded = self.recorded();
        if let Some(feed) = recorded.endpoints.get(endpoint) {
            let _ = feed.events.send(Ok(v1::ax25::ListenEvent { event: Some(event) }));
        }
    }

    pub fn circuits_as(&self, established: Option<ax25::wire::Established>) {
        self.recorded().circuits_as = established;
    }

    pub fn connects(&self) -> Vec<v1::ax25::ConnectRequest> {
        self.recorded().connects.clone()
    }

    pub fn hold_calls(&self) {
        self.recorded().holds_calls = true;
    }

    pub fn hold_closes(&self) {
        self.recorded().on_disconnect = OnDisconnect::StaysOpen;
    }

    pub fn hold_writes(&self) {
        self.recorded().writes.send_replace(Writes::Held);
    }

    pub fn take_writes(&self) {
        self.recorded().writes.send_replace(Writes::Taken);
    }

    pub fn connects_held(&self, call: usize) {
        let mut recorded = self.recorded();
        if let Some(held) = recorded.held_calls.get(call).cloned() {
            held.connect(&mut recorded);
        }
    }

    pub fn tells_held(&self, call: usize, event: v1::ax25::connect_event::Event) {
        if let Some(Held::Ax25(held)) = self.recorded().held_calls.get(call) {
            let _ = held.send(Ok(v1::ax25::ConnectEvent { event: Some(event) }));
        }
    }

    pub fn netrom_tells_held(&self, call: usize, event: v1::netrom::connect_event::Event) {
        if let Some(Held::Netrom(held)) = self.recorded().held_calls.get(call) {
            let _ = held.send(Ok(v1::netrom::ConnectEvent { event: Some(event) }));
        }
    }

    pub fn rose_tells_held(&self, call: usize, event: v1::rose::connect_event::Event) {
        if let Some(Held::Rose(held)) = self.recorded().held_calls.get(call) {
            let _ = held.send(Ok(v1::rose::ConnectEvent { event: Some(event) }));
        }
    }

    pub fn answers(&self) -> Vec<v1::AnswerRequest> {
        self.recorded().answers.clone()
    }

    pub fn rejects(&self) -> Vec<v1::RejectRequest> {
        self.recorded().rejects.clone()
    }

    pub fn written(&self, circuit: usize) -> Vec<Bytes> {
        self.recorded().lines.get(circuit).map(|line| line.written.clone()).unwrap_or_default()
    }

    pub fn written_under(&self, circuit: usize) -> Vec<ax25::wire::Under> {
        let lines = &self.recorded().lines;
        lines.get(circuit).map(|line| line.written_under.clone()).unwrap_or_default()
    }

    pub fn options(&self, circuit: usize) -> Vec<v1::ax25::Option> {
        self.set_on(circuit)
            .into_iter()
            .filter_map(|setting| match setting {
                Setting::Ax25(option) => Some(option),
                Setting::Netrom(_) | Setting::Rose(_) => None,
            })
            .collect()
    }

    pub fn netrom_options(&self, circuit: usize) -> Vec<v1::netrom::Option> {
        self.set_on(circuit)
            .into_iter()
            .filter_map(|setting| match setting {
                Setting::Netrom(option) => Some(option),
                Setting::Ax25(_) | Setting::Rose(_) => None,
            })
            .collect()
    }

    pub fn rose_options(&self, circuit: usize) -> Vec<v1::rose::Option> {
        self.set_on(circuit)
            .into_iter()
            .filter_map(|setting| match setting {
                Setting::Rose(option) => Some(option),
                Setting::Ax25(_) | Setting::Netrom(_) => None,
            })
            .collect()
    }

    pub fn qualified(&self, circuit: usize) -> Vec<Bytes> {
        self.recorded().lines.get(circuit).map(|line| line.qualified.clone()).unwrap_or_default()
    }

    pub fn flushes(&self, circuit: usize) -> Vec<usize> {
        self.recorded().lines.get(circuit).map(|line| line.flushes.clone()).unwrap_or_default()
    }

    pub fn interrupts(&self, circuit: usize) -> Vec<Bytes> {
        self.recorded().lines.get(circuit).map(|line| line.interrupts.clone()).unwrap_or_default()
    }

    pub fn resets_asked(&self, circuit: usize) -> Vec<v1::rose::ResetRequest> {
        self.recorded().lines.get(circuit).map(|line| line.resets.clone()).unwrap_or_default()
    }

    pub fn rose_clears(&self, circuit: usize) -> Vec<Option<v1::rose::Clear>> {
        self.recorded().lines.get(circuit).map(|line| line.clears.clone()).unwrap_or_default()
    }

    pub fn rose_resets(&self, circuit: usize, cause: crate::rose::wire::Cause) {
        let recorded = self.recorded();
        if let Some(to_client) =
            recorded.lines.get(circuit).and_then(|line| line.to_client.as_ref())
        {
            to_client.reset(cause);
        }
    }

    pub fn rose_clears_with(&self, cleared: crate::rose::wire::Cleared) {
        self.recorded().rose_clear = Some(cleared.into());
    }

    pub fn configures(&self) -> Vec<v1::ConfigureRequest> {
        self.recorded().configures.clone()
    }

    pub fn steps(&self) -> Vec<&'static str> {
        self.recorded().steps.clone()
    }

    pub fn leaves_links(&self, links: u32) {
        self.recorded().links_left = links;
    }

    pub fn listening(&self) -> usize {
        let recorded = self.recorded();
        let ax25 = recorded.endpoints.iter().filter(|feed| feed.is_heard()).count();
        let netrom = recorded.netrom.iter().filter(|feed| feed.is_heard()).count();
        let rose = recorded.rose.iter().filter(|feed| feed.is_heard()).count();
        ax25 + netrom + rose
    }

    pub fn refuses_the_identity(&self, why: &'static str) {
        self.recorded().identity_refused = Some(why);
    }

    pub fn serves_no_clients(&self) {
        self.recorded().serve_clients_refused = Some(v1::ErrorReason::NotConfigured);
    }

    pub fn restarts_before_routes(&self) {
        self.recorded().route_stat_refused_once = Some(v1::ErrorReason::Stopping);
    }

    pub fn identity_as(&self, identity: crate::station::wire::Identity) {
        self.recorded().identity = Some(identity.into());
    }

    fn set_on(&self, circuit: usize) -> Vec<Setting> {
        self.recorded().lines.get(circuit).map(|line| line.options.clone()).unwrap_or_default()
    }

    pub fn disconnects(&self, circuit: usize) -> usize {
        self.recorded().lines.get(circuit).map_or(0, |line| line.disconnects)
    }

    pub fn aborts(&self, circuit: usize) -> usize {
        self.recorded().lines.get(circuit).map_or(0, |line| line.aborts)
    }

    fn abort(&self, asked: v1::AbortRequest) -> v1::AbortReply {
        use v1::abort_request::Protocol;
        let descriptor = match asked.protocol {
            Some(Protocol::Ax25(v1::ax25::Abort { circuit })) => circuit.map(|c| c.descriptor),
            Some(Protocol::Netrom(v1::netrom::Abort { circuit })) => circuit.map(|c| c.descriptor),
            Some(Protocol::Rose(v1::rose::Abort { circuit, .. })) => circuit.map(|c| c.descriptor),
            None => None,
        };
        let mut recorded = self.recorded();
        let found = match descriptor.and_then(|descriptor| recorded.line_at(&descriptor)) {
            Some(line) => {
                line.aborts += 1;
                line.closes();
                v1::Found::Live
            }
            None => v1::Found::Ended,
        };
        v1::AbortReply { found: found.into() }
    }

    pub fn send_on(&self, circuit: usize, data: Bytes) {
        let recorded = self.recorded();
        if let Some(to_client) =
            recorded.lines.get(circuit).and_then(|line| line.to_client.as_ref())
        {
            to_client.data(data);
        }
    }

    pub fn send_under(&self, circuit: usize, packet: ax25::wire::Under) {
        let recorded = self.recorded();
        if let Some(to_client) =
            recorded.lines.get(circuit).and_then(|line| line.to_client.as_ref())
        {
            to_client.under(packet);
        }
    }

    pub fn netrom_goes_through(&self, circuit: usize, through: ax25::wire::NeighborLinked) {
        let recorded = self.recorded();
        if let Some(to_client) =
            recorded.lines.get(circuit).and_then(|line| line.to_client.as_ref())
        {
            to_client.goes_through(through);
        }
    }

    pub fn qualified_on(&self, circuit: usize, data: Bytes) {
        let recorded = self.recorded();
        if let Some(to_client) =
            recorded.lines.get(circuit).and_then(|line| line.to_client.as_ref())
        {
            to_client.qualified(data);
        }
    }

    pub fn interrupts_on(&self, circuit: usize, data: Bytes) {
        let recorded = self.recorded();
        if let Some(to_client) =
            recorded.lines.get(circuit).and_then(|line| line.to_client.as_ref())
        {
            to_client.interrupt(data);
        }
    }

    pub fn close(&self, circuit: usize) {
        if let Some(line) = self.recorded().lines.get_mut(circuit) {
            line.closes();
        }
    }

    pub fn ends(
        &self,
        circuit: usize,
        cause: crate::packet::calls::Cause<crate::ax25::wire::Ended>,
    ) {
        self.line_ends(circuit, Ended::Ax25(v1::ax25::Closed { cause: Some(cause.into()) }));
    }

    pub fn netrom_ends(
        &self,
        circuit: usize,
        cause: crate::packet::calls::Cause<crate::netrom::wire::Ended>,
    ) {
        self.line_ends(circuit, Ended::Netrom(v1::netrom::Closed { cause: Some(cause.into()) }));
    }

    pub fn rose_ends(
        &self,
        circuit: usize,
        cause: crate::packet::calls::Cause<crate::rose::wire::Cleared>,
    ) {
        self.line_ends(circuit, Ended::Rose(v1::rose::Closed { cause: Some(cause.into()) }));
    }

    fn line_ends(&self, circuit: usize, ended: Ended) {
        if let Some(line) = self.recorded().lines.get_mut(circuit) {
            line.ends(ended);
        }
    }

    pub fn forgets(&self, circuit: usize) {
        if let Some(line) = self.recorded().lines.get_mut(circuit) {
            line.descriptor.clear();
        }
    }

    pub fn arngll_hears(&self, endpoint: usize, packet: crate::arngll::wire::Received) {
        let event = Some(v1::arngll::listen_event::Event::Received(packet.into()));
        let recorded = self.recorded();
        if let Some(feed) = recorded.arngll.get(endpoint) {
            let _ = feed.events.send(Ok(v1::arngll::ListenEvent { event }));
        }
    }

    pub fn arngll_tells(&self, endpoint: usize, event: v1::arngll::listen_event::Event) {
        let recorded = self.recorded();
        if let Some(feed) = recorded.arngll.get(endpoint) {
            let _ = feed.events.send(Ok(v1::arngll::ListenEvent { event: Some(event) }));
        }
    }

    pub fn acknowledges(&self, acknowledged: bool) {
        self.recorded().unacknowledged = !acknowledged;
    }

    pub fn groups_set(&self) -> Vec<v1::SetGroupsRequest> {
        self.recorded().groups_set.clone()
    }

    pub fn ports_as(&self, ports: Vec<Port>) {
        self.recorded().ports = Some(ports);
    }

    pub fn routes_as(&self, routes: Routes) {
        self.recorded().routes = Some(routes);
    }

    pub fn neighbors_as(&self, neighbors: Vec<NeighborStatus>) {
        self.recorded().neighbors = Some(neighbors);
    }

    pub fn switched_as(&self, switched: Vec<SwitchedCall>) {
        self.recorded().switched = switched;
    }

    pub fn neighbor_links_as(&self, links: Vec<ax25::wire::NeighborLink>) {
        self.recorded().neighbor_links = links;
    }

    pub fn neighbors_added(&self) -> Vec<v1::NeighborAddRequest> {
        self.recorded().neighbors_added.clone()
    }

    pub fn neighbors_removed(&self) -> Vec<v1::NeighborRemoveRequest> {
        self.recorded().neighbors_removed.clone()
    }

    pub fn routes_added(&self) -> Vec<v1::RouteAddRequest> {
        self.recorded().routes_added.clone()
    }

    pub fn routes_removed(&self) -> Vec<v1::RouteRemoveRequest> {
        self.recorded().routes_removed.clone()
    }

    pub fn rose_circuits_as(&self, established: Option<crate::rose::wire::Established>) {
        self.recorded().rose_circuits_as = established;
    }

    pub fn rose_connects(&self) -> Vec<v1::rose::ConnectRequest> {
        self.recorded().rose_connects.clone()
    }

    pub fn rose_rings(&self, endpoint: usize, caller: crate::rose::wire::Caller) {
        let mut recorded = self.recorded();
        let ring = recorded.ring::<Rose>(caller);
        recorded.ringing.push(Rang { endpoint, call: HandedCall::Rose(ring.clone()) });
        if let Some(feed) = recorded.rose.get(endpoint) {
            let event = Some(v1::rose::listen_event::Event::Ring(ring.into()));
            let _ = feed.events.send(Ok(v1::rose::ListenEvent { event }));
        }
    }

    pub fn rose_tells(&self, endpoint: usize, event: v1::rose::listen_event::Event) {
        if let Some(feed) = self.recorded().rose.get(endpoint) {
            let _ = feed.events.send(Ok(v1::rose::ListenEvent { event: Some(event) }));
        }
    }

    pub fn netrom_circuits_as(&self, established: Option<netrom::wire::Established>) {
        self.recorded().netrom_circuits_as = established;
    }

    pub fn netrom_connects(&self) -> Vec<v1::netrom::ConnectRequest> {
        self.recorded().netrom_connects.clone()
    }

    pub fn netrom_rings(&self, endpoint: usize, caller: netrom::wire::Caller) {
        let mut recorded = self.recorded();
        let ring = recorded.ring::<Netrom>(caller);
        recorded.ringing.push(Rang { endpoint, call: HandedCall::Netrom(ring.clone()) });
        if let Some(feed) = recorded.netrom.get(endpoint) {
            let event = Some(v1::netrom::listen_event::Event::Ring(ring.into()));
            let _ = feed.events.send(Ok(v1::netrom::ListenEvent { event }));
        }
    }

    pub fn rings(&self, endpoint: usize, caller: ax25::wire::Caller) {
        let ring = {
            let mut recorded = self.recorded();
            let ring = recorded.ring::<Ax25>(caller);
            recorded.ringing.push(Rang { endpoint, call: HandedCall::Ax25(ring.clone()) });
            ring
        };
        self.tells(endpoint, v1::ax25::listen_event::Event::Ring(ring.into()));
    }

    pub fn hands(&self) -> Vec<v1::HandRequest> {
        self.recorded().hands.clone()
    }

    pub fn refuse_hands(&self, reason: Option<v1::ErrorReason>) {
        self.recorded().hands_refused = reason;
    }

    fn carry<R: Send + 'static>(
        &self,
        mut from_client: Streaming<R>,
        descriptor: Bytes,
        asked: fn(R) -> Asked,
    ) {
        let recorder = self.clone();
        let mut writes = self.recorded().writes.subscribe();
        tokio::spawn(async move {
            while writes.wait_for(|writes| *writes == Writes::Taken).await.is_ok() {
                let Some(Ok(request)) = from_client.next().await else { break };
                recorder.carried(&descriptor, asked(request));
            }
        });
    }

    fn carried(&self, descriptor: &Bytes, asked: Asked) {
        let mut recorded = self.recorded();
        let on_disconnect = recorded.on_disconnect;
        let Some(line) = recorded.line_at(descriptor) else { return };
        match asked {
            Asked::Data(data) => line.written.push(data),
            Asked::Under(packet) => line.written_under.push(packet),
            Asked::Qualified(data) => line.qualified.push(data),
            Asked::Flush => line.flushes.push(line.written.len()),
            Asked::Interrupt(data) => line.interrupted(data),
            Asked::Reset(asked) => line.reset(asked),
            Asked::Set(option) => {
                line.options.push(option);
                if let Some(to_client) = &line.to_client {
                    to_client.set(option);
                }
            }
            Asked::Get => {
                if let Some(to_client) = &line.to_client {
                    to_client.option_not_live();
                }
            }
            Asked::Disconnect(clear) => {
                line.disconnects += 1;
                line.clears.push(clear);
                if let Some(to_client) = &line.to_client {
                    to_client.disconnecting();
                }
                if on_disconnect == OnDisconnect::Closes {
                    line.closes();
                }
            }
            Asked::Other => {}
        }
    }

    fn waiting(&self, descriptor: &Bytes) -> Option<Waiting> {
        self.recorded().line_at(descriptor).and_then(|line| line.stream.take())
    }

    pub fn netrom_hears(&self, endpoint: usize, datagram: crate::netrom::wire::Received) {
        let event = v1::netrom::listen_event::Event::Received(datagram.into());
        let recorded = self.recorded();
        if let Some(feed) = recorded.netrom.get(endpoint) {
            let _ = feed.events.send(Ok(v1::netrom::ListenEvent { event: Some(event) }));
        }
    }

    pub fn no_route_to(&self, nodes: Vec<crate::station::Id>) {
        self.recorded().unroutable = nodes;
    }

    pub fn refuses_longer_than(&self, longest: usize) {
        self.refuses_longer_than_each([longest]);
    }

    pub fn refuses_longer_than_each(&self, longest: impl IntoIterator<Item = usize>) {
        self.recorded().longest = longest.into_iter().collect();
    }

    pub fn end_registration(&self) {
        let mut recorded = self.recorded();
        recorded.registrations.clear();
        recorded.held_calls.clear();
        for line in &mut recorded.lines {
            line.to_client = None;
        }
        recorded.endpoints.clear();
        recorded.netrom.clear();
        recorded.rose.clear();
        recorded.arngll.clear();
        recorded.ringing.clear();
        recorded.watchers.clear();
        recorded.descriptor_socket = None;
    }
}

impl Recorder {
    pub fn watches(&self) -> Vec<v1::MonitorRequest> {
        self.recorded().watches.clone()
    }

    pub fn watching(&self) -> usize {
        self.recorded().watchers.iter().filter(|watcher| !watcher.is_closed()).count()
    }

    pub fn tests(&self) -> Vec<v1::ax25::TestRequest> {
        self.recorded().tests.clone()
    }

    pub fn answers_a_test_with(&self, tested: ax25::wire::Tested) {
        self.recorded().test_answers.push_back(tested.into());
    }

    pub fn queries(&self) -> Vec<v1::ax25::QueryRequest> {
        self.recorded().queries.clone()
    }

    pub fn answers_a_query_with(&self, queried: ax25::wire::Queried) {
        self.recorded().query_answers.push_back(queried.into());
    }

    pub fn refuse_raw_frames(&self) {
        self.recorded().refuses_raw = true;
    }

    pub fn observes(&self, event: crate::monitor::wire::Event) {
        let event = v1::MonitorEvent::from(event);
        for watcher in &self.recorded().watchers {
            let _ = watcher.send(Ok(event.clone()));
        }
    }

    fn watch(&self, asked: v1::MonitorRequest) -> Result<Events<v1::MonitorEvent>, Status> {
        let (watcher, events) = mpsc::unbounded_channel();
        let mut recorded = self.recorded();
        recorded.needs_registration()?;
        recorded.watches.push(asked);
        recorded.watchers.push(watcher);
        Ok(Box::pin(UnboundedReceiverStream::new(events)))
    }
}

type Registering = Pin<Box<dyn Stream<Item = Result<v1::RegisterReply, Status>> + Send>>;

fn registered() -> v1::RegisterReply {
    v1::RegisterReply {
        client: Some(v1::Client { descriptor: Bytes::from_static(&[1]) }),
        instance: Bytes::from_static(&[0; 16]),
        handed: None,
    }
}

fn registering(recording: Option<&Recorder>, registered: v1::RegisterReply) -> Registering {
    let Some(recorder) = recording else {
        return Box::pin(tokio_stream::once(Ok(registered)).chain(tokio_stream::pending()));
    };
    let (open, stream) = mpsc::unbounded_channel();
    let _ = open.send(Ok(registered));
    recorder.recorded().registrations.push(open);
    Box::pin(UnboundedReceiverStream::new(stream))
}

fn ports(recording: Option<&Recorder>) -> Vec<v1::Port> {
    if let Some(set) = recording.and_then(|recorder| recorder.recorded().ports.clone()) {
        return set.into_iter().map(Into::into).collect();
    }
    let vhf = "vhf".parse::<port::Name>().expect("a port name");
    vec![wire(vhf), wire(port::Name::local())]
}

impl Recorder {
    fn bind(&self, asked: &v1::BindRequest) -> Result<v1::Bound, Status> {
        let mut recorded = self.recorded();
        recorded.needs_registration()?;
        recorded.binds.push(asked.clone());
        recorded.at_the_stations_address(asked)?;
        if recorded.refuses(asked) {
            return Err(crate::packet::status::refused(
                v1::ErrorReason::InUse,
                "the name is in use",
            ));
        }
        Ok(v1::Bound { protocol: Some(recorded.bound(asked)) })
    }

    fn answer(&self, asked: v1::AnswerRequest) -> v1::AnswerReply {
        let mut recorded = self.recorded();
        let protocol = recorded.answered(&asked);
        recorded.answers.push(asked);
        v1::AnswerReply { protocol: Some(protocol) }
    }

    fn send_pkt(&self, asked: &v1::SendPktRequest) -> Result<v1::SendPktReply, Status> {
        let mut recorded = self.recorded();
        recorded.sent.push(asked.clone());
        if !recorded.routes(asked) {
            return Err(crate::packet::status::refused(v1::ErrorReason::RouteNotFound, "no route"));
        }
        recorded.fits(asked)?;
        if recorded.refuses_raw
            && matches!(asked.packet, Some(v1::send_pkt_request::Packet::Ax25Raw(_)))
        {
            let refusal = "the frame's source is not bound";
            return Err(crate::packet::status::refused(v1::ErrorReason::SourceNotBound, refusal));
        }
        let sent = match asked.packet {
            Some(v1::send_pkt_request::Packet::Netrom(_)) => {
                v1::send_pkt_reply::Protocol::Netrom(v1::netrom::Sent {})
            }
            Some(v1::send_pkt_request::Packet::Arngll(_)) => {
                let acknowledged = !recorded.unacknowledged;
                let tries = if acknowledged { 1 } else { 3 };
                v1::send_pkt_reply::Protocol::Arngll(v1::arngll::Sent { acknowledged, tries })
            }
            _ => v1::send_pkt_reply::Protocol::Ax25(v1::ax25::Sent {}),
        };
        Ok(v1::SendPktReply { protocol: Some(sent) })
    }

    pub fn figures_as(&self, figures: Option<Figures>) {
        self.recorded().figures = figures;
    }

    pub fn call_as(&self, call: Option<CallStatus>) {
        self.recorded().call = call;
    }

    fn circuit_stat(&self, asked: v1::CircuitStatRequest) -> Result<v1::CircuitStatReply, Status> {
        use v1::circuit_stat_reply::Protocol;
        use v1::circuit_stat_request::Circuit as Asked;
        let mut recorded = self.recorded();
        let protocol = match asked.circuit {
            Some(Asked::Ax25(v1::ax25::Circuit { descriptor })) => {
                let established = recorded.circuits_as.clone();
                let status = recorded.stat::<Ax25>(descriptor.clone(), established)?;
                let ended = match recorded.ended(&descriptor) {
                    Some(Ended::Ax25(closed)) => Some(closed),
                    _ => None,
                };
                Protocol::Ax25(v1::ax25::CircuitStatus { ended, ..status.into() })
            }
            Some(Asked::Rose(v1::rose::Circuit { descriptor })) => {
                let established = recorded.rose_circuits_as.clone();
                let status = recorded.stat::<Rose>(descriptor.clone(), established)?;
                let ended = match recorded.ended(&descriptor) {
                    Some(Ended::Rose(closed)) => Some(closed),
                    _ => None,
                };
                let status = CircuitStatus { call: recorded.call, ..status };
                Protocol::Rose(v1::rose::CircuitStatus { ended, ..status.into() })
            }
            Some(Asked::Netrom(v1::netrom::Circuit { descriptor })) => {
                let established = recorded.netrom_circuits_as.clone();
                let status = recorded.stat::<Netrom>(descriptor.clone(), established)?;
                let ended = match recorded.ended(&descriptor) {
                    Some(Ended::Netrom(closed)) => Some(closed),
                    _ => None,
                };
                Protocol::Netrom(v1::netrom::CircuitStatus { ended, ..status.into() })
            }
            None => return Err(Status::invalid_argument("a circuit")),
        };
        Ok(v1::CircuitStatReply { protocol: Some(protocol) })
    }
}

impl Recorder {
    async fn matches(&self, mut socket: UnixStream) -> io::Result<()> {
        let client = registered().client.unwrap_or_default().descriptor;
        let mut named = vec![0; client.len()];
        socket.read_exact(&mut named).await?;
        if named != client {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "it names no client"));
        }
        socket.writable().await?;
        let mut recorded = self.recorded();
        socket.try_write(&MATCHED)?;
        recorded.descriptor_socket = Some(socket);
        Ok(())
    }
}

impl Double {
    fn recorder(&self, what: &'static str) -> Result<&Recorder, Status> {
        self.recording.as_ref().ok_or_else(|| self.refuses(what))
    }

    fn binding(&self, asked: &v1::BindRequest) -> Result<Response<v1::Bound>, Status> {
        Ok(Response::new(self.recorder("bind")?.bind(asked)?))
    }

    fn closing(&self, asked: v1::CloseRequest) -> Result<Response<v1::CloseReply>, Status> {
        self.recorder("close")?.recorded().closes.push(asked);
        Ok(Response::new(v1::CloseReply { found: v1::Found::Live.into() }))
    }

    fn answering(&self, asked: v1::AnswerRequest) -> Result<Response<v1::AnswerReply>, Status> {
        Ok(Response::new(self.recorder("answer")?.answer(asked)))
    }

    fn sending(&self, asked: &v1::SendPktRequest) -> Result<Response<v1::SendPktReply>, Status> {
        Ok(Response::new(self.recorder("send_pkt")?.send_pkt(asked)?))
    }

    fn monitoring(
        &self,
        asked: v1::MonitorRequest,
    ) -> Result<Response<Events<v1::MonitorEvent>>, Status> {
        Ok(Response::new(self.recorder("monitor")?.watch(asked)?))
    }

    fn stating(
        &self,
        asked: v1::CircuitStatRequest,
    ) -> Result<Response<v1::CircuitStatReply>, Status> {
        Ok(Response::new(self.recorder("circuit_stat")?.circuit_stat(asked)?))
    }

    fn answer_from_recording<A, T>(
        &self,
        what: &'static str,
        asked: A,
        answer: fn(&mut Recorded, A) -> Result<T, Status>,
    ) -> Result<Response<T>, Status> {
        let recorder = self.recorder(what)?;
        self.called(what);
        answer(&mut recorder.recorded(), asked).map(Response::new)
    }

    fn configured(&self) -> Result<Response<v1::ConfigurationReply>, Status> {
        let identity =
            self.recording.as_ref().and_then(|recorder| recorder.recorded().identity.clone());
        let Some(identity) = identity else { return Err(self.refuses("configuration")) };
        self.called("configuration");
        Ok(Response::new(v1::ConfigurationReply { generation: 1, identity: Some(identity) }))
    }

    pub fn recording() -> (Self, Recorder) {
        let recorder = Recorder::default();
        (Self { called: None, recording: Some(recorder.clone()) }, recorder)
    }

    fn step(&self, what: &'static str) {
        if let Some(recorder) = &self.recording {
            recorder.recorded().steps.push(what);
        }
    }

    fn called(&self, what: &'static str) {
        if let Some(called) = &self.called {
            let _ = called.send(what);
        }
    }

    fn refuses(&self, what: &'static str) -> Status {
        self.called(what);
        Status::unimplemented(what)
    }
}

fn wire(name: port::Name) -> v1::Port {
    Port {
        name,
        offers: Offers::Wire,
        bit_rate: 1200,
        largest_frame: 330,
        largest_arngll_packet: NonZeroU16::new(330).unwrap(),
        paclen: NonZeroU16::new(256).unwrap(),
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    }
    .into()
}

#[tonic::async_trait]
impl Packet for Double {
    type RegisterStream = Pin<Box<dyn Stream<Item = Result<v1::RegisterReply, Status>> + Send>>;
    type MonitorStream = Events<v1::MonitorEvent>;

    async fn register(
        &self,
        request: Request<v1::RegisterRequest>,
    ) -> Result<Response<Self::RegisterStream>, Status> {
        self.called("register");
        self.step("register");
        let registered = match request.extensions().get::<Tie<v1::RegisterReply>>() {
            Some(tie) => tie.take().ok_or_else(|| {
                let refusal = "the connection has registered its client";
                crate::packet::status::refused(v1::ErrorReason::AlreadyOpen, refusal)
            })?,
            None => registered(),
        };
        Ok(Response::new(registering(self.recording.as_ref(), registered)))
    }

    async fn monitor(
        &self,
        request: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        self.monitoring(request.into_inner())
    }

    async fn bind(&self, request: Request<v1::BindRequest>) -> Result<Response<v1::Bound>, Status> {
        self.step("bind");
        self.binding(&request.into_inner())
    }

    async fn close(
        &self,
        request: Request<v1::CloseRequest>,
    ) -> Result<Response<v1::CloseReply>, Status> {
        self.closing(request.into_inner())
    }

    async fn answer(
        &self,
        request: Request<v1::AnswerRequest>,
    ) -> Result<Response<v1::AnswerReply>, Status> {
        self.answering(request.into_inner())
    }

    async fn reject(
        &self,
        request: Request<v1::RejectRequest>,
    ) -> Result<Response<v1::RejectReply>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("reject"));
        };
        recorder.recorded().rejects.push(request.into_inner());
        Ok(Response::new(v1::RejectReply { found: v1::Found::Live.into() }))
    }

    async fn hand(
        &self,
        request: Request<v1::HandRequest>,
    ) -> Result<Response<v1::HandReply>, Status> {
        let recorder = self.recorder("hand")?;
        let handed = recorder.recorded().hand(self.clone(), request.into_inner());
        handed.map(Response::new)
    }

    async fn abort(
        &self,
        request: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        Ok(Response::new(self.recorder("abort")?.abort(request.into_inner())))
    }

    async fn set_groups(
        &self,
        request: Request<v1::SetGroupsRequest>,
    ) -> Result<Response<v1::SetGroupsReply>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("set_groups"));
        };
        recorder.recorded().groups_set.push(request.into_inner());
        Ok(Response::new(v1::SetGroupsReply {}))
    }

    async fn send_pkt(
        &self,
        request: Request<v1::SendPktRequest>,
    ) -> Result<Response<v1::SendPktReply>, Status> {
        self.sending(&request.into_inner())
    }

    async fn circuit_stat(
        &self,
        request: Request<v1::CircuitStatRequest>,
    ) -> Result<Response<v1::CircuitStatReply>, Status> {
        self.stating(request.into_inner())
    }
}

#[tonic::async_trait]
impl Station for Double {
    async fn ports(
        &self,
        _: Request<v1::PortsRequest>,
    ) -> Result<Response<v1::PortsReply>, Status> {
        Ok(Response::new(v1::PortsReply { ports: ports(self.recording.as_ref()) }))
    }

    async fn configuration(
        &self,
        _: Request<v1::ConfigurationRequest>,
    ) -> Result<Response<v1::ConfigurationReply>, Status> {
        self.configured()
    }

    async fn neighbor_stat(
        &self,
        request: Request<v1::NeighborStatRequest>,
    ) -> Result<Response<v1::NeighborStatReply>, Status> {
        self.answer_from_recording("neighbor_stat", request.into_inner(), Recorded::neighbor_stat)
    }

    async fn route_stat(
        &self,
        request: Request<v1::RouteStatRequest>,
    ) -> Result<Response<v1::RouteStatReply>, Status> {
        self.answer_from_recording("route_stat", request.into_inner(), Recorded::route_stat)
    }

    async fn info(&self, _: Request<v1::InfoRequest>) -> Result<Response<v1::InfoReply>, Status> {
        if self.recording.is_none() {
            return Err(self.refuses("info"));
        }
        let span = |seconds| Some(prost_types::Duration { seconds, nanos: 0 });
        Ok(Response::new(v1::InfoReply {
            instance: Bytes::from_static(&[7; 16]),
            software: "packetd's double".to_owned(),
            keepalive: span(20),
            disconnect_within: span(30),
            ..Default::default()
        }))
    }

    async fn objects(
        &self,
        request: Request<v1::ObjectsRequest>,
    ) -> Result<Response<v1::ObjectsReply>, Status> {
        self.answer_from_recording("objects", request.into_inner(), |recorded, _| {
            Ok(recorded.objects())
        })
    }
}

#[tonic::async_trait]
impl Control for Double {
    async fn configure(
        &self,
        request: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        self.step("configure");
        self.answer_from_recording("configure", request.into_inner(), |recorded, asked| {
            recorded.configure(asked)
        })
    }

    async fn neighbor_add(
        &self,
        request: Request<v1::NeighborAddRequest>,
    ) -> Result<Response<v1::NeighborAddReply>, Status> {
        self.answer_from_recording("neighbor_add", request.into_inner(), Recorded::add_neighbor)
    }

    async fn neighbor_remove(
        &self,
        request: Request<v1::NeighborRemoveRequest>,
    ) -> Result<Response<v1::NeighborRemoveReply>, Status> {
        self.answer_from_recording(
            "neighbor_remove",
            request.into_inner(),
            Recorded::remove_neighbor,
        )
    }

    async fn route_add(
        &self,
        request: Request<v1::RouteAddRequest>,
    ) -> Result<Response<v1::RouteAddReply>, Status> {
        self.answer_from_recording("route_add", request.into_inner(), Recorded::add_route)
    }

    async fn route_remove(
        &self,
        request: Request<v1::RouteRemoveRequest>,
    ) -> Result<Response<v1::RouteRemoveReply>, Status> {
        self.answer_from_recording("route_remove", request.into_inner(), Recorded::remove_route)
    }

    async fn serve_clients(
        &self,
        _: Request<v1::ServeClientsRequest>,
    ) -> Result<Response<v1::ServeClientsReply>, Status> {
        self.step("serve_clients");
        let refused =
            self.recording.as_ref().and_then(|recorder| recorder.recorded().serve_clients_refused);
        if let Some(reason) = refused {
            let why = "the configuration names no socket for clients";
            return Err(crate::packet::status::refused(reason, why));
        }
        Ok(Response::new(v1::ServeClientsReply { already_served: false }))
    }

    async fn start_ports(
        &self,
        _: Request<v1::StartPortsRequest>,
    ) -> Result<Response<v1::StartPortsReply>, Status> {
        self.step("start_ports");
        Ok(Response::new(v1::StartPortsReply { already_started: false }))
    }

    async fn quiesce(
        &self,
        _: Request<v1::QuiesceRequest>,
    ) -> Result<Response<v1::QuiesceReply>, Status> {
        self.step("quiesce");
        self.answer_from_recording("quiesce", (), |recorded, ()| {
            Ok(v1::QuiesceReply { links_left: recorded.links_left })
        })
    }
}

#[tonic::async_trait]
impl v1::ax25::ax25_server::Ax25 for Double {
    type ListenStream = Events<v1::ax25::ListenEvent>;
    type ConnectStream = Events<v1::ax25::ConnectEvent>;
    type AttachStream = Events<v1::ax25::AttachEvent>;

    async fn listen(
        &self,
        request: Request<v1::ax25::ListenRequest>,
    ) -> Result<Response<Self::ListenStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("listen"));
        };
        let descriptor = request.into_inner().endpoint.map(|endpoint| endpoint.descriptor);
        listened(&mut recorder.recorded().endpoints, descriptor.as_ref())
    }

    async fn connect(
        &self,
        request: Request<v1::ax25::ConnectRequest>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("connect"));
        };
        let mut recorded = recorder.recorded();
        recorded.connects.push(request.into_inner());
        let dialing = v1::ax25::Dialing {
            dialed: Some(v1::ax25::Dialed { descriptor: recorded.descriptor(b'd') }),
            number: recorded.number(),
        };
        let dialing = v1::ax25::connect_event::Event::Dialing(dialing);
        if recorded.holds_calls {
            let (held, events) = mpsc::unbounded_channel();
            let _ = held.send(Ok(v1::ax25::ConnectEvent { event: Some(dialing) }));
            recorded.held_calls.push(Held::Ax25(held));
            return Ok(Response::new(Box::pin(UnboundedReceiverStream::new(events))));
        }
        let outcome = match recorded.line() {
            Ok(connected) => v1::ax25::connect_event::Event::Connected(connected),
            Err(failed) => v1::ax25::connect_event::Event::Failed(failed),
        };
        let events =
            [dialing, outcome].map(|event| Ok(v1::ax25::ConnectEvent { event: Some(event) }));
        Ok(Response::new(Box::pin(tokio_stream::iter(events))))
    }

    async fn attach(
        &self,
        request: Request<Streaming<v1::ax25::AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("attach"));
        };
        let mut from_client = request.into_inner();
        let first = from_client.next().await.ok_or_else(|| Status::cancelled("no attach"))??;
        let Some(v1::ax25::attach_request::Message::Attach(attach)) = first.message else {
            return Err(Status::invalid_argument("attach first"));
        };
        let descriptor = attach.circuit.map(|circuit| circuit.descriptor).unwrap_or_default();
        let Some(Waiting::Ax25(stream)) = recorder.waiting(&descriptor) else {
            return Err(Status::not_found("no such circuit"));
        };
        recorder.carry(from_client, descriptor, ax25_asked);
        Ok(Response::new(Box::pin(UnboundedReceiverStream::new(stream))))
    }

    async fn test(
        &self,
        request: Request<v1::ax25::TestRequest>,
    ) -> Result<Response<v1::ax25::TestReply>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("test"));
        };
        let answer = {
            let mut recorded = recorder.recorded();
            recorded.tests.push(request.into_inner());
            recorded.test_answers.pop_front()
        };
        match answer {
            Some(answer) => Ok(Response::new(answer)),
            None => std::future::pending().await,
        }
    }

    async fn query(
        &self,
        request: Request<v1::ax25::QueryRequest>,
    ) -> Result<Response<v1::ax25::QueryReply>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("query"));
        };
        let answer = {
            let mut recorded = recorder.recorded();
            recorded.queries.push(request.into_inner());
            recorded.query_answers.pop_front()
        };
        match answer {
            Some(answer) => Ok(Response::new(answer)),
            None => std::future::pending().await,
        }
    }
}

#[tonic::async_trait]
impl v1::rose::rose_server::Rose for Double {
    type ListenStream = Events<v1::rose::ListenEvent>;
    type ConnectStream = Events<v1::rose::ConnectEvent>;
    type AttachStream = Events<v1::rose::AttachEvent>;

    async fn listen(
        &self,
        request: Request<v1::rose::ListenRequest>,
    ) -> Result<Response<Self::ListenStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("listen"));
        };
        let descriptor = request.into_inner().endpoint.map(|endpoint| endpoint.descriptor);
        listened(&mut recorder.recorded().rose, descriptor.as_ref())
    }

    async fn connect(
        &self,
        request: Request<v1::rose::ConnectRequest>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("connect"));
        };
        let mut recorded = recorder.recorded();
        recorded.rose_connects.push(request.into_inner());
        let dialing = v1::rose::Dialing {
            dialed: Some(v1::rose::Dialed { descriptor: recorded.descriptor(b'd') }),
            number: recorded.number(),
        };
        let dialing = v1::rose::connect_event::Event::Dialing(dialing);
        if recorded.holds_calls {
            let (held, events) = mpsc::unbounded_channel();
            let _ = held.send(Ok(v1::rose::ConnectEvent { event: Some(dialing) }));
            recorded.held_calls.push(Held::Rose(held));
            return Ok(Response::new(Box::pin(UnboundedReceiverStream::new(events))));
        }
        let outcome = match recorded.rose_line() {
            Ok(connected) => v1::rose::connect_event::Event::Connected(connected),
            Err(failed) => v1::rose::connect_event::Event::Failed(failed),
        };
        let events =
            [dialing, outcome].map(|event| Ok(v1::rose::ConnectEvent { event: Some(event) }));
        Ok(Response::new(Box::pin(tokio_stream::iter(events))))
    }

    async fn attach(
        &self,
        request: Request<Streaming<v1::rose::AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("attach"));
        };
        let mut from_client = request.into_inner();
        let first = from_client.next().await.ok_or_else(|| Status::cancelled("no attach"))??;
        let Some(v1::rose::attach_request::Message::Attach(attach)) = first.message else {
            return Err(Status::invalid_argument("attach first"));
        };
        let descriptor = attach.circuit.map(|circuit| circuit.descriptor).unwrap_or_default();
        let Some(Waiting::Rose(stream)) = recorder.waiting(&descriptor) else {
            return Err(Status::not_found("no such circuit"));
        };
        recorder.carry(from_client, descriptor, rose_asked);
        Ok(Response::new(Box::pin(UnboundedReceiverStream::new(stream))))
    }
}

#[tonic::async_trait]
impl v1::netrom::netrom_server::Netrom for Double {
    type ListenStream = Events<v1::netrom::ListenEvent>;
    type ConnectStream = Events<v1::netrom::ConnectEvent>;
    type AttachStream = Events<v1::netrom::AttachEvent>;

    async fn listen(
        &self,
        request: Request<v1::netrom::ListenRequest>,
    ) -> Result<Response<Self::ListenStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("listen"));
        };
        let descriptor = request.into_inner().endpoint.map(|endpoint| endpoint.descriptor);
        listened(&mut recorder.recorded().netrom, descriptor.as_ref())
    }

    async fn connect(
        &self,
        request: Request<v1::netrom::ConnectRequest>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("connect"));
        };
        let mut recorded = recorder.recorded();
        let asked = request.into_inner();
        let routed = recorded.routes_to(asked.dial.as_ref());
        recorded.netrom_connects.push(asked);
        let dialing = v1::netrom::Dialing {
            dialed: Some(v1::netrom::Dialed { descriptor: recorded.descriptor(b'd') }),
            number: recorded.number(),
        };
        let dialing = v1::netrom::connect_event::Event::Dialing(dialing);
        if routed && recorded.holds_calls {
            let (held, events) = mpsc::unbounded_channel();
            let _ = held.send(Ok(v1::netrom::ConnectEvent { event: Some(dialing) }));
            recorded.held_calls.push(Held::Netrom(held));
            return Ok(Response::new(Box::pin(UnboundedReceiverStream::new(events))));
        }
        let outcome = if routed { recorded.netrom_line() } else { Err(netrom_unrouted()) };
        let outcome = match outcome {
            Ok(connected) => v1::netrom::connect_event::Event::Connected(connected),
            Err(failed) => v1::netrom::connect_event::Event::Failed(failed),
        };
        let events =
            [dialing, outcome].map(|event| Ok(v1::netrom::ConnectEvent { event: Some(event) }));
        Ok(Response::new(Box::pin(tokio_stream::iter(events))))
    }

    async fn attach(
        &self,
        request: Request<Streaming<v1::netrom::AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("attach"));
        };
        let mut from_client = request.into_inner();
        let first = from_client.next().await.ok_or_else(|| Status::cancelled("no attach"))??;
        let Some(v1::netrom::attach_request::Message::Attach(attach)) = first.message else {
            return Err(Status::invalid_argument("attach first"));
        };
        let descriptor = attach.circuit.map(|circuit| circuit.descriptor).unwrap_or_default();
        let Some(Waiting::Netrom(stream)) = recorder.waiting(&descriptor) else {
            return Err(Status::not_found("no such circuit"));
        };
        recorder.carry(from_client, descriptor, netrom_asked);
        Ok(Response::new(Box::pin(UnboundedReceiverStream::new(stream))))
    }
}

impl Held {
    fn connect(&self, recorded: &mut Recorded) {
        match self {
            Self::Ax25(held) => {
                let outcome = match recorded.line() {
                    Ok(connected) => v1::ax25::connect_event::Event::Connected(connected),
                    Err(failed) => v1::ax25::connect_event::Event::Failed(failed),
                };
                let _ = held.send(Ok(v1::ax25::ConnectEvent { event: Some(outcome) }));
            }
            Self::Netrom(held) => {
                let outcome = match recorded.netrom_line() {
                    Ok(connected) => v1::netrom::connect_event::Event::Connected(connected),
                    Err(failed) => v1::netrom::connect_event::Event::Failed(failed),
                };
                let _ = held.send(Ok(v1::netrom::ConnectEvent { event: Some(outcome) }));
            }
            Self::Rose(held) => {
                let outcome = match recorded.rose_line() {
                    Ok(connected) => v1::rose::connect_event::Event::Connected(connected),
                    Err(failed) => v1::rose::connect_event::Event::Failed(failed),
                };
                let _ = held.send(Ok(v1::rose::ConnectEvent { event: Some(outcome) }));
            }
        }
    }
}

#[tonic::async_trait]
impl v1::arngll::arngll_server::Arngll for Double {
    type ListenStream = Events<v1::arngll::ListenEvent>;

    async fn listen(
        &self,
        request: Request<v1::arngll::ListenRequest>,
    ) -> Result<Response<Self::ListenStream>, Status> {
        let Some(recorder) = &self.recording else {
            return Err(self.refuses("listen"));
        };
        let descriptor = request.into_inner().endpoint.map(|endpoint| endpoint.descriptor);
        listened(&mut recorder.recorded().arngll, descriptor.as_ref())
    }
}

pub async fn serve_at(double: Double) -> crate::dial::Address {
    serve_on(double, TcpListener::bind("127.0.0.1:0").await.unwrap())
}

pub fn serve_on(double: Double, listener: TcpListener) -> crate::dial::Address {
    let address = listener.local_addr().unwrap().into();
    tokio::spawn(clients(double).serve_with_incoming(TcpListenerStream::new(listener)));
    address
}

fn clients(double: Double) -> Router {
    let double = Arc::new(double);
    tonic::transport::Server::builder()
        .add_service(PacketServer::from_arc(double.clone()))
        .add_service(v1::ax25::ax25_server::Ax25Server::from_arc(double.clone()))
        .add_service(v1::netrom::netrom_server::NetromServer::from_arc(double.clone()))
        .add_service(v1::rose::rose_server::RoseServer::from_arc(double.clone()))
        .add_service(v1::arngll::arngll_server::ArngllServer::from_arc(double.clone()))
        .add_service(StationServer::from_arc(double))
}

pub fn channel(double: Double) -> Channel {
    let (served, dialed) = tokio::io::duplex(64 * 1024);
    let incoming = tokio_stream::once(Ok::<_, io::Error>(served));
    tokio::spawn(clients(double).serve_with_incoming(incoming));
    crate::dial::over(dialed)
}

pub fn connection(double: Double, handed: Option<HandedCall>) -> OwnedFd {
    let (served, passed) = std::os::unix::net::UnixStream::pair().unwrap();
    let registered = v1::RegisterReply { handed: handed.map(Into::into), ..registered() };
    let served = Tied::new(handover::stream(served.into()).unwrap(), registered);
    let incoming = tokio_stream::once(Ok::<_, io::Error>(served));
    tokio::spawn(clients(double).serve_with_incoming(incoming));
    passed.into()
}

pub fn serve_descriptors(double: Double, at: &crate::dial::SocketPath) {
    let recorder = double.recording.expect("only a double that records hands calls over");
    let listener = crate::listen::bind_unix(at.path()).unwrap();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            if let Err(why) = recorder.matches(socket).await {
                ::log::debug!("a descriptor socket is not matched to a client: {why}");
            }
        }
    });
}

pub async fn serve_control(double: Double, at: &crate::dial::SocketPath) {
    let double = Arc::new(double);
    let listen = crate::listen::Listen::Unix(at.path().to_owned());
    let bound = crate::listen::bind(&listen).await.unwrap();
    let control = tonic::transport::Server::builder()
        .add_service(ControlServer::from_arc(double.clone()))
        .add_service(StationServer::from_arc(double));
    tokio::spawn(crate::listen::serve(bound.incoming(), control));
}
