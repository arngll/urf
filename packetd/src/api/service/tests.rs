// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroU16;

use bytes::Bytes;
use futures_util::FutureExt;
use packet_api::v1::control_server::Control as _;
use packet_api::v1::station_server::Station as _;
use protocol::ax25::state::{Configured, NegotiatedParams};
use tokio::sync::oneshot;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::metadata::BinaryMetadataValue;
use tonic_health::server::HealthReporter;
use urf::ax25;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::dial::SocketPath;
use urf::flexnet;
use urf::listen::Listen;
use urf::netrom::Alias;
use urf::netrom::codec::nodes::Nodes;
use urf::netrom::routing::Quality;
use urf::packet::calls::{self, Call, Cause, Connected, Outcome, Protocol, Reject, Ring, Ringing};
use urf::packet::link::{Framing, Link, Medium, Mode, Modulation};
use urf::packet::wire::{Bounded, Settings, Via};
use urf::rose::Address as X121;
use urf::rose::codec::packet::{Cause as ClearCause, Lci};
use urf::station::testing::id;
use urf::station::wire as station_wire;
use urf::station::wire::{CLIENT_KEY, Client};
use urf::station::{self, Ssid, SsidRange};
use urf_protocol::ax25::{ControlField, Final, Modulus, Pid, Poll, UnnumberedKind};

use super::super::client_socket::ClientSocket;
use super::super::rings::Rings;
use super::super::route;
use super::*;
use crate::acks::Elapsing;
use crate::identity::StaticRoute;
use crate::listener::{Incoming, Kind};
use crate::served::{Abandoning, Decision, Held};
use crate::session;
use crate::switch::{IfLinked, LinkKey, Owner};

mod addresses;
mod asking;
mod attached;
mod calls_only;
mod client;
mod control;
mod dama;
mod digipeater;
mod every_pid;
mod flexnet_calls;
mod handing;
mod info;
mod modes;
mod monitor;
mod neighbors;
mod objects;
mod packets;
mod routes;
mod stream;

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);
const SOON: Duration = Duration::from_secs(5);
const CLIENTS: &str = "clients.sock";
const CONTROL: &str = "control.sock";
const DESCRIPTORS: &str = "descriptors.sock";

type Started = mpsc::UnboundedReceiver<(Duration, oneshot::Sender<()>)>;

struct Manual(mpsc::UnboundedSender<(Duration, oneshot::Sender<()>)>);

impl Timer for Manual {
    fn elapse(&self, after: Duration) -> Elapsing {
        let (fire, fired) = oneshot::channel();
        let _ = self.0.send((after, fire));
        Box::pin(async move {
            if fired.await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }
}

struct Station {
    service: Service,
    switch: switch::Handle,
    stack: Arc<Stack>,
    dir: tempfile::TempDir,
    vhf: crossbeam_channel::Receiver<crate::port::Leaving>,
    registrations: Mutex<Vec<(Client, Events<v1::RegisterReply>)>>,
    answers: Started,
    acks: Started,
    relaying: mpsc::Receiver<crate::arngll::Relaying>,
}

fn station_with(netrom: bool, rose: bool) -> Station {
    station_broadcasting(netrom.then_some(Duration::from_secs(300)), rose)
}

fn station_broadcasting(netrom: Option<Duration>, rose: bool) -> Station {
    station_over(netrom, rose, |vhf| vhf)
}

fn station_over(
    netrom: Option<Duration>,
    rose: bool,
    as_configured: impl FnOnce(port::Mac) -> port::Mac,
) -> Station {
    let station = waiting_station_over(netrom, rose, false, as_configured, true);
    station.stack.start_ports();
    station
}

fn station_with_flexnet_and(netrom: bool, rose: bool) -> Station {
    let netrom = netrom.then_some(Duration::from_secs(300));
    let station = waiting_station_over(netrom, rose, true, |vhf| vhf, true);
    station.stack.start_ports();
    station
}

fn waiting_station_over(
    netrom: Option<Duration>,
    rose: bool,
    flexnet: bool,
    as_configured: impl FnOnce(port::Mac) -> port::Mac,
    has_client_socket: bool,
) -> Station {
    let dir = tempfile::tempdir().unwrap();
    let client = has_client_socket.then(|| crate::config::Client {
        address: Listen::Unix(dir.path().join(CLIENTS)),
        descriptors: Some(SocketPath::new(dir.path().join(DESCRIPTORS)).unwrap()),
    });
    let (vhf_tx, vhf) = crossbeam_channel::unbounded();
    let (uhf_tx, _uhf) = crossbeam_channel::unbounded();
    let ports = BTreeMap::from([
        (VHF, Arc::new(as_configured(port::Mac::station_for_tests("vhf", "NJ7P", vhf_tx)))),
        (UHF, Arc::new(port::Mac::station_for_tests("uhf", "NJ7P", uhf_tx))),
    ]);
    let netrom_tap = switch::Tap::default();
    let rose_tap = switch::Tap::default();
    let flexnet_tap = switch::Tap::default();
    let taps = [
        netrom.map(|_| (Owner::Netrom, netrom_tap.clone())),
        rose.then_some((Owner::Rose, rose_tap.clone())),
        flexnet.then_some((Owner::Flexnet, flexnet_tap.clone())),
    ];
    let taps = switch::Taps(taps.into_iter().flatten().collect());
    let (switch, management) = switch::Handle::waiting(Arc::new(ports), id("NJ7P"));
    let (relaying_tx, relaying) = mpsc::channel(1);
    let switch = switch.with_taps(taps).with_relaying(relaying_tx);
    let managed = switch.clone();
    std::thread::spawn(move || switch::run_management(&management, managed));
    let netrom = netrom.map(|interval| {
        let mut netrom = stack::tests::netrom(netrom_tap);
        netrom.config.broadcast_interval = interval;
        netrom
    });
    let stack = Arc::new(Stack::new(
        switch.clone(),
        netrom,
        rose.then(|| stack::tests::rose(rose_tap)),
        flexnet.then_some(flexnet_tap),
    ));
    let (answer_timer, answers) = mpsc::unbounded_channel();
    let (ack_timer, acks) = mpsc::unbounded_channel();
    let timers =
        Timers { answer: Arc::new(Manual(answer_timer)), ack: Arc::new(Manual(ack_timer)) };
    let clients = ClientSocket::at(client, HealthReporter::new());
    let channels = Channels::default();
    let service =
        Service::start(switch.clone(), Arc::clone(&stack), timers, clients, channels).unwrap();
    let registrations = Mutex::default();
    Station { service, switch, stack, dir, vhf, registrations, answers, acks, relaying }
}

fn station() -> Station {
    station_with(false, false)
}

fn from<T>(client: &Client, message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert_bin(CLIENT_KEY, BinaryMetadataValue::from_bytes(client.as_ref()));
    request
}

impl Station {
    async fn registered(&self) -> Client {
        let request = Request::new(v1::RegisterRequest {});
        let mut registration = self.service.register(request).await.unwrap().into_inner();
        let client =
            Registered::try_from(registration.next().await.unwrap().unwrap()).unwrap().client;
        self.registrations.lock().push((client.clone(), registration));
        client
    }

    fn leaves(&self, client: &Client) {
        self.registrations.lock().retain(|(registered, _)| registered != client);
    }

    async fn bind(
        &self,
        client: &Client,
        protocol: v1::bind_request::Protocol,
    ) -> Result<v1::bound::Protocol, Status> {
        let request = from(client, v1::BindRequest { protocol: Some(protocol) });
        Ok(self.service.bind(request).await?.into_inner().protocol.unwrap())
    }

    async fn bind_ax25(&self, client: &Client, asked: Bind<Ax25>) -> Result<Bound<Ax25>, Status> {
        match self.bind(client, v1::bind_request::Protocol::Ax25(asked.into())).await? {
            v1::bound::Protocol::Ax25(bound) => Ok(bound.try_into().unwrap()),
            other => panic!("bound {other:?}"),
        }
    }

    async fn bind_datagrams(&self, client: &Client, call: &str) -> Result<Bound<Netrom>, Status> {
        let families = netrom::wire::Families::new([netrom::wire::ClientFamily::IP]).unwrap();
        self.bind_netrom_name(client, netrom::wire::Name::Datagrams { node: id(call), families })
            .await
    }

    async fn bind_netrom(
        &self,
        client: &Client,
        call: &str,
        aliases: &[&str],
    ) -> Result<Bound<Netrom>, Status> {
        let advertise = aliases
            .iter()
            .map(|alias| netrom::wire::Advertisement {
                alias: Alias::new(alias).unwrap(),
                quality: Quality::new(200).unwrap(),
            })
            .collect();
        self.bind_netrom_name(client, netrom::wire::Name::Station { id: id(call), advertise }).await
    }

    async fn bind_calls_only(&self, client: &Client) -> Result<Bound<Netrom>, Status> {
        self.bind_netrom_name(client, netrom::wire::Name::CallsOnly).await
    }

    async fn bind_netrom_name(
        &self,
        client: &Client,
        name: netrom::wire::Name,
    ) -> Result<Bound<Netrom>, Status> {
        let asked = Bind::<Netrom> { name, backlog: None, answer_time: None };
        match self.bind(client, v1::bind_request::Protocol::Netrom(asked.into())).await? {
            v1::bound::Protocol::Netrom(bound) => Ok(bound.try_into().unwrap()),
            other => panic!("bound {other:?}"),
        }
    }

    async fn listen_netrom(
        &self,
        client: &Client,
        endpoint: &Endpoint<Netrom>,
    ) -> Result<Events<v1::netrom::ListenEvent>, Status> {
        let endpoint = Some(endpoint.clone().into());
        let request = from(client, v1::netrom::ListenRequest { endpoint });
        Ok(netrom_server::Netrom::listen(&self.service, request).await?.into_inner())
    }

    async fn answers_netrom(
        &self,
        client: &Client,
        call: &str,
        aliases: &[&str],
    ) -> Events<v1::netrom::ListenEvent> {
        let bound = self.bind_netrom(client, call, aliases).await.unwrap();
        self.listen_netrom(client, &bound.endpoint).await.unwrap()
    }

    async fn close(
        &self,
        client: &Client,
        endpoint: v1::close_request::Endpoint,
    ) -> Result<Found, Status> {
        let request = from(client, v1::CloseRequest { endpoint: Some(endpoint) });
        Ok(self.service.close(request).await?.into_inner().found.into())
    }

    async fn close_ax25(&self, client: &Client, of: &Endpoint<Ax25>) -> Result<Found, Status> {
        self.close(client, v1::close_request::Endpoint::Ax25(of.clone().into())).await
    }

    async fn listen(
        &self,
        client: &Client,
        endpoint: &Endpoint<Ax25>,
    ) -> Result<Events<v1::ax25::ListenEvent>, Status> {
        let endpoint = Some(endpoint.clone().into());
        let request = from(client, v1::ax25::ListenRequest { endpoint });
        Ok(ax25_server::Ax25::listen(&self.service, request).await?.into_inner())
    }

    async fn answer(
        &self,
        client: &Client,
        protocol: v1::answer_request::Protocol,
    ) -> Result<v1::answer_reply::Protocol, Status> {
        let request = from(client, v1::AnswerRequest { protocol: Some(protocol) });
        Ok(self.service.answer(request).await?.into_inner().protocol.unwrap())
    }

    async fn answer_ax25(
        &self,
        client: &Client,
        ringing: &Ringing<Ax25>,
    ) -> Result<Outcome<Ax25>, Status> {
        self.answer_ax25_with(client, ringing, vec![]).await
    }

    async fn answer_ax25_with(
        &self,
        client: &Client,
        ringing: &Ringing<Ax25>,
        options: Vec<ax25::wire::Setting>,
    ) -> Result<Outcome<Ax25>, Status> {
        let options = Settings::new(options).unwrap();
        let answer = calls::Answer { ringing: ringing.clone(), options };
        match self.answer(client, v1::answer_request::Protocol::Ax25(answer.into())).await? {
            v1::answer_reply::Protocol::Ax25(answered) => Ok(answered.try_into().unwrap()),
            other => panic!("answered {other:?}"),
        }
    }

    async fn reject(
        &self,
        client: &Client,
        protocol: v1::reject_request::Protocol,
    ) -> Result<Found, Status> {
        let request = from(client, v1::RejectRequest { protocol: Some(protocol) });
        Ok(self.service.reject(request).await?.into_inner().found.into())
    }

    async fn reject_ax25(&self, client: &Client, ringing: &Ringing<Ax25>) -> Result<Found, Status> {
        let reject = Reject::<Ax25> { call: Call::Ringing(ringing.clone()), clear: None };
        self.reject(client, v1::reject_request::Protocol::Ax25(reject.into())).await
    }

    async fn ringing(
        &self,
        client: &Client,
    ) -> (Endpoint<Ax25>, Events<v1::ax25::ListenEvent>, Ringing<Ax25>) {
        let bound = self.bind_ax25(client, ax25("KZ2X-7")).await.unwrap();
        let mut events = self.listen(client, &bound.endpoint).await.unwrap();
        self.hears(&sabm("N7LEM", "KZ2X-7"));
        let ring: Ring<Ax25> = rung(&mut events).await;
        (bound.endpoint, events, ring.ringing)
    }

    fn text_on_a_layer_3_link(&self) -> session::Attachment {
        let (attachment, session) = session::attach();
        let up = segmenting_v20(256);
        attachment.room().unwrap().expect("room").send(session::Received::Connected(up));
        assert!(self.switch.listeners().offer(riding(session)).is_ok());
        attachment
    }

    fn hears(&self, frame: &Frame) {
        self.switch.route_frame(VHF, &frame.encode());
    }

    async fn sends(&self) -> (station::Id, UnnumberedKind) {
        let deadline = tokio::time::Instant::now() + SOON;
        loop {
            if let Ok(bytes) = self.vhf.try_recv() {
                let frame = Frame::parse(&bytes).unwrap();
                let ControlField::U { kind, .. } = frame.control() else {
                    panic!("sent {frame:?}");
                };
                return (*frame.dst_id(), kind);
            }
            assert!(tokio::time::Instant::now() < deadline, "nothing was sent");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

fn ax25(call: &str) -> Bind<Ax25> {
    let name = ax25::wire::Name::new(id(call).into(), vec![]);
    Bind { name, backlog: None, answer_time: None }
}

pub(super) fn listing(call: &str, pids: &[u8]) -> Bind<Ax25> {
    let pids = pids.iter().map(|&pid| ax25::wire::ClientPid::try_from(pid).unwrap());
    let listed = ax25::wire::Listed { pids: ax25::wire::Pids::new(pids).unwrap(), peers: vec![] };
    let role = ax25::wire::Role::Station { station: id(call).into(), lists: Some(listed) };
    let name = ax25::wire::Name { role, ..ax25(call).name };
    Bind { name, ..ax25(call) }
}

fn on(ports: &[&str], mut bind: Bind<Ax25>) -> Bind<Ax25> {
    bind.name.ports = ports.iter().map(|name| name.parse::<port::Name>().unwrap()).collect();
    bind
}

fn sabm(from: &str, to: &str) -> Frame {
    Frame::command_u(id(to), id(from), Unnumbered::Sabm, Poll::Poll)
}

fn disc(from: &str, to: &str) -> Frame {
    Frame::command_u(id(to), id(from), Unnumbered::Disc, Poll::Poll)
}

fn vhf() -> Link {
    let mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    Link {
        port: "vhf".parse::<port::Name>().unwrap(),
        medium: Medium::Radio(Some(mode)),
        bit_rate: 1200,
        largest_frame: 256,
    }
}

fn caller(remote: &str, local: &str) -> ax25::wire::Caller {
    ax25::wire::Caller {
        remote: id(remote),
        local: id(local),
        via: Via::DIRECT,
        link: vhf(),
        version: Some(ax25::wire::Version::V2_0),
        rides_link: false,
        pid: ax25::wire::ClientPid::TEXT,
        behind: Via::DIRECT,
    }
}

async fn next<P, W>(events: &mut Events<W>) -> ListenEvent<P>
where
    P: Protocol,
    ListenEvent<P>: TryFrom<W, Error = Malformed>,
{
    let event = tokio::time::timeout(SOON, events.next()).await.expect("an event");
    event.expect("the stream goes on").unwrap().try_into().unwrap()
}

async fn rung<P, W>(events: &mut Events<W>) -> Ring<P>
where
    P: Protocol,
    ListenEvent<P>: TryFrom<W, Error = Malformed>,
{
    match next(events).await {
        ListenEvent::Ring(ring) => ring,
        other => panic!("{other:?} is not a ring"),
    }
}

async fn over<W>(events: &mut Events<W>) -> Option<ErrorReason> {
    let last = tokio::time::timeout(SOON, events.next()).await.expect("the stream ends");
    let reason = last.map(|event| match event {
        Ok(_) => panic!("the stream goes on"),
        Err(status) => reason(&status),
    });
    if reason.is_some() {
        assert!(events.next().await.is_none());
    }
    reason
}

fn reason(status: &Status) -> ErrorReason {
    status::reason(status).unwrap_or_else(|| panic!("{status:?} gives no reason"))
}

fn too_long(status: &Status) -> (ErrorReason, Option<usize>, &str) {
    (reason(status), status::largest_packet(status), status.message())
}

#[tokio::test]
async fn registering_names_the_client_once_and_every_other_request_needs_one() {
    let station = station();
    let request = Request::new(v1::RegisterRequest {});
    let mut registration = station.service.register(request).await.unwrap().into_inner();
    let registered = Registered::try_from(registration.next().await.unwrap().unwrap()).unwrap();
    assert_eq!(registered.instance, station.service.0.clients.instance());
    assert_eq!(registered.handed, None);
    assert!(registration.next().now_or_never().is_none(), "it stays open and says no more");
    let request = Request::new(v1::BindRequest { protocol: None });
    let refused = station.service.bind(request).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
}

#[tokio::test]
async fn bind_grants_no_less_than_the_default_and_no_more_than_the_longest() {
    let station = station();
    let client = station.registered().await;
    let granted = async |backlog: Option<u32>, seconds: Option<u64>| {
        let asked = Bind {
            backlog: backlog.map(|n| Bounded::new(n).unwrap()),
            answer_time: seconds.map(Duration::from_secs),
            ..ax25("KZ2X-7")
        };
        let bound = station.bind_ax25(&client, asked).await.unwrap();
        (bound.backlog, bound.answer_time.as_secs())
    };
    assert_eq!(granted(None, None).await, (16, 5));
    assert_eq!(granted(Some(1024), Some(1)).await, (1024, 5));
    assert_eq!(granted(Some(1), Some(20)).await, (1, 20));
    assert_eq!(granted(None, Some(3600)).await, (16, 300));
}

#[tokio::test]
async fn a_port_or_protocol_the_station_lacks_is_refused() {
    let station = station();
    let client = station.registered().await;
    let refused = station.bind_ax25(&client, on(&["vhf", "hf"], ax25("KZ2X"))).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NoSuchPort);
    assert_eq!(refused.message(), "ax25.name.ports[1]: there is no port hf");
    let refused = station.bind_netrom(&client, "KZ2X", &[]).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
}

#[tokio::test]
async fn two_clients_bind_one_address_one_listing_pids() {
    let station = station();
    let [one, two, three] =
        [station.registered().await, station.registered().await, station.registered().await];
    station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    station.bind_ax25(&two, listing("KZ2X-7", &[0xCC, 0xCD])).await.unwrap();
    let refused = station.bind_ax25(&three, listing("KZ2X-7", &[0xCC])).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    let refused = station.bind_ax25(&three, ax25("KZ2X-7")).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
}

#[tokio::test]
async fn a_call_or_an_answer_under_a_pid_another_client_lists_is_refused() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let text = station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&one, &text.endpoint).await.unwrap();
    station.bind_ax25(&two, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let ip = ax25::wire::Setting::Pid(ax25::wire::ClientPid::try_from(0xCC).unwrap());

    let options = Settings::new(vec![ip.clone()]).unwrap();
    let dial = ax25::wire::Dial { options, ..to_w1aw() };
    let Err(refused) = station.connect_ax25(&one, &text.endpoint, dial).await else {
        panic!("the call was placed");
    };
    assert_eq!(reason(&refused), ErrorReason::InUse);

    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    let refused = station.answer_ax25_with(&one, &ring.ringing, vec![ip]).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
}

#[tokio::test]
async fn flexnets_pid_is_a_clients_unless_the_station_does_flexnet() {
    let station = station();
    let client = station.registered().await;
    station.bind_ax25(&client, listing("KZ2X-7", &[0xCE])).await.unwrap();

    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    let malformed = |refused: Status| (reason(&refused), refused.message().to_owned());
    let expected = (ErrorReason::Malformed, "pid: 0xCE is the provider's (FlexNet)".to_owned());
    let bound = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC, 0xCE])).await;
    assert_eq!(malformed(bound.unwrap_err()), expected);
    let pid = ax25::wire::ClientPid::try_from(0xCE).unwrap();
    let options = Settings::new(vec![ax25::wire::Setting::Pid(pid)]).unwrap();
    let dial = ax25::wire::Dial { options, ..to_w1aw() };
    let dialed = station.dial_ax25(&client, "KZ2X-7", dial).await;
    assert_eq!(malformed(dialed.err().unwrap()), expected);
    let ui = ax25::wire::Send { pid, ..packets::packet("KZ2X-7", "W1AW", b"0! ") };
    assert_eq!(malformed(station.sends_ui(&client, ui).await.unwrap_err()), expected);
}

#[tokio::test]
async fn a_connect_names_a_pid_its_endpoint_lists() {
    let station = station();
    let client = station.registered().await;
    let ip = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let pid = |pid: u8| ax25::wire::Setting::Pid(ax25::wire::ClientPid::try_from(pid).unwrap());

    for (options, why) in [
        (vec![], "dial.options: the endpoint lists PIDs and the call names none of them"),
        (vec![pid(0x06)], "dial.options: 0x06 is not a PID the endpoint lists"),
    ] {
        let dial = ax25::wire::Dial { options: Settings::new(options).unwrap(), ..to_w1aw() };
        let Err(refused) = station.connect_ax25(&client, &ip.endpoint, dial).await else {
            panic!("the call was placed");
        };
        assert_eq!((reason(&refused), refused.message()), (ErrorReason::Malformed, why));
    }

    let v20 = ax25::wire::Setting::Version(ax25::wire::Version::V2_0);
    let dial =
        ax25::wire::Dial { options: Settings::new(vec![v20, pid(0xCC)]).unwrap(), ..to_w1aw() };
    let mut events = station.connect_ax25(&client, &ip.endpoint, dial).await.unwrap();
    dialing::<Ax25, _>(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&Frame::response_u(id("KZ2X-7"), id("W1AW"), Unnumbered::Ua, Final::Final));
    let circuit = connected(outcome::<Ax25, _>(&mut events).await);
    assert_eq!(circuit.established.effective.pid, 0xCC);
}

#[tokio::test]
async fn a_datagram_endpoint_is_bound_at_the_nodes_address_beside_the_stations_own() {
    let station = station_with(true, false);
    let [stationd, ipgated, other] =
        [station.registered().await, station.registered().await, station.registered().await];
    station.configure(&other, netrom_at(&["NJ7P-9"]), None).await.unwrap();
    station.bind_netrom(&stationd, "NJ7P", &[]).await.unwrap();
    station.bind_datagrams(&ipgated, "NJ7P").await.unwrap();
    let refused = station.bind_datagrams(&other, "NJ7P").await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    let refused = station.bind_datagrams(&other, "NJ7P-9").await.unwrap_err();
    assert_eq!(
        (reason(&refused), refused.message()),
        (
            ErrorReason::Malformed,
            "netrom.name.station: a name that lists families is the node's address"
        )
    );
}

#[tokio::test]
async fn a_datagram_is_sent_only_from_an_endpoint_that_lists_its_family_and_only_where_there_is_a_route()
 {
    let station = station_with(true, false);
    let (ipgated, other) = (station.registered().await, station.registered().await);
    station.configure(&other, netrom_at(&[]), None).await.unwrap();
    station.bind_datagrams(&ipgated, "NJ7P").await.unwrap();
    let datagram = netrom::wire::Send {
        source: id("NJ7P"),
        destination: id("W1AW"),
        family: netrom::wire::ClientFamily::IP,
        info: Bytes::from_static(b"ip"),
    };
    let send = |client| {
        let request = from(
            client,
            v1::SendPktRequest {
                packet: Some(v1::send_pkt_request::Packet::Netrom(datagram.clone().into())),
            },
        );
        station.service.send_pkt(request)
    };
    let refused = send(&other).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::SourceNotBound);
    let refused = send(&ipgated).await.unwrap_err();
    assert_eq!(
        (reason(&refused), refused.message()),
        (ErrorReason::RouteNotFound, "there is no route to W1AW")
    );
}

#[tokio::test]
async fn a_datagram_too_long_for_one_frame_toward_its_node_is_refused_with_the_most_that_goes() {
    let station = station_over(Some(Duration::from_secs(300)), false, |vhf| {
        vhf.with_params(NegotiatedParams::from(Configured {
            max_info_len: NonZeroU16::new(178).unwrap(),
            ..Default::default()
        }))
    });
    let ipgated = station.registered().await;
    station.configure(&ipgated, netrom_at(&[]), None).await.unwrap();
    station.bind_datagrams(&ipgated, "NJ7P").await.unwrap();
    let quality = Quality::new(200);
    let route = StaticRoute { neighbor: id("W1AW"), port: VHF, quality, inp3: None };
    station.stack.router().unwrap().lock(route);
    let send = |length| {
        let datagram = netrom::wire::Send {
            source: id("NJ7P"),
            destination: id("W1AW"),
            family: netrom::wire::ClientFamily::IP,
            info: Bytes::from(vec![0; length]),
        };
        let packet = Some(v1::send_pkt_request::Packet::Netrom(datagram.into()));
        station.service.send_pkt(from(&ipgated, v1::SendPktRequest { packet }))
    };
    send(158).await.unwrap();
    let refused = send(159).await.unwrap_err();
    let why = "netrom.info: 159 bytes is more than the 158 of a frame toward W1AW";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(158), why));
}

#[tokio::test]
async fn a_name_is_one_clients_until_it_closes_the_endpoint() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let bound = station.bind_ax25(&one, on(&["vhf"], ax25("KZ2X-7"))).await.unwrap();
    let refused = station.bind_ax25(&two, ax25("KZ2X-7")).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    station.bind_ax25(&two, on(&["uhf"], ax25("KZ2X-7"))).await.unwrap();
    let open = station::Pattern { callsign: id("KZ2X").callsign(), ssid: None };
    let catch_all = Bind { name: ax25::wire::Name::new(open, vec![]), ..ax25("KZ2X") };
    station.bind_ax25(&two, catch_all).await.unwrap();

    assert_eq!(station.close_ax25(&one, &bound.endpoint).await.unwrap(), Found::Live);
    station.bind_ax25(&two, ax25("KZ2X-7")).await.unwrap();
}

#[tokio::test]
async fn close_says_what_it_found_and_refuses_only_what_was_never_this_clients() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let bound = station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    let refused = station.close_ax25(&two, &bound.endpoint).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);
    assert_eq!(station.close_ax25(&one, &bound.endpoint).await.unwrap(), Found::Live);
    assert_eq!(station.close_ax25(&one, &bound.endpoint).await.unwrap(), Found::Ended);
    let refused = station.listen(&one, &bound.endpoint).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Ended);

    let elsewhere = self::station();
    let other = elsewhere.registered().await;
    let found = elsewhere.close_ax25(&other, &bound.endpoint).await.unwrap();
    assert_eq!(found, Found::StaleInstance);
}

#[tokio::test]
async fn a_call_rings_unacknowledged_until_its_answer_time_and_is_then_refused() {
    let mut station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller, caller("N7LEM", "KZ2X-7"));
    let (answer_time, run_out) = station.answers.recv().await.unwrap();
    assert_eq!(answer_time, Duration::from_secs(5));
    assert!(station.vhf.is_empty());

    run_out.send(()).unwrap();
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Unanswered(ring.ringing));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_caller_that_gives_up_has_abandoned_its_call() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    station.hears(&disc("N7LEM", "KZ2X-7"));
    let gave_up = Cause::Protocol(ax25::wire::Ended::Disconnected);
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Abandoned(ring.ringing, gave_up));
}

#[tokio::test]
async fn closing_an_endpoint_rejects_what_rings_on_it_and_ends_its_stream() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    station.close_ax25(&client, &bound.endpoint).await.unwrap();
    let closed = Cause::Local(Local::EndpointClosed);
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Abandoned(ring.ringing, closed));
    assert_eq!(over(&mut events).await, None);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
}

#[tokio::test]
async fn a_client_whose_registration_ends_loses_its_endpoints_and_what_rings_on_them() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let bound = station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&one, &bound.endpoint).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    station.leaves(&one);
    let gone = Cause::Local(Local::OwnerGone);
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Abandoned(ring.ringing, gone));
    assert_eq!(over(&mut events).await, None);
    station.bind_ax25(&two, ax25("KZ2X-7")).await.unwrap();
}

#[tokio::test]
async fn a_client_is_refused_everything_once_its_registration_has_ended() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    station.leaves(&client);
    let refused = station.listen(&client, &bound.endpoint).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
}

fn over_afsk(version: ax25::wire::Version) -> ax25::wire::Established {
    ax25::wire::Established {
        remote: id("N7LEM"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        effective: ax25::wire::Effective {
            version: Some(version),
            modulus: Some(Modulus::Mod8),
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xF0,
            compression: false,
        },
        largest_packet: 256,
        link: vhf(),
    }
}

fn connected<P: Protocol>(outcome: Outcome<P>) -> Connected<P> {
    match outcome {
        Outcome::Connected(connected) => connected,
        Outcome::Failed(why) => panic!("failed: {why:?}"),
    }
}

#[tokio::test]
async fn answering_a_call_acknowledges_it_and_gives_the_client_its_circuit() {
    let station = station();
    let client = station.registered().await;
    let (endpoint, mut events, ringing) = station.ringing(&client).await;
    assert!(station.vhf.is_empty());
    let circuit = connected(station.answer_ax25(&client, &ringing).await.unwrap());
    assert_eq!(circuit.established, over_afsk(ax25::wire::Version::V2_0));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));

    let refused = station.answer_ax25(&client, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Ended);
    assert_eq!(station.reject_ax25(&client, &ringing).await.unwrap(), Found::Connected);
    station.close_ax25(&client, &endpoint).await.unwrap();
    assert_eq!(over(&mut events).await, None);
    assert!(station.vhf.is_empty(), "a circuit outlives the endpoint it was answered from");

    station.leaves(&client);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Disc));
}

fn xid(from: &str, to: &str) -> Frame {
    let parameters = [
        0x82, 0x80, 0x00, 0x13, 0x02, 0x02, 0x21, 0x00, 0x03, 0x03, 0x82, 0xA4, 0x02, 0x06, 0x02,
        0x08, 0x00, 0x08, 0x01, 0x02, 0x0A, 0x01, 0x05,
    ];
    let asked = Frame::command_u(id(to), id(from), Unnumbered::Xid, Poll::Poll);
    let mut raw = asked.encode().to_vec();
    raw.extend_from_slice(&parameters);
    Frame::parse(&raw).unwrap()
}

#[tokio::test]
async fn a_station_that_negotiates_first_is_answered_and_rings_when_it_calls() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&xid("N7LEM", "KZ2X-7"));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Xid));
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller, caller("N7LEM", "KZ2X-7"));
    assert!(station.vhf.is_empty());
    let circuit = connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
    let afsk = over_afsk(ax25::wire::Version::V2_0);
    let effective = ax25::wire::Effective { window: 2, ..afsk.effective };
    let expected = ax25::wire::Established { effective, ..afsk };
    assert_eq!(circuit.established, expected);
}

#[tokio::test]
async fn a_negotiated_call_is_refused_or_given_up_as_any_other_is() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&xid("N7LEM", "KZ2X-7"));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Xid));
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(station.reject_ax25(&client, &ring.ringing).await.unwrap(), Found::Live);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));

    station.hears(&xid("VK2DOT", "KZ2X-7"));
    assert_eq!(station.sends().await, (id("VK2DOT"), UnnumberedKind::Xid));
    station.hears(&sabm("VK2DOT", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    station.hears(&disc("VK2DOT", "KZ2X-7"));
    let gave_up = Cause::Protocol(ax25::wire::Ended::Disconnected);
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Abandoned(ring.ringing, gave_up));
    assert_eq!(station.sends().await, (id("VK2DOT"), UnnumberedKind::Dm));
}

#[tokio::test]
async fn a_circuit_whose_answer_is_no_longer_waited_for_is_disconnected() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _events, ringing) = station.ringing(&client).await;
    {
        let mut answer = std::pin::pin!(station.answer_ax25(&client, &ringing));
        assert!(answer.as_mut().now_or_never().is_none());
    }
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn rejecting_a_call_refuses_it_once() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, mut events, ringing) = station.ringing(&client).await;
    assert_eq!(station.reject_ax25(&client, &ringing).await.unwrap(), Found::Live);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
    assert_eq!(station.reject_ax25(&client, &ringing).await.unwrap(), Found::Ended);
    let refused = station.answer_ax25(&client, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Ended);
    assert!(station.vhf.is_empty());

    station.hears(&sabm("VK2DOT", "KZ2X-7"));
    let next: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(next.caller, caller("VK2DOT", "KZ2X-7"));
}

#[tokio::test]
async fn an_answer_that_comes_too_late_is_refused_and_the_stream_has_said_why() {
    let mut station = station();
    let client = station.registered().await;
    let (endpoint, mut events, unanswered) = station.ringing(&client).await;
    station.answers.recv().await.unwrap().1.send(()).unwrap();
    let event = ListenEvent::<Ax25>::Unanswered(unanswered.clone());
    assert_eq!(next(&mut events).await, event);

    station.hears(&sabm("VK2DOT", "KZ2X-7"));
    let abandoned: Ring<Ax25> = rung(&mut events).await;
    station.hears(&disc("VK2DOT", "KZ2X-7"));
    let gave_up = Cause::Protocol(ax25::wire::Ended::Disconnected);
    let event = ListenEvent::<Ax25>::Abandoned(abandoned.ringing.clone(), gave_up);
    assert_eq!(next(&mut events).await, event);

    station.hears(&sabm("W7AAA", "KZ2X-7"));
    let closed: Ring<Ax25> = rung(&mut events).await;
    station.close_ax25(&client, &endpoint).await.unwrap();
    let released = Cause::Local(Local::EndpointClosed);
    let event = ListenEvent::<Ax25>::Abandoned(closed.ringing.clone(), released);
    assert_eq!(next(&mut events).await, event);

    for ringing in [unanswered, abandoned.ringing, closed.ringing] {
        let refused = station.answer_ax25(&client, &ringing).await.unwrap_err();
        assert_eq!(reason(&refused), ErrorReason::Ended);
        assert_eq!(station.reject_ax25(&client, &ringing).await.unwrap(), Found::Ended);
    }
}

#[tokio::test]
async fn a_call_is_answered_and_rejected_only_by_the_client_it_rings_for() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let (_endpoint, _events, ringing) = station.ringing(&one).await;
    let refused = station.answer_ax25(&two, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);
    let refused = station.reject_ax25(&two, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);

    let elsewhere = self::station();
    let other = elsewhere.registered().await;
    let refused = elsewhere.answer_ax25(&other, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::StaleInstance);
    assert_eq!(elsewhere.reject_ax25(&other, &ringing).await.unwrap(), Found::StaleInstance);
    connected(station.answer_ax25(&one, &ringing).await.unwrap());
}

#[tokio::test]
async fn a_call_beyond_the_backlog_is_refused_and_reported() {
    let station = station();
    let client = station.registered().await;
    let one = Bind { backlog: Bounded::new(1), ..ax25("KZ2X-7") };
    let bound = station.bind_ax25(&client, one).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let _: Ring<Ax25> = rung(&mut events).await;
    station.hears(&sabm("VK2DOT", "KZ2X-7"));
    let refused = ListenEvent::<Ax25>::Refused(caller("VK2DOT", "KZ2X-7"));
    assert_eq!(next(&mut events).await, refused);
    assert_eq!(station.sends().await, (id("VK2DOT"), UnnumberedKind::Dm));
}

#[tokio::test]
async fn a_call_is_dropped_until_its_endpoint_is_listened_on() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    assert!(station.vhf.is_empty(), "nothing is sent in reply");
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&sabm("VK2DOT", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller, caller("VK2DOT", "KZ2X-7"));
}

#[tokio::test]
async fn an_endpoint_is_listened_on_once_and_released_when_its_stream_ends() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let bound = station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&one, &bound.endpoint).await.unwrap();
    let refused = station.listen(&one, &bound.endpoint).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::AlreadyOpen);
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let _: Ring<Ax25> = rung(&mut events).await;

    drop(events);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
    let refused = station.listen(&one, &bound.endpoint).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Ended);
    station.bind_ax25(&two, ax25("KZ2X-7")).await.unwrap();
}

#[tokio::test]
async fn a_circuit_answered_outlives_the_listen_it_rang_on() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, events, ringing) = station.ringing(&client).await;
    let up = connected(station.answer_ax25(&client, &ringing).await.unwrap());
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
    drop(events);
    assert!(station.vhf.is_empty());
    let mut near = station.attach_ax25(&client, &up.circuit).await.unwrap();
    station.hears(&disc("N7LEM", "KZ2X-7"));
    assert_eq!(near.reads().await, closed(Cause::Protocol(ax25::wire::Ended::Disconnected)));
}

fn riding(session: session::Session) -> Incoming {
    riding_under(session, ax25::wire::ClientPid::TEXT)
}

fn riding_under(session: session::Session, pid: ax25::wire::ClientPid) -> Incoming {
    Incoming::Link {
        key: LinkKey::between(VHF, "N7LEM", "KZ2X-7"),
        mode: None,
        via: vec![],
        modulus: Modulus::Mod8,
        session,
        rides_link: true,
        pid,
    }
}

#[tokio::test]
async fn text_on_a_layer_3_link_rings_and_is_counted_when_nobody_answers() {
    let mut station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let (attachment, session) = session::attach();
    let text = Bytes::from_static(b"hello");
    let room = attachment.room().unwrap().expect("room");
    room.send(session::Received::Data { pid: Pid::NoLayer3, data: text });
    assert!(station.switch.listeners().offer(riding(session)).is_ok());
    let ring: Ring<Ax25> = rung(&mut events).await;
    let expected = ax25::wire::Caller { rides_link: true, ..caller("N7LEM", "KZ2X-7") };
    assert_eq!(ring.caller, expected);
    station.answers.recv().await.unwrap().1.send(()).unwrap();
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Unanswered(ring.ringing));
    let discards = station.switch.discarded().total();
    assert_eq!((discards.count, discards.bytes), (1, 5));
}

#[tokio::test]
async fn a_call_under_a_listed_pid_rides_the_link_and_says_its_pid() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let (attachment, session) = session::attach();
    let up = segmenting_v20(32_639);
    let ip = Bytes::from_static(b"ip");
    for said in [
        session::Received::Connected(up),
        session::Received::Data { pid: Pid::from(0xCC), data: ip.clone() },
    ] {
        attachment.room().unwrap().expect("room").send(said);
    }
    let pid = ax25::wire::ClientPid::try_from(0xCC).unwrap();
    assert!(station.switch.listeners().offer(riding_under(session, pid)).is_ok());
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(
        ring.caller,
        ax25::wire::Caller { rides_link: true, pid, ..caller("N7LEM", "KZ2X-7") }
    );

    let circuit = connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    assert_eq!(circuit.established.effective.pid, 0xCC);
    assert_eq!(circuit.established.largest_packet, 32_639);
    assert!(station.vhf.is_empty());
    let mut attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    assert_eq!(attached.reads().await, calls::AttachEvent::Data(ip));
}

#[tokio::test]
async fn a_call_under_a_listed_pid_is_answered_under_that_pid_and_no_other() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC, 0xCD])).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let (attachment, session) = session::attach();
    let up = segmenting_v20(32_639);
    attachment.room().unwrap().expect("room").send(session::Received::Connected(up));
    let [ip, arp] = [0xCC, 0xCD].map(|pid| ax25::wire::ClientPid::try_from(pid).unwrap());
    assert!(station.switch.listeners().offer(riding_under(session, ip)).is_ok());
    let ring: Ring<Ax25> = rung(&mut events).await;
    let under = |pid| vec![ax25::wire::Setting::Pid(pid)];
    let refused = station.answer_ax25_with(&client, &ring.ringing, under(arp)).await;
    assert_eq!(reason(&refused.unwrap_err()), ErrorReason::NotLive);
    let link = std::thread::spawn(move || {
        let asked = attachment.requests().recv().map(session::Request::from);
        let Ok(session::Request::Ax25(tuning)) = asked else { panic!("not an option: {asked:?}") };
        let ask = tuning.ask.clone();
        tuning.answer(None);
        (ask, attachment)
    });
    let answered = station.answer_ax25_with(&client, &ring.ringing, under(ip)).await;
    assert_eq!(connected(answered.unwrap()).established.effective.pid, 0xCC);
    let (asked, _attachment) = link.join().unwrap();
    assert_eq!(asked, session::Ask::Set(ax25::wire::Setting::Pid(ip)));
}

#[tokio::test]
async fn a_pid_circuits_stream_says_how_many_packets_it_lost() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let (attachment, session) = session::attach();
    let up = segmenting_v20(32_639);
    let ip = Bytes::from_static(b"ip");
    for said in [
        session::Received::Connected(up),
        session::Received::Dropped { count: 3 },
        session::Received::Data { pid: Pid::from(0xCC), data: ip.clone() },
    ] {
        attachment.room().unwrap().expect("room").send(said);
    }
    let pid = ax25::wire::ClientPid::try_from(0xCC).unwrap();
    assert!(station.switch.listeners().offer(riding_under(session, pid)).is_ok());
    let ring: Ring<Ax25> = rung(&mut events).await;
    let circuit = connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    let mut attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    assert_eq!(attached.reads().await, calls::AttachEvent::Dropped(3));
    assert_eq!(attached.reads().await, calls::AttachEvent::Data(ip));
}

#[tokio::test]
async fn answering_text_on_a_layer_3_link_takes_the_link_as_it_is() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let (attachment, session) = session::attach();
    let up = segmenting_v20(256);
    let text = Bytes::from_static(b"hello");
    for said in [
        session::Received::Connected(up),
        session::Received::Data { pid: Pid::NoLayer3, data: text },
    ] {
        attachment.room().unwrap().expect("room").send(said);
    }
    assert!(station.switch.listeners().offer(riding(session)).is_ok());
    let ring: Ring<Ax25> = rung(&mut events).await;
    let circuit = connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    assert_eq!(circuit.established, over_afsk(ax25::wire::Version::V2_0));
    assert_eq!(station.switch.discarded().total().count, 0);
    assert!(station.vhf.is_empty());
    assert!(attachment.room().is_ok(), "the client holds the link's session");
}

fn at_most(n1: u32, window: u32, paclen: u32) -> Vec<ax25::wire::Setting> {
    vec![
        ax25::wire::Setting::N1(Bounded::new(n1).unwrap()),
        ax25::wire::Setting::Window(Bounded::new(window).unwrap()),
        ax25::wire::Setting::Paclen(Bounded::new(paclen).unwrap()),
    ]
}

#[tokio::test]
async fn options_given_with_an_answer_are_in_force_from_the_start() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _events, ringing) = station.ringing(&client).await;
    let answered = station.answer_ax25_with(&client, &ringing, at_most(128, 2, 64)).await;
    let circuit = connected(answered.unwrap());
    let afsk = over_afsk(ax25::wire::Version::V2_0);
    let effective = ax25::wire::Effective { window: 2, n1: 128, paclen: 64, ..afsk.effective };
    let expected = ax25::wire::Established { effective, largest_packet: 128, ..afsk };
    assert_eq!(circuit.established, expected);
}

#[tokio::test]
async fn options_given_with_an_answer_go_no_further_than_what_an_xid_settled() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&xid("N7LEM", "KZ2X-7"));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Xid));
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    let answered = station.answer_ax25_with(&client, &ring.ringing, at_most(128, 7, 2048)).await;
    let circuit = connected(answered.unwrap());
    let afsk = over_afsk(ax25::wire::Version::V2_0);
    let effective = ax25::wire::Effective { window: 2, n1: 128, paclen: 128, ..afsk.effective };
    let expected = ax25::wire::Established { effective, largest_packet: 128, ..afsk };
    assert_eq!(circuit.established, expected);
}

#[tokio::test]
async fn a_call_is_placed_by_its_route_with_its_options_and_disconnected_when_given_up() {
    let station = station();
    let options = vec![ax25::wire::Setting::Version(ax25::wire::Version::V2_0)];
    let dial = ax25::wire::Dial {
        destination: id("W1AW"),
        ssid: None,
        via: Via::DIRECT,
        port: Some("vhf".parse::<port::Name>().unwrap()),
        mode: None,
        options: Settings::new(options).unwrap(),
        behalf: None,
    };
    let ports = [route::Port {
        num: VHF,
        address: None,
        described: station.switch.mac(VHF).unwrap().described(),
    }];
    let way = route::Route::of(id("KZ2X-7"), &dial, false, &ports, &[], None).unwrap();
    let session =
        way.place(&station.switch, id("KZ2X-7"), &dial, None, None, IfLinked::Ride).unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    drop(session);
    let answer = Frame::response_u(id("KZ2X-7"), id("W1AW"), Unnumbered::Ua, Final::Final);
    station.hears(&answer);
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn an_option_only_setup_can_settle_is_refused_on_a_layer_3_link_and_the_call_rings_on() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let attachment = station.text_on_a_layer_3_link();
    let ring: Ring<Ax25> = rung(&mut events).await;
    let n1 = ax25::wire::Setting::N1(Bounded::new(128).unwrap());
    let version = ax25::wire::Setting::Version(ax25::wire::Version::V2_0);
    for setup in [version, n1, ax25::wire::Setting::Compression(true)] {
        let refused = station.answer_ax25_with(&client, &ring.ringing, vec![setup]).await;
        assert_eq!(reason(&refused.unwrap_err()), ErrorReason::NotLive);
    }
    let link = std::thread::spawn(move || {
        let requests = attachment.requests().clone();
        let asked = requests.iter().take(2).map(session::Request::from);
        let set = asked.map(|request| match request {
            session::Request::Ax25(tuning) => {
                let ask = tuning.ask.clone();
                let session::Ask::Set(setting) = ask.clone() else { panic!("not set: {ask:?}") };
                tuning.answer(Some(setting));
                ask
            }
            request => panic!("not an option: {request:?}"),
        });
        (set.collect::<Vec<_>>(), attachment)
    });
    let live = vec![
        ax25::wire::Setting::Paclen(Bounded::new(64).unwrap()),
        ax25::wire::Setting::Window(Bounded::new(2).unwrap()),
    ];
    let answered = station.answer_ax25_with(&client, &ring.ringing, live.clone()).await;
    let circuit = connected(answered.unwrap());
    let (set, _attachment) = link.join().unwrap();
    assert_eq!(set, live.into_iter().map(session::Ask::Set).collect::<Vec<_>>());
    let afsk = over_afsk(ax25::wire::Version::V2_0);
    let effective = ax25::wire::Effective { paclen: 64, window: 2, ..afsk.effective };
    assert_eq!(circuit.established, ax25::wire::Established { effective, ..afsk });
}

#[tokio::test]
async fn a_caller_that_hangs_up_behind_more_than_is_kept_for_it_is_still_heard() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let (attachment, session) = session::attach();
    assert!(station.switch.listeners().offer(riding(session)).is_ok());
    let ring: Ring<Ax25> = rung(&mut events).await;
    for _ in 0..2 {
        while let Some(room) = attachment.room().unwrap() {
            let text = Bytes::from_static(b"hello");
            room.send(session::Received::Data { pid: Pid::NoLayer3, data: text });
        }
        tokio::task::yield_now().await;
    }
    attachment.send_closed(session::Closed::Normal);
    let gave_up = Cause::Protocol(ax25::wire::Ended::Disconnected);
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Abandoned(ring.ringing, gave_up));
    let discards = station.switch.discarded().total();
    assert_eq!((discards.count, discards.bytes), (16, 80));
}

fn held<S: Send + 'static>() -> (Held<S>, Abandoning) {
    Held::new(drop)
}

#[tokio::test]
async fn a_netrom_call_says_who_calls_and_through_whom() {
    let mut station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-7"]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-7", &[]).await.unwrap();
    assert_eq!((bound.backlog, bound.answer_time), (16, Duration::from_secs(30)));
    let endpoint = Some(bound.endpoint.into());
    let request = from(&client, v1::netrom::ListenRequest { endpoint });
    let listening = netrom_server::Netrom::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let (held, abandoning) = held();
    let call = Incoming::Circuit {
        node: id("N7LEM"),
        user: id("VK2DOT-5"),
        dialled: id("KZ2X-7"),
        window: 4,
        through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
        held,
    };
    assert!(station.switch.listeners().offer(call).is_ok());
    let ring: Ring<Netrom> = rung(&mut events).await;
    let expected = netrom::wire::Caller {
        remote: netrom::wire::Address { node: id("N7LEM"), user: id("VK2DOT-5") },
        local: id("KZ2X-7"),
        window: 4,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W7AAA"),
            link: vhf(),
            local: id("KZ2X"),
        },
    };
    assert_eq!(ring.caller, expected);
    assert_eq!(station.answers.recv().await.unwrap().0, Duration::from_secs(30));
    drop(abandoning);
    let stopping = Cause::Local(Local::Stopping);
    let abandoned = ListenEvent::<Netrom>::Abandoned(ring.ringing, stopping);
    assert_eq!(next(&mut events).await, abandoned);
}

#[tokio::test]
async fn a_rose_call_that_is_cleared_carries_the_cause() {
    let mut station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    let name = rose::wire::Name::new(rose::wire::Station { address, ax25: id("KZ2X-7") });
    let asked = Bind::<Rose> { name: name.clone(), backlog: None, answer_time: None };
    let bound = station.bind(&client, v1::bind_request::Protocol::Rose(asked.into())).await;
    let Ok(v1::bound::Protocol::Rose(bound)) = bound else { panic!("bound {bound:?}") };
    let request = from(&client, v1::rose::ListenRequest { endpoint: bound.endpoint });
    let listening = rose_server::Rose::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let calling = "3100201002".parse::<X121>().unwrap();
    let (held, abandoning) = held();
    let call = Incoming::Rose {
        called: address,
        ax25: Some(id("KZ2X-7")),
        calling,
        user: Some(id("VK2DOT")),
        via: vec![id("W7BBB")],
        called_via: vec![id("W7CCC"), id("W7DDD")],
        through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
        lci: Lci::try_from(9).unwrap(),
        random_number: Some(0x01A5),
        held,
        user_data: Default::default(),
    };
    assert!(station.switch.listeners().offer(call).is_ok());
    let ring: Ring<Rose> = rung(&mut events).await;
    let expected = rose::wire::Caller {
        remote: rose::wire::Party { address: calling, ax25: Some(id("VK2DOT")) },
        local: rose::wire::Party { address, ax25: Some(id("KZ2X-7")) },
        via: Via::new(vec![id("W7BBB")]).unwrap(),
        called_via: Via::new(vec![id("W7CCC"), id("W7DDD")]).unwrap(),
        through: ax25::wire::NeighborLinked {
            neighbor: id("W7AAA"),
            link: vhf(),
            local: id("KZ2X"),
        },
        lci: Lci::try_from(9).unwrap(),
        random_number: Some(0x01A5),
        user_data: Default::default(),
    };
    assert_eq!(ring.caller, expected);
    assert_eq!(station.answers.recv().await.unwrap().0, Duration::from_secs(60));
    abandoning.abandon(session::Closed::Cleared {
        cause: ClearCause::OutOfOrder,
        diagnostic: 3,
        failed_at: None,
        local: false,
    });
    let cleared = Cause::Protocol(rose::wire::Cleared {
        cause: rose::wire::Cause { cause: 0x09, diagnostic: 3 },
        local: false,
        failed_at: None,
    });
    assert_eq!(next(&mut events).await, ListenEvent::<Rose>::Abandoned(ring.ringing, cleared));
}

fn rose_address_alone(address: X121) -> v1::bind_request::Protocol {
    let name = rose::wire::Name::Station { address, ax25: None, identifiers: None };
    v1::bind_request::Protocol::Rose(Bind::<Rose> { name, backlog: None, answer_time: None }.into())
}

#[tokio::test]
async fn a_rose_endpoint_that_names_no_callsign_rings_with_the_callsign_called() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    let bound = station.bind(&client, rose_address_alone(address)).await;
    let Ok(v1::bound::Protocol::Rose(bound)) = bound else { panic!("bound {bound:?}") };
    let request = from(&client, v1::rose::ListenRequest { endpoint: bound.endpoint });
    let listening = rose_server::Rose::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let calling = "3100201002".parse::<X121>().unwrap();
    let (held, _abandoning) = held();
    let call = Incoming::Rose {
        called: address,
        ax25: Some(id("KZ2X-9")),
        calling,
        user: Some(id("VK2DOT")),
        via: vec![],
        called_via: vec![],
        through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
        lci: Lci::try_from(9).unwrap(),
        random_number: None,
        held,
        user_data: Default::default(),
    };
    assert!(station.switch.listeners().offer(call).is_ok());
    let ring: Ring<Rose> = rung(&mut events).await;
    let expected = rose::wire::Caller {
        remote: rose::wire::Party { address: calling, ax25: Some(id("VK2DOT")) },
        local: rose::wire::Party { address, ax25: Some(id("KZ2X-9")) },
        via: Via::DIRECT,
        called_via: Via::DIRECT,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W7AAA"),
            link: vhf(),
            local: id("KZ2X"),
        },
        lci: Lci::try_from(9).unwrap(),
        random_number: None,
        user_data: Default::default(),
    };
    assert_eq!(ring.caller, expected);
}

#[tokio::test]
async fn a_rose_call_that_gives_no_callsigns_rings_without_them() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    let bound = station.bind(&client, rose_address_alone(address)).await;
    let Ok(v1::bound::Protocol::Rose(bound)) = bound else { panic!("bound {bound:?}") };
    let request = from(&client, v1::rose::ListenRequest { endpoint: bound.endpoint });
    let listening = rose_server::Rose::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let calling = "3100201002".parse::<X121>().unwrap();
    let (held, _abandoning) = held();
    let call = Incoming::Rose {
        called: address,
        ax25: None,
        calling,
        user: None,
        via: vec![],
        called_via: vec![],
        through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
        lci: Lci::try_from(9).unwrap(),
        random_number: None,
        held,
        user_data: Default::default(),
    };
    assert!(station.switch.listeners().offer(call).is_ok());
    let ring: Ring<Rose> = rung(&mut events).await;
    assert_eq!(ring.caller.remote, rose::wire::Party { address: calling, ax25: None });
    assert_eq!(ring.caller.local, rose::wire::Party { address, ax25: None });
}

#[tokio::test]
async fn a_rose_address_alone_is_one_clients_and_a_callsign_there_another_clients() {
    let station = station_with(false, true);
    let (one, two) = (station.registered().await, station.registered().await);
    station.configure(&one, rose_alone(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    station.bind(&one, rose_address_alone(address)).await.unwrap();
    let refused = station.bind(&two, rose_address_alone(address)).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    station.bind_rose(&two, rose::wire::Station { address, ax25: id("KZ2X-7") }).await.unwrap();
    let elsewhere = "2043651002".parse::<X121>().unwrap();
    station.bind(&two, rose_address_alone(elsewhere)).await.unwrap();
}

#[tokio::test]
async fn a_rose_endpoint_that_names_no_callsign_places_no_calls() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    let bound = station.bind(&client, rose_address_alone(address)).await;
    let Ok(v1::bound::Protocol::Rose(bound)) = bound else { panic!("bound {bound:?}") };
    let endpoint = Bound::<Rose>::try_from(bound).unwrap().endpoint;
    let dial = rose::wire::Dial {
        destination: "3100201002".parse::<X121>().unwrap(),
        called: Some(id("VK2DOT")),
        via: rose::wire::Digipeaters::DIRECT,
        options: Settings::default(),
        user_data: Default::default(),
    };
    let asked = ConnectRequest::<Rose> { endpoint, dial };
    let placed = rose_server::Rose::connect(&station.service, from(&client, asked.into())).await;
    let refused = placed.err().expect("the call was placed");
    assert_eq!(
        (reason(&refused), refused.message()),
        (ErrorReason::Malformed, "endpoint: an endpoint that names no callsign places no calls")
    );
}

type Deciding<S> = (Held<S>, Abandoning, crossbeam_channel::Receiver<Decision<S>>);

fn decided<S: Send + std::fmt::Debug + 'static>() -> Deciding<S> {
    let (decide, decisions) = crossbeam_channel::bounded(1);
    let (held, abandoning) = Held::new(move |decision| drop(decide.send(decision)));
    (held, abandoning, decisions)
}

fn accepts<S: Send + 'static>(
    decisions: crossbeam_channel::Receiver<Decision<S>>,
    up: session::Established,
) -> std::thread::JoinHandle<session::Attachment> {
    std::thread::spawn(move || {
        let Ok(Decision::Accept(reply, _)) = decisions.recv() else { panic!("not accepted") };
        let (attachment, session) = session::attach();
        attachment.room().unwrap().expect("room").send(session::Received::Connected(up));
        reply.send(Some(session));
        attachment
    })
}

#[tokio::test]
async fn a_netrom_call_is_answered_with_the_options_its_answer_gives() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-7"]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-7", &[]).await.unwrap();
    let request =
        from(&client, v1::netrom::ListenRequest { endpoint: Some(bound.endpoint.into()) });
    let listening = netrom_server::Netrom::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let (held, abandoning, decisions) = decided();
    let call = Incoming::Circuit {
        node: id("N7LEM"),
        user: id("VK2DOT-5"),
        dialled: id("KZ2X-7"),
        window: 4,
        through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
        held,
    };
    assert!(station.switch.listeners().offer(call).is_ok());
    let ring: Ring<Netrom> = rung(&mut events).await;
    let options = Settings::new(vec![
        netrom::wire::Setting::N2(Bounded::new(3).unwrap()),
        netrom::wire::Setting::Idle(None),
    ]);
    let options = options.unwrap();
    let answer = calls::Answer::<Netrom> { ringing: ring.ringing, options: options.clone() };
    let answer = v1::answer_request::Protocol::Netrom(answer.into());
    let decided = std::thread::spawn(move || {
        let Ok(Decision::Accept(_, settings)) = decisions.recv() else { panic!("not accepted") };
        drop(abandoning);
        settings
    });
    let _ = station.answer(&client, answer).await.unwrap();
    assert_eq!(decided.join().unwrap(), options);
}

#[tokio::test]
async fn a_netrom_call_answered_says_the_window_accepted_and_its_neighbor_now() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-7"]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-7", &[]).await.unwrap();
    let request =
        from(&client, v1::netrom::ListenRequest { endpoint: Some(bound.endpoint.into()) });
    let listening = netrom_server::Netrom::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let (held, _abandoning, decisions) = decided();
    let call = Incoming::Circuit {
        node: id("N7LEM"),
        user: id("VK2DOT-5"),
        dialled: id("KZ2X-7"),
        window: 4,
        through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
        held,
    };
    assert!(station.switch.listeners().offer(call).is_ok());
    let ring: Ring<Netrom> = rung(&mut events).await;
    let accepting = accepts(
        decisions,
        session::Established::Netrom {
            window: std::num::NonZeroU8::new(2).unwrap(),
            through: Some(LinkKey::between(VHF, "W7BBB", "KZ2X")),
        },
    );
    let answer = calls::Answer { ringing: ring.ringing, options: Settings::default() };
    let answer = v1::answer_request::Protocol::Netrom(answer.into());
    let answered = station.answer(&client, answer).await.unwrap();
    let v1::answer_reply::Protocol::Netrom(answered) = answered else { panic!("{answered:?}") };
    let expected = netrom::wire::Established {
        remote: netrom::wire::Address { node: id("N7LEM"), user: id("VK2DOT-5") },
        local: netrom::wire::Address { node: id("KZ2X-7"), user: id("KZ2X-7") },
        window: 2,
        largest_packet: 32_639,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W7BBB"),
            link: vhf(),
            local: id("KZ2X"),
        },
    };
    assert_eq!(connected::<Netrom>(answered.try_into().unwrap()).established, expected);
    accepting.join().unwrap();
}

#[tokio::test]
async fn a_rose_call_is_rejected_with_the_cause_given_or_the_stations_own() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    let calling = "3100201002".parse::<X121>().unwrap();
    let name = rose::wire::Name::new(rose::wire::Station { address, ax25: id("KZ2X-7") });
    let asked = Bind::<Rose> { name: name.clone(), backlog: None, answer_time: None };
    let bound = station.bind(&client, v1::bind_request::Protocol::Rose(asked.into())).await;
    let Ok(v1::bound::Protocol::Rose(bound)) = bound else { panic!("bound {bound:?}") };
    let request = from(&client, v1::rose::ListenRequest { endpoint: bound.endpoint });
    let listening = rose_server::Rose::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let ringing = async |held: Held<rose::wire::Setting>,
                         events: &mut Events<v1::rose::ListenEvent>| {
        let call = Incoming::Rose {
            called: address,
            ax25: Some(id("KZ2X-7")),
            calling,
            user: Some(id("VK2DOT")),
            via: vec![],
            called_via: vec![],
            through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
            lci: Lci::try_from(9).unwrap(),
            random_number: None,
            held,
            user_data: Default::default(),
        };
        assert!(station.switch.listeners().offer(call).is_ok());
        let ring: Ring<Rose> = rung(events).await;
        ring.ringing
    };
    for (clear, expected) in [
        (
            Some(rose::wire::Cause { cause: 0x01, diagnostic: 7 }),
            Some(session::Clear { cause: ClearCause::NumberBusy, diagnostic: 7 }),
        ),
        (None, None),
    ] {
        let (held, _abandoning, decisions) = decided();
        let call = Call::Ringing(ringing(held, &mut events).await);
        let reject = v1::reject_request::Protocol::Rose(Reject::<Rose> { call, clear }.into());
        assert_eq!(station.reject(&client, reject).await.unwrap(), Found::Live);
        let Ok(Decision::Refuse(given)) = decisions.try_recv() else { panic!("not refused") };
        assert_eq!(given, expected);
    }

    let (held, _abandoning, decisions) = decided();
    let ringing = ringing(held, &mut events).await;
    let lci = urf::rose::codec::packet::Lci::try_from(5).unwrap();
    let through = LinkKey::between(VHF, "W7AAA", "KZ2X");
    let up = session::Established::Rose { lci, through, largest_packet: 32_636 };
    let accepting = accepts(decisions, up);
    let answer = calls::Answer { ringing, options: Settings::default() };
    let answer = v1::answer_request::Protocol::Rose(answer.into());
    let answered = station.answer(&client, answer).await.unwrap();
    let v1::answer_reply::Protocol::Rose(answered) = answered else { panic!("{answered:?}") };
    let expected = rose::wire::Established {
        remote: rose::wire::Party { address: calling, ax25: Some(id("VK2DOT")) },
        local: rose::wire::Party { address, ax25: Some(id("KZ2X-7")) },
        lci: 5,
        largest_packet: 32_636,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W7AAA"),
            link: vhf(),
            local: id("KZ2X"),
        },
    };
    assert_eq!(connected::<Rose>(answered.try_into().unwrap()).established, expected);
    accepting.join().unwrap();
}

#[tokio::test]
async fn an_alias_is_advertised_for_one_callsign_and_never_the_nodes_own() {
    let station = station_with(true, false);
    let client = station.registered().await;
    let further = ["KZ2X-7", "KZ2X-8", "KZ2X-9"];
    station.configure(&client, netrom_at(&further), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-7", &["CHAT"]).await.unwrap();
    let refused = station.bind_netrom(&client, "KZ2X-8", &["CHAT"]).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::AliasInUse);
    let endpoint = v1::close_request::Endpoint::Netrom(bound.endpoint.into());
    assert_eq!(station.close(&client, endpoint).await.unwrap(), Found::Live);
    station.bind_netrom(&client, "KZ2X-8", &["CHAT"]).await.unwrap();
    let refused = station.bind_netrom(&client, "KZ2X-9", &["OZARK"]).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::AliasInUse);
}

fn further(addresses: &[&str]) -> station_wire::Identity {
    let mut identity = identity();
    let node = identity.netrom.as_mut().unwrap();
    node.addresses = addresses.iter().copied().map(id).collect();
    identity
}

fn netrom_at(addresses: &[&str]) -> station_wire::Identity {
    station_wire::Identity { rose: None, ..further(addresses) }
}

fn rose_alone() -> station_wire::Identity {
    station_wire::Identity { netrom: None, ..identity() }
}

fn identity() -> station_wire::Identity {
    station_wire::Identity {
        netrom: Some(netrom::wire::Node {
            id: id("NJ7P"),
            alias: Alias::new("OZARK"),
            addresses: [id("NJ7P-9")].into(),
        }),
        rose: Some(rose::wire::Node {
            ax25: id("NJ7P-1"),
            address: "2043651001".parse::<X121>().unwrap(),
            coverage: vec!["2043651002".parse::<X121>().unwrap()],
            far_ends: rose::wire::FarEnds::from([(
                "2080000000".parse::<X121>().unwrap().prefix(4),
                [rose::wire::Workaround::MessagePerPacket].into(),
            )]),
        }),
        flexnet: None,
        arngll: Some(urf::arngll::Address::parse("NJ7P").unwrap()),
        ports: vec![station_wire::PortIdentity {
            port: "vhf".parse::<port::Name>().unwrap(),
            digipeat: vec![id("RELAY")],
            address: Some(id("NJ7P")),
        }],
    }
}

fn flexnet_node() -> flexnet::wire::Node {
    let on_uhf = |passive| {
        let port = "uhf".parse::<port::Name>().unwrap();
        flexnet::wire::Neighbor { port, passive, relaxed: false }
    };
    flexnet::wire::Node {
        addresses: flexnet::Addresses {
            callsign: id("NJ7P").callsign(),
            ssids: SsidRange::new(Ssid::S3, Ssid::S8).unwrap(),
        },
        neighbors: [(id("VK2DOT"), on_uhf(false)), (id("W1ABC"), on_uhf(true))].into(),
    }
}

fn flexnet_alone() -> station_wire::Identity {
    station_wire::Identity { flexnet: Some(flexnet_node()), ..Default::default() }
}

impl Station {
    async fn configure(
        &self,
        client: &Client,
        identity: station_wire::Identity,
        expected_generation: Option<u64>,
    ) -> Result<u64, Status> {
        let asked = station_wire::Configure { identity, expected_generation };
        let reply = self.service.configure(from(client, asked.into())).await?;
        Ok(reply.into_inner().generation)
    }

    fn nodes_heard(&self) -> Vec<Nodes> {
        let frames = self.vhf.try_iter().map(|bytes| Frame::parse(&bytes).unwrap());
        let nodes = frames.filter(|frame| *frame.dst_id() == id("NODES"));
        nodes.map(|frame| Nodes::parse(frame.info()).unwrap()).collect()
    }

    async fn broadcast_as(&self, node: &str, until: &str) -> Vec<(station::Id, String)> {
        let named = |nodes: Nodes| -> Option<Vec<_>> {
            let entries = nodes.entries.iter().map(|e| (e.destination, e.alias.to_string()));
            let entries: Vec<_> = entries.collect();
            let whole = nodes.alias.to_string() == node && entries.iter().any(|(_, a)| a == until);
            whole.then_some(entries)
        };
        let heard = async {
            loop {
                if let Some(entries) = self.nodes_heard().into_iter().find_map(named) {
                    return entries;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(SOON, heard).await.expect("a NODES broadcast")
    }
}

#[tokio::test]
async fn the_identity_is_replaced_whole_and_read_back_as_it_was_stated() {
    let station = station_with_flexnet_and(true, true);
    let client = station.registered().await;
    let identity = || station_wire::Identity { flexnet: Some(flexnet_node()), ..identity() };
    assert_eq!(station.configure(&client, identity(), None).await.unwrap(), 1);
    assert_eq!(station.configure(&client, identity(), None).await.unwrap(), 1);
    let read = station.service.configuration(from(&client, v1::ConfigurationRequest {}));
    let read = Configuration::try_from(read.await.unwrap().into_inner()).unwrap();
    assert_eq!(read, Configuration { generation: 1, identity: identity() });

    let nothing = station_wire::Identity::default;
    assert_eq!(station.configure(&client, nothing(), Some(1)).await.unwrap(), 2);
    let refused = station.configure(&client, identity(), Some(1)).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ConfigurationChanged);
    let read = station.service.configuration(from(&client, v1::ConfigurationRequest {}));
    let read = Configuration::try_from(read.await.unwrap().into_inner()).unwrap();
    assert_eq!(read, Configuration { generation: 2, identity: nothing() });
}

#[tokio::test]
async fn the_identity_read_back_says_which_flexnet_neighbors_are_relaxed() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    let mut node = flexnet_node();
    node.neighbors.get_mut(&id("VK2DOT")).unwrap().relaxed = true;
    let identity = || station_wire::Identity { flexnet: Some(node.clone()), ..Default::default() };
    assert_eq!(station.configure(&client, identity(), None).await.unwrap(), 1);
    let read = station.service.configuration(from(&client, v1::ConfigurationRequest {}));
    let read = Configuration::try_from(read.await.unwrap().into_inner()).unwrap();
    assert_eq!(read, Configuration { generation: 1, identity: identity() });
}

#[tokio::test]
async fn a_node_at_an_address_that_is_no_ports_own_is_taken() {
    let station = station_with(true, false);
    let client = station.registered().await;
    let elsewhere = |name: &str| station_wire::PortIdentity {
        port: name.parse::<port::Name>().unwrap(),
        digipeat: vec![],
        address: Some(id("NJ7P")),
    };
    let identity = station_wire::Identity {
        netrom: Some(netrom::wire::Node {
            id: id("N7LEM-9"),
            alias: None,
            addresses: Default::default(),
        }),
        ports: ["vhf", "uhf"].map(elsewhere).to_vec(),
        ..Default::default()
    };
    assert_eq!(station.configure(&client, identity, None).await.unwrap(), 1);
}

#[tokio::test]
async fn an_identity_the_station_cannot_take_changes_nothing() {
    let station = station_with(false, true);
    let client = station.registered().await;
    let refused = station.configure(&client, identity(), None).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
    let refused = station.configure(&client, flexnet_alone(), None).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
    assert_eq!(refused.message(), "this node does no FlexNet");

    let with_ports = |names: &[&str]| station_wire::Identity {
        ports: names
            .iter()
            .map(|name| station_wire::PortIdentity {
                port: name.parse::<port::Name>().unwrap(),
                digipeat: vec![],
                address: None,
            })
            .collect(),
        ..Default::default()
    };
    let refused = station.configure(&client, with_ports(&["vhf", "hf"]), None).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NoSuchPort);
    assert_eq!(refused.message(), "identity.ports[1].port: there is no port hf");
    let refused = station.configure(&client, with_ports(&["vhf", "vhf"]), None).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    assert_eq!(refused.message(), "identity.ports[1].port: vhf is named twice");
    let mut on_hf = flexnet_node();
    on_hf.neighbors.get_mut(&id("W1ABC")).unwrap().port = "hf".parse::<port::Name>().unwrap();
    let on_hf = station_wire::Identity { flexnet: Some(on_hf), ..Default::default() };
    let refused = station.configure(&client, on_hf, None).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NoSuchPort);
    let why = "identity.flexnet.neighbors.port: there is no port hf";
    assert_eq!(refused.message(), why);
    assert_eq!(station.configure(&client, with_ports(&["vhf"]), Some(0)).await.unwrap(), 1);
}

#[tokio::test]
async fn an_alias_bound_before_the_node_is_renamed_is_advertised_once_it_runs_again() {
    let station = station_broadcasting(Some(Duration::from_millis(20)), true);
    let client = station.registered().await;
    let mut unnamed = further(&["KZ2X-7"]);
    unnamed.netrom.as_mut().unwrap().alias = None;
    station.configure(&client, unnamed, None).await.unwrap();
    let _node = station.answers_netrom(&client, "NJ7P", &[]).await;
    let _chat = station.answers_netrom(&client, "KZ2X-7", &["CHAT"]).await;
    station.configure(&client, further(&["KZ2X-7"]), None).await.unwrap();
    let advertised = tokio::time::timeout(SOON, async {
        loop {
            let nodes = station
                .vhf
                .try_iter()
                .map(|bytes| Frame::parse(&bytes).unwrap())
                .filter(|frame| *frame.dst_id() == id("NODES") && frame.info().len() > 7)
                .find(|frame| frame.info().starts_with(b"\xFFOZARK "));
            if let Some(nodes) = nodes {
                return nodes.info().slice(1..20);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let advertised = advertised.await.unwrap();
    assert_eq!(advertised.slice(..6), "OZARK ");
    assert_eq!(advertised.slice(13..), "CHAT  ");
}

#[tokio::test]
async fn the_alias_the_identity_gives_the_node_is_advertised_for_no_endpoint() {
    let station = station_broadcasting(Some(Duration::from_millis(20)), true);
    let client = station.registered().await;
    let named = |alias: &str| {
        let mut identity = further(&["KZ2X-7", "KZ2X-8"]);
        identity.netrom.as_mut().unwrap().alias = Alias::new(alias);
        identity
    };
    station.configure(&client, named("BLUFF"), None).await.unwrap();
    let _node = station.answers_netrom(&client, "NJ7P", &[]).await;
    let _ozark = station.answers_netrom(&client, "KZ2X-7", &["OZARK"]).await;
    let _chat = station.answers_netrom(&client, "KZ2X-8", &["CHAT"]).await;
    station.configure(&client, named("OZARK"), None).await.unwrap();
    let entry = |call, alias: &str| (id(call), alias.to_owned());
    let chat = [entry("KZ2X-8", "CHAT")];
    assert_eq!(station.broadcast_as("OZARK", "CHAT").await, chat);

    station.configure(&client, named("PINES"), None).await.unwrap();
    let both = [entry("KZ2X-7", "OZARK"), entry("KZ2X-8", "CHAT")];
    assert_eq!(station.broadcast_as("PINES", "CHAT").await, both);
}

#[tokio::test]
async fn a_renamed_node_broadcasts_every_alias_again_without_waiting_for_the_interval() {
    let station = station_broadcasting(Some(Duration::from_secs(3600)), true);
    let client = station.registered().await;
    let mut unnamed = further(&["KZ2X-7"]);
    unnamed.netrom.as_mut().unwrap().alias = None;
    station.configure(&client, unnamed, None).await.unwrap();
    let _node = station.answers_netrom(&client, "NJ7P", &[]).await;
    let _chat = station.answers_netrom(&client, "KZ2X-7", &["CHAT"]).await;
    station.configure(&client, further(&["KZ2X-7"]), None).await.unwrap();
    let chat = [(id("KZ2X-7"), "CHAT".to_owned())];
    assert_eq!(station.broadcast_as("OZARK", "CHAT").await, chat);
}

#[tokio::test]
async fn every_alias_of_an_address_is_broadcast_while_an_endpoint_naming_it_is_listened_on() {
    let station = station_broadcasting(Some(Duration::from_millis(20)), true);
    let client = station.registered().await;
    station.configure(&client, further(&["KZ2X-3", "KZ2X-4"]), None).await.unwrap();
    let _node = station.answers_netrom(&client, "NJ7P", &[]).await;
    let two = station.answers_netrom(&client, "KZ2X-3", &["KZCHAT", "KZBBS"]).await;
    let _others = station.answers_netrom(&client, "KZ2X-3", &["CHAT", "KZNODE"]).await;
    let unheard = station.bind_netrom(&client, "KZ2X-4", &["ATTIC"]).await.unwrap();
    let entry = |alias: &str| (id("KZ2X-3"), alias.to_owned());
    let every = ["CHAT", "KZBBS", "KZCHAT", "KZNODE"].map(entry);
    assert_eq!(station.broadcast_as("OZARK", "KZNODE").await, every);

    drop(two);
    let left = ["CHAT", "KZNODE"].map(entry);
    let fewer = async { while station.broadcast_as("OZARK", "KZNODE").await != left {} };
    tokio::time::timeout(SOON, fewer).await.expect("the closed endpoint's are withdrawn");

    let _attic = station.listen_netrom(&client, &unheard.endpoint).await.unwrap();
    let more = ["CHAT", "KZNODE"].map(entry).into_iter().chain([(id("KZ2X-4"), "ATTIC".into())]);
    assert_eq!(station.broadcast_as("OZARK", "ATTIC").await, more.collect::<Vec<_>>());
}

#[tokio::test]
async fn an_arngll_address_is_held_on_its_port() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let asked = |port: &str| {
        v1::bind_request::Protocol::Arngll(v1::arngll::Bind {
            name: Some(v1::arngll::Name {
                address: Some(urf::arngll::Address::parse("KZ2X").unwrap().into()),
                port: port.to_owned(),
                groups: Vec::new(),
                protocols: Default::default(),
            }),
        })
    };
    let bound = station.bind(&one, asked("vhf")).await.unwrap();
    let refused = station.bind(&two, asked("vhf")).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    station.bind(&two, asked("uhf")).await.unwrap();
    let v1::bound::Protocol::Arngll(bound) = bound else { panic!("bound {bound:?}") };
    let endpoint = v1::close_request::Endpoint::Arngll(bound.endpoint.unwrap());
    assert_eq!(station.close(&one, endpoint).await.unwrap(), Found::Live);
    station.bind(&two, asked("vhf")).await.unwrap();
}

#[test]
fn every_kind_of_call_is_for_its_own_kind_of_endpoint() {
    assert_eq!((Ax25::KIND, Netrom::KIND, Rose::KIND), (Kind::Ax25, Kind::Netrom, Kind::Rose));
}

fn to_w1aw() -> ax25::wire::Dial {
    ax25::wire::Dial {
        destination: id("W1AW"),
        ssid: None,
        via: Via::DIRECT,
        port: Some("vhf".parse::<port::Name>().unwrap()),
        mode: None,
        options: Settings::new(vec![ax25::wire::Setting::Version(ax25::wire::Version::V2_0)])
            .unwrap(),
        behalf: None,
    }
}

fn response(kind: Unnumbered, to: &str) -> Frame {
    Frame::response_u(id(to), id("W1AW"), kind, Final::Final)
}

impl Station {
    async fn connect_ax25(
        &self,
        client: &Client,
        endpoint: &Endpoint<Ax25>,
        dial: ax25::wire::Dial,
    ) -> Result<Events<v1::ax25::ConnectEvent>, Status> {
        let asked = ConnectRequest::<Ax25> { endpoint: endpoint.clone(), dial };
        let placed = ax25_server::Ax25::connect(&self.service, from(client, asked.into()));
        Ok(placed.await?.into_inner())
    }

    async fn dial_ax25(
        &self,
        client: &Client,
        source: &str,
        dial: ax25::wire::Dial,
    ) -> Result<Events<v1::ax25::ConnectEvent>, Status> {
        let bound = self.bind_ax25(client, ax25(source)).await?;
        self.connect_ax25(client, &bound.endpoint, dial).await
    }

    async fn dial_netrom(
        &self,
        client: &Client,
        dial: netrom::wire::Dial,
    ) -> Result<Events<v1::netrom::ConnectEvent>, Status> {
        let endpoint = self.bind_calls_only(client).await?.endpoint;
        self.connect_netrom(client, endpoint, dial).await
    }

    async fn connect_netrom(
        &self,
        client: &Client,
        endpoint: Endpoint<Netrom>,
        dial: netrom::wire::Dial,
    ) -> Result<Events<v1::netrom::ConnectEvent>, Status> {
        let asked = ConnectRequest::<Netrom> { endpoint, dial };
        let placed = netrom_server::Netrom::connect(&self.service, from(client, asked.into()));
        Ok(placed.await?.into_inner())
    }

    async fn bind_rose(
        &self,
        client: &Client,
        name: rose::wire::Station,
    ) -> Result<Endpoint<Rose>, Status> {
        self.bind_rose_name(client, rose::wire::Name::new(name)).await
    }

    async fn bind_rose_name(
        &self,
        client: &Client,
        name: rose::wire::Name,
    ) -> Result<Endpoint<Rose>, Status> {
        let asked = Bind::<Rose> { name, backlog: None, answer_time: None };
        match self.bind(client, v1::bind_request::Protocol::Rose(asked.into())).await? {
            v1::bound::Protocol::Rose(bound) => {
                Ok(Bound::<Rose>::try_from(bound).unwrap().endpoint)
            }
            other => panic!("bound {other:?}"),
        }
    }

    async fn listen_rose(
        &self,
        client: &Client,
        endpoint: Endpoint<Rose>,
    ) -> Events<v1::rose::ListenEvent> {
        let request = from(client, v1::rose::ListenRequest { endpoint: Some(endpoint.into()) });
        rose_server::Rose::listen(&self.service, request).await.unwrap().into_inner()
    }

    async fn dial_rose(
        &self,
        client: &Client,
        source: rose::wire::Station,
        dial: rose::wire::Dial,
    ) -> Result<Events<v1::rose::ConnectEvent>, Status> {
        let endpoint = self.bind_rose(client, source).await?;
        self.connect_rose(client, endpoint, dial).await
    }

    async fn connect_rose(
        &self,
        client: &Client,
        endpoint: Endpoint<Rose>,
        dial: rose::wire::Dial,
    ) -> Result<Events<v1::rose::ConnectEvent>, Status> {
        let asked = ConnectRequest::<Rose> { endpoint, dial };
        let placed = rose_server::Rose::connect(&self.service, from(client, asked.into()));
        Ok(placed.await?.into_inner())
    }

    async fn places_nothing(&self, client: &Client) {
        self.until("no call is being placed", async || {
            self.objects(client).await.ax25.dialed.is_empty().then_some(())
        })
        .await;
    }

    async fn abandon_ax25(
        &self,
        client: &Client,
        dialed: &calls::Dialed<Ax25>,
    ) -> Result<Found, Status> {
        let reject = Reject::<Ax25> { call: Call::Dialed(dialed.clone()), clear: None };
        self.reject(client, v1::reject_request::Protocol::Ax25(reject.into())).await
    }
}

async fn said<P, W>(events: &mut Events<W>) -> ConnectEvent<P>
where
    P: Protocol,
    ConnectEvent<P>: TryFrom<W, Error = Malformed>,
{
    let event = tokio::time::timeout(SOON, events.next()).await.expect("an event");
    event.expect("the stream goes on").unwrap().try_into().unwrap()
}

async fn dialing<P, W>(events: &mut Events<W>) -> calls::Dialed<P>
where
    P: Protocol,
    ConnectEvent<P>: TryFrom<W, Error = Malformed>,
{
    match said(events).await {
        ConnectEvent::Dialing { dialed, .. } => dialed,
        other => panic!("{other:?} does not name the call"),
    }
}

async fn outcome<P, W>(events: &mut Events<W>) -> Outcome<P>
where
    P: Protocol,
    ConnectEvent<P>: TryFrom<W, Error = Malformed>,
{
    loop {
        match said(events).await {
            ConnectEvent::Progress(_) => {}
            ConnectEvent::Outcome(outcome) => {
                assert_eq!(over(events).await, None);
                return outcome;
            }
            ConnectEvent::Dialing { .. } => panic!("the call is named once"),
        }
    }
}

fn first_attempt() -> ConnectEvent<Ax25> {
    ConnectEvent::Progress(ax25::wire::Progress::Attempt(urf::packet::link::Attempt {
        number: 1,
        of: 10,
    }))
}

#[tokio::test]
async fn a_dialed_call_is_named_then_followed_to_its_one_outcome() {
    let station = station();
    let client = station.registered().await;
    let mut events = station.dial_ax25(&client, "KZ2X-7", to_w1aw()).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(said(&mut events).await, first_attempt());
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    let circuit = connected::<Ax25>(outcome(&mut events).await);
    let expected = ax25::wire::Established {
        remote: id("W1AW"),
        local: id("KZ2X-7"),
        ..over_afsk(ax25::wire::Version::V2_0)
    };
    assert_eq!(circuit.established, expected);
}

#[tokio::test]
async fn a_dialed_call_is_one_clients_own() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let mut events = station.dial_ax25(&one, "KZ2X-7", to_w1aw()).await.unwrap();
    let dialed: calls::Dialed<Ax25> = dialing(&mut events).await;
    let refused = station.abandon_ax25(&two, &dialed).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);
}

#[tokio::test]
async fn rejecting_a_dialed_call_abandons_it_unless_it_has_connected() {
    let station = station();
    let client = station.registered().await;
    let mut events = station.dial_ax25(&client, "KZ2X-7", to_w1aw()).await.unwrap();
    let dialed = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    assert_eq!(station.abandon_ax25(&client, &dialed).await.unwrap(), Found::Live);
    let abandoned = Outcome::<Ax25>::Failed(Cause::Local(Local::Abandoned));
    assert_eq!(outcome(&mut events).await, abandoned);
    assert_eq!(station.abandon_ax25(&client, &dialed).await.unwrap(), Found::Ended);
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));

    let mut events = station.dial_ax25(&client, "KZ2X-8", to_w1aw()).await.unwrap();
    let dialed = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "KZ2X-8"));
    connected::<Ax25>(outcome(&mut events).await);
    assert_eq!(station.abandon_ax25(&client, &dialed).await.unwrap(), Found::Connected);
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_call_is_abandoned_when_its_stream_or_its_client_ends() {
    let station = station();
    let client = station.registered().await;
    let events = station.dial_ax25(&client, "KZ2X-7", to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    drop(events);
    station.places_nothing(&client).await;
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));

    let mut events = station.dial_ax25(&client, "KZ2X-8", to_w1aw()).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.leaves(&client);
    let gone = Outcome::<Ax25>::Failed(Cause::Local(Local::OwnerGone));
    assert_eq!(outcome(&mut events).await, gone);
    station.hears(&response(Unnumbered::Ua, "KZ2X-8"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_circuit_whose_client_never_read_that_it_connected_is_disconnected() {
    let station = station();
    let client = station.registered().await;
    let events = station.dial_ax25(&client, "KZ2X-7", to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    station
        .until("the call connects", async || {
            (station.objects(&client).await.ax25.circuits.len() == 1).then_some(())
        })
        .await;
    drop(events);
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn an_endpoint_places_several_calls_and_is_listened_on_meanwhile() {
    let station = station();
    let client = station.registered().await;
    let endpoint = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap().endpoint;
    let mut listening = station.listen(&client, &endpoint).await.unwrap();
    let mut first = station.connect_ax25(&client, &endpoint, to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    let to_vk2dot = ax25::wire::Dial { destination: id("VK2DOT"), ..to_w1aw() };
    let mut second = station.connect_ax25(&client, &endpoint, to_vk2dot).await.unwrap();
    assert_eq!(station.sends().await, (id("VK2DOT"), UnnumberedKind::Sabm));
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut listening).await;
    assert_eq!(ring.caller.remote, id("N7LEM"));

    let _: calls::Dialed<Ax25> = dialing(&mut first).await;
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    connected::<Ax25>(outcome(&mut first).await);
    drop(listening);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
    let _: calls::Dialed<Ax25> = dialing(&mut second).await;
    station.hears(&Frame::response_u(id("KZ2X-7"), id("VK2DOT"), Unnumbered::Ua, Final::Final));
    let placed = connected::<Ax25>(outcome(&mut second).await);
    assert_eq!(placed.established.local, id("KZ2X-7"), "a call outlives its endpoint");
    let refused = station.connect_ax25(&client, &endpoint, to_w1aw()).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Ended);
}

#[tokio::test]
async fn a_call_gives_its_ssid_exactly_where_its_endpoint_leaves_it_open() {
    let station = station();
    let client = station.registered().await;
    let station_id = station::Pattern { callsign: id("KZ2X").callsign(), ssid: None };
    let open = Bind { name: ax25::wire::Name::new(station_id, vec![]), ..ax25("KZ2X") };
    let open = station.bind_ax25(&client, open).await.unwrap().endpoint;
    let named = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap().endpoint;
    let as_seven = || ax25::wire::Dial { ssid: Some(id("KZ2X-7").ssid()), ..to_w1aw() };
    let refused = station.connect_ax25(&client, &open, to_w1aw()).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    assert_eq!(refused.message(), "dial.ssid: the endpoint leaves its SSID open");
    let refused = station.connect_ax25(&client, &named, as_seven()).await.err().unwrap();
    assert_eq!(refused.message(), "dial.ssid: the endpoint names its SSID");

    let mut events = station.connect_ax25(&client, &open, as_seven()).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    let circuit = connected::<Ax25>(outcome(&mut events).await);
    assert_eq!(circuit.established.local, id("KZ2X-7"));
}

#[tokio::test]
async fn an_ax25_call_goes_out_on_a_port_its_endpoint_is_bound_on() {
    let station = station();
    let client = station.registered().await;
    let on_uhf = station.bind_ax25(&client, on(&["uhf"], ax25("KZ2X-7"))).await.unwrap().endpoint;
    let refused = station.connect_ax25(&client, &on_uhf, to_w1aw()).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    assert_eq!(refused.message(), "dial.port: the endpoint is not bound on port vhf");

    station.adds_neighbor(&client, neighbors::direct("W1AW")).await.unwrap();
    let anywhere = || ax25::wire::Dial { port: None, ..to_w1aw() };
    let mut events = station.connect_ax25(&client, &on_uhf, anywhere()).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let unrouted = Outcome::<Ax25>::Failed(Cause::Local(Local::NoRoute));
    assert_eq!(outcome(&mut events).await, unrouted, "W1AW is a neighbor on vhf");
    let on_vhf = station.bind_ax25(&client, on(&["vhf"], ax25("KZ2X-7"))).await.unwrap().endpoint;
    let _events = station.connect_ax25(&client, &on_vhf, anywhere()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
}

#[tokio::test]
async fn a_call_comes_from_an_address_no_other_client_holds() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let open = station::Pattern { callsign: id("KZ2X").callsign(), ssid: None };
    let catch_all = Bind { name: ax25::wire::Name::new(open, vec![]), ..ax25("KZ2X") };
    let catch_all = station.bind_ax25(&one, catch_all).await.unwrap().endpoint;
    station.bind_ax25(&two, on(&["vhf"], ax25("KZ2X-7"))).await.unwrap();
    let held = ax25::wire::Dial { ssid: Some(id("KZ2X-7").ssid()), ..to_w1aw() };
    let placed = station.connect_ax25(&one, &catch_all, held).await;
    assert_eq!(reason(&placed.err().unwrap()), ErrorReason::InUse);
    let free = ax25::wire::Dial { ssid: Some(id("KZ2X-8").ssid()), ..to_w1aw() };
    let _events = station.connect_ax25(&one, &catch_all, free).await.unwrap();
}

#[tokio::test]
async fn a_call_that_cannot_be_placed_is_refused_or_fails() {
    let station = station();
    let client = station.registered().await;
    let hf = Some("hf".parse::<port::Name>().unwrap());
    let dial = ax25::wire::Dial { port: hf, ..to_w1aw() };
    let refused = station.dial_ax25(&client, "KZ2X-7", dial).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::NoSuchPort);
    assert_eq!(refused.message(), "dial.port: there is no port hf");
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    let dial = ax25::wire::Dial { mode: Some(il2p), ..to_w1aw() };
    let refused = station.dial_ax25(&client, "KZ2X-7", dial).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::ModeNotOffered);

    let failed = async |dial| {
        let mut events = station.dial_ax25(&client, "KZ2X-7", dial).await.unwrap();
        let _: calls::Dialed<Ax25> = dialing(&mut events).await;
        outcome(&mut events).await
    };
    let local = |why| Outcome::<Ax25>::Failed(Cause::Local(why));
    let dial = ax25::wire::Dial { port: None, ..to_w1aw() };
    assert_eq!(failed(dial).await, local(Local::NoRoute));
    let _ringing = station.dial_ax25(&client, "KZ2X-7", to_w1aw()).await.unwrap();
    let joining = ax25::wire::Dial { options: Settings::default(), ..to_w1aw() };
    assert_eq!(failed(joining).await, local(Local::AlreadyLinked));
}

#[tokio::test]
async fn a_call_that_would_join_a_link_with_an_option_only_setup_can_settle_is_refused() {
    use ax25::wire::{Setting, Version};
    let station = station();
    let client = station.registered().await;
    let mut events = station.dial_ax25(&client, "KZ2X-7", to_w1aw()).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    let _text = connected::<Ax25>(outcome(&mut events).await);

    let ip = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap().endpoint;
    let under_ip = |asked: Option<Setting>| {
        let pid = Setting::Pid(ax25::wire::ClientPid::try_from(0xCC).unwrap());
        let options = Settings::new([pid].into_iter().chain(asked).collect()).unwrap();
        ax25::wire::Dial { options, ..to_w1aw() }
    };
    for asked in [
        Setting::N1(Bounded::new(128).unwrap()),
        Setting::Version(Version::V2_0),
        Setting::Compression(true),
    ] {
        let dial = under_ip(Some(asked.clone()));
        let refused = station.connect_ax25(&client, &ip, dial).await.err().unwrap();
        assert_eq!(reason(&refused), ErrorReason::NotLive, "{asked:?}");
        assert_eq!(refused.message(), "only a link's setup can settle an option given");
    }
    assert_eq!(station.objects(&client).await.ax25.circuits.len(), 1);

    let mut events = station.connect_ax25(&client, &ip, under_ip(None)).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let joined = connected::<Ax25>(outcome(&mut events).await);
    assert_eq!(joined.established.effective.pid, 0xCC);
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_call_to_a_name_bound_here_that_nobody_listens_on_times_out() {
    let station = station();
    let client = station.registered().await;
    station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let dial = ax25::wire::Dial { destination: id("KZ2X-7"), port: None, ..to_w1aw() };
    let mut events = station.dial_ax25(&client, "N7LEM", dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let failed = Outcome::<Ax25>::Failed(Cause::Protocol(ax25::wire::NotConnected::TimedOut));
    assert_eq!(outcome(&mut events).await, failed);
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_call_to_a_name_bound_here_rings_there() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut listening = station.listen(&client, &bound.endpoint).await.unwrap();
    let dial = ax25::wire::Dial { destination: id("KZ2X-7"), port: None, ..to_w1aw() };
    let mut events = station.dial_ax25(&client, "N7LEM", dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let ring: Ring<Ax25> = rung(&mut listening).await;
    assert_eq!((ring.caller.remote, ring.caller.link), (id("N7LEM"), port::loopback_link()));
    connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    let circuit = connected::<Ax25>(outcome(&mut events).await);
    assert_eq!(circuit.established.remote, id("KZ2X-7"));
    assert_eq!(circuit.established.link, port::loopback_link());
    assert!(station.vhf.is_empty());
}

fn to_node(destination: netrom::wire::Called) -> netrom::wire::Dial {
    let options = Settings::new(vec![netrom::wire::Setting::Window(Bounded::new(3).unwrap())]);
    netrom::wire::Dial { destination, user: id("N7LEM"), through: None, options: options.unwrap() }
}

#[tokio::test]
async fn a_netrom_call_says_which_node_it_reached() {
    let station = station_with(true, true);
    let client = station.registered().await;
    let alias = || netrom::wire::Called::Alias(Alias::new("KZXBBS").unwrap());
    let refused = station.dial_netrom(&client, to_node(alias())).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::NotConfigured);
    station.configure(&client, further(&["KZ2X-7"]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-7", &["KZXBBS"]).await.unwrap();
    let mut listening = station.listen_netrom(&client, &bound.endpoint).await.unwrap();
    let mut events = station.dial_netrom(&client, to_node(alias())).await.unwrap();
    let _: calls::Dialed<Netrom> = dialing(&mut events).await;
    let ring: Ring<Netrom> = rung(&mut listening).await;
    assert_eq!(ring.caller.window, 3);
    let options = Settings::default();
    let answer = calls::Answer::<Netrom> { ringing: ring.ringing, options };
    let answer = v1::answer_request::Protocol::Netrom(answer.into());
    let _ = station.answer(&client, answer).await.unwrap();
    let circuit = connected::<Netrom>(outcome(&mut events).await);
    let node = identity().netrom.unwrap().id;
    let expected = netrom::wire::Established {
        remote: netrom::wire::Address { node: id("KZ2X-7"), user: id("KZ2X-7") },
        local: netrom::wire::Address { node, user: id("N7LEM") },
        window: 3,
        largest_packet: 32_639,
        through: ax25::wire::NeighborLinked {
            neighbor: node,
            link: port::loopback_link(),
            local: node,
        },
    };
    assert_eq!(circuit.established, expected);

    let nowhere = to_node(netrom::wire::Called::Node(id("W1AW")));
    let mut events = station.dial_netrom(&client, nowhere).await.unwrap();
    let _: calls::Dialed<Netrom> = dialing(&mut events).await;
    let failed = Outcome::<Netrom>::Failed(Cause::Local(Local::NoRoute));
    assert_eq!(outcome(&mut events).await, failed);
}

#[tokio::test]
async fn a_rose_call_given_up_tells_the_called_station_the_cause() {
    let station = station_with(true, true);
    let client = station.registered().await;
    station.configure(&client, identity(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    let name = rose::wire::Station { address, ax25: id("KZ2X-7") };
    let endpoint = station.bind_rose(&client, name).await.unwrap();
    let mut listening = station.listen_rose(&client, endpoint).await;
    let dial = rose::wire::Dial {
        destination: address,
        called: Some(id("KZ2X-7")),
        via: rose::wire::Digipeaters::DIRECT,
        options: Settings::default(),
        user_data: Default::default(),
    };
    let elsewhere = "2043651009".parse::<X121>().unwrap();
    let source = rose::wire::Station { address: elsewhere, ax25: id("N7LEM") };
    let refused = station.dial_rose(&client, source, dial.clone()).await;
    assert_eq!(reason(&refused.err().unwrap()), ErrorReason::AddressNotAvailable);
    let covered = "2043651002".parse::<X121>().unwrap();
    let source = rose::wire::Station { address: covered, ..source };
    let mut events = station.dial_rose(&client, source, dial).await.unwrap();
    let dialed: calls::Dialed<Rose> = dialing(&mut events).await;
    let ring: Ring<Rose> = rung(&mut listening).await;
    assert_eq!(ring.caller.remote, source.into());
    let cause = rose::wire::Cause { cause: 0x11, diagnostic: 3 };
    let reject = Reject::<Rose> { call: Call::Dialed(dialed), clear: Some(cause) };
    let found = station.reject(&client, v1::reject_request::Protocol::Rose(reject.into())).await;
    assert_eq!(found.unwrap(), Found::Live);
    let failed = Outcome::<Rose>::Failed(Cause::Local(Local::Abandoned));
    assert_eq!(outcome(&mut events).await, failed);
    let cleared = rose::wire::Cleared { cause, local: false, failed_at: None };
    let abandoned = ListenEvent::Abandoned(ring.ringing, Cause::Protocol(cleared));
    assert_eq!(next(&mut listening).await, abandoned);
}

struct Attached<P: Protocol, W> {
    writes: mpsc::UnboundedSender<W>,
    events: Pin<Box<dyn Stream<Item = Result<calls::AttachEvent<P>, Status>> + Send>>,
}

impl<P: Protocol, W> Attached<P, W> {
    fn writes(&self, message: calls::AttachRequest<P>)
    where
        W: From<calls::AttachRequest<P>>,
    {
        assert!(self.writes.send(message.into()).is_ok(), "the stream is read");
    }

    async fn reads(&mut self) -> calls::AttachEvent<P> {
        let event = tokio::time::timeout(SOON, self.events.next()).await.expect("an event");
        event.expect("the stream goes on").unwrap()
    }

    async fn over(&mut self) -> Option<ErrorReason> {
        let last = tokio::time::timeout(SOON, self.events.next()).await.expect("the stream ends");
        last.map(|last| reason(&last.unwrap_err()))
    }
}

impl Station {
    async fn attach_first(
        &self,
        client: &Client,
        first: calls::AttachRequest<Ax25>,
    ) -> Result<Attached<Ax25, v1::ax25::AttachRequest>, Status> {
        let (writes, written) = mpsc::unbounded_channel();
        writes.send(first.into()).unwrap();
        let contact = self.service.contact(&from(client, ()))?;
        let written = UnboundedReceiverStream::new(written).map(Ok);
        let attached = self.service.attach_to::<Ax25, _, v1::ax25::AttachEvent>(contact, written);
        let events = attached.await?.into_inner().map(|event| Ok(event?.try_into().unwrap()));
        Ok(Attached { writes, events: Box::pin(events) })
    }

    async fn attach_ax25(
        &self,
        client: &Client,
        circuit: &calls::Circuit<Ax25>,
    ) -> Result<Attached<Ax25, v1::ax25::AttachRequest>, Status> {
        let attach = calls::Attach { circuit: circuit.clone() };
        self.attach_first(client, calls::AttachRequest::Attach(attach)).await
    }

    async fn abort_ax25(
        &self,
        client: &Client,
        circuit: &calls::Circuit<Ax25>,
    ) -> Result<Found, Status> {
        let abort = calls::Abort { circuit: circuit.clone(), clear: None };
        let protocol = Some(v1::abort_request::Protocol::Ax25(abort.into()));
        let request = from(client, v1::AbortRequest { protocol });
        Ok(self.service.abort(request).await?.into_inner().found.into())
    }

    async fn circuit_here(
        &self,
        caller: &Client,
        called: &Client,
    ) -> (calls::Circuit<Ax25>, calls::Circuit<Ax25>) {
        let bound = self.bind_ax25(called, ax25("KZ2X-7")).await.unwrap();
        let mut listening = self.listen(called, &bound.endpoint).await.unwrap();
        let dial = ax25::wire::Dial { destination: id("KZ2X-7"), port: None, ..to_w1aw() };
        let mut events = self.dial_ax25(caller, "N7LEM", dial).await.unwrap();
        let _: calls::Dialed<Ax25> = dialing(&mut events).await;
        let ring: Ring<Ax25> = rung(&mut listening).await;
        let answered = connected(self.answer_ax25(called, &ring.ringing).await.unwrap());
        (connected::<Ax25>(outcome(&mut events).await).circuit, answered.circuit)
    }
}

fn packet(data: &'static [u8]) -> calls::AttachRequest<Ax25> {
    calls::AttachRequest::Data(Bytes::from_static(data))
}

fn heard(data: &'static [u8]) -> calls::AttachEvent<Ax25> {
    calls::AttachEvent::Data(Bytes::from_static(data))
}

fn closed(why: Cause<ax25::wire::Ended>) -> calls::AttachEvent<Ax25> {
    calls::AttachEvent::Closed(why)
}

#[tokio::test]
async fn two_clients_talk_over_a_circuit_until_one_hangs_up() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, answered) = station.circuit_here(&caller, &called).await;
    let mut near = station.attach_ax25(&caller, &calling).await.unwrap();
    let mut far = station.attach_ax25(&called, &answered).await.unwrap();
    near.writes(packet(b"hello"));
    assert_eq!(far.reads().await, heard(b"hello"));
    far.writes(packet(b"hello yourself"));
    assert_eq!(near.reads().await, heard(b"hello yourself"));

    let refused = station.attach_ax25(&caller, &calling).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::AlreadyOpen);

    far.writes(packet(b"73"));
    far.writes(calls::AttachRequest::Control(calls::Control::Disconnect(None)));
    let disconnecting = calls::AttachEvent::Response(calls::Response::Disconnecting);
    assert_eq!(far.reads().await, disconnecting);
    assert_eq!(far.reads().await, closed(Cause::Protocol(ax25::wire::Ended::Shutdown)));
    assert_eq!(far.over().await, None);
    assert_eq!(near.reads().await, heard(b"73"));
    assert_eq!(near.reads().await, closed(Cause::Protocol(ax25::wire::Ended::Disconnected)));
    assert_eq!(near.over().await, None);
}

#[tokio::test]
async fn a_circuit_is_disconnected_in_order_when_its_client_drops_its_stream() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, answered) = station.circuit_here(&caller, &called).await;
    let near = station.attach_ax25(&caller, &calling).await.unwrap();
    let mut far = station.attach_ax25(&called, &answered).await.unwrap();
    near.writes(packet(b"73"));
    assert_eq!(far.reads().await, heard(b"73"));
    drop(near);
    assert_eq!(far.reads().await, closed(Cause::Protocol(ax25::wire::Ended::Disconnected)));
}

#[tokio::test]
async fn a_client_aborts_a_circuit_of_its_own_whether_or_not_it_is_attached() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, answered) = station.circuit_here(&caller, &called).await;
    let refused = station.abort_ax25(&called, &calling).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);
    let mut far = station.attach_ax25(&called, &answered).await.unwrap();
    assert_eq!(station.abort_ax25(&caller, &calling).await.unwrap(), Found::Live);
    assert_eq!(far.reads().await, closed(Cause::Protocol(ax25::wire::Ended::Disconnected)));

    let (calling, _answered) = station.circuit_here(&caller, &called).await;
    let mut near = station.attach_ax25(&caller, &calling).await.unwrap();
    assert_eq!(station.abort_ax25(&caller, &calling).await.unwrap(), Found::Live);
    assert_eq!(near.reads().await, closed(Cause::Local(Local::Aborted)));
    assert_eq!(near.over().await, None);
}

#[tokio::test]
async fn a_stream_names_a_circuit_of_its_own_client_first() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, _answered) = station.circuit_here(&caller, &called).await;
    let refused = station.attach_first(&caller, packet(b"hello")).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::NotAttachedFirst);
    let refused = station.attach_ax25(&called, &calling).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);
}

#[tokio::test]
async fn a_client_whose_registration_ends_has_its_circuits_disconnected_in_order() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, answered) = station.circuit_here(&caller, &called).await;
    let mut near = station.attach_ax25(&caller, &calling).await.unwrap();
    let mut far = station.attach_ax25(&called, &answered).await.unwrap();
    near.writes(packet(b"going"));
    assert_eq!(far.reads().await, heard(b"going"));
    station.leaves(&caller);
    assert_eq!(near.reads().await, closed(Cause::Local(Local::OwnerGone)));
    assert_eq!(near.over().await, None);
    assert_eq!(far.reads().await, closed(Cause::Protocol(ax25::wire::Ended::Disconnected)));
}

fn segmenting_v20(largest_packet: usize) -> session::Established {
    session::Established::Ax25(session::Effective {
        modulus: Modulus::Mod8,
        window: 4,
        n1: 256,
        paclen: 256,
        compression: false,
        largest_packet,
        segments: true,
    })
}
