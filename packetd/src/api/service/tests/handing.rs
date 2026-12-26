// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;

use packet_api::v1::packet_client::PacketClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tonic::transport::Channel;
use urf::handover;
use urf::packet::calls::HandedCall;
use urf::packet::{Error, Gone, Handed, Handle, NotConnected, Received, Rung};

use super::client::{disconnected, here, n7lem, ring, soon};
use super::*;

impl Station {
    async fn descriptor_socket(&self) -> UnixStream {
        self.serves_clients().await.unwrap();
        UnixStream::connect(self.dir.path().join(DESCRIPTORS)).await.unwrap()
    }

    async fn matched(&self, client: &Client) -> UnixStream {
        let mut socket = self.descriptor_socket().await;
        socket.write_all(client.as_ref()).await.unwrap();
        let mut matched = [1];
        soon(socket.read_exact(&mut matched)).await.unwrap();
        assert_eq!(matched, handover::MATCHED);
        socket
    }

    async fn hand(
        &self,
        client: &Client,
        ringing: v1::hand_request::Ringing,
    ) -> Result<(), Status> {
        let request = from(client, v1::HandRequest { ringing: Some(ringing) });
        self.service.hand(request).await.map(drop)
    }

    async fn hand_ax25(&self, client: &Client, ringing: &Ringing<Ax25>) -> Result<(), Status> {
        self.hand(client, v1::hand_request::Ringing::Ax25(ringing.clone().into())).await
    }

    async fn handed_over(&self) -> HandedOver {
        let first = self.registered().await;
        let bound = self.bind_ax25(&first, ax25("KZ2X-7")).await.unwrap();
        let mut events = self.listen(&first, &bound.endpoint).await.unwrap();
        self.hears(&sabm("N7LEM", "KZ2X-7"));
        let ring: Ring<Ax25> = rung(&mut events).await;
        let socket = self.matched(&first).await;
        self.hand_ax25(&first, &ring.ringing).await.unwrap();
        let connection = received(&socket, ring.number).await;
        HandedOver { first, events, ring, _socket: socket, connection }
    }
}

struct HandedOver {
    first: Client,
    events: Events<v1::ax25::ListenEvent>,
    ring: Ring<Ax25>,
    _socket: UnixStream,
    connection: OwnedFd,
}

async fn received(socket: &UnixStream, number: u64) -> OwnedFd {
    let record = soon(handover::receive(socket)).await.unwrap().expect("a record");
    assert_eq!(record.number, number);
    record.connection
}

async fn is_closed(socket: &mut UnixStream) -> bool {
    matches!(soon(socket.read(&mut [0; 8])).await, Ok(0) | Err(_))
}

async fn taken(connection: OwnedFd) -> (Handle, Rung<Ax25>) {
    let (client, handed) = soon(Handle::handed(connection)).await.unwrap();
    let Handed::Ax25(rung) = handed else { panic!("{handed:?} is not an AX.25 call") };
    (client, rung)
}

fn channel(connection: OwnedFd) -> Channel {
    urf::dial::over(handover::stream(connection).unwrap())
}

type Registering = tonic::Streaming<v1::RegisterReply>;

async fn registered(channel: &Channel) -> (Registering, Registered) {
    let asked = PacketClient::new(channel.clone()).register(v1::RegisterRequest {}).await;
    let mut registration = asked.unwrap().into_inner();
    let reply = soon(registration.message()).await.unwrap().unwrap();
    (registration, reply.try_into().unwrap())
}

#[tokio::test]
async fn a_call_handed_over_is_no_longer_its_first_clients() {
    let station = station();
    let mut handed = station.handed_over().await;
    let ringing = handed.ring.ringing;
    assert_eq!(next(&mut handed.events).await, ListenEvent::<Ax25>::Handed(ringing.clone()));

    let refused = station.answer_ax25(&handed.first, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Ended);
    let refused = station.hand_ax25(&handed.first, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Ended);
    assert_eq!(station.reject_ax25(&handed.first, &ringing).await.unwrap(), Found::Ended);

    let held = station.service.held(None).await.unwrap().ax25;
    let numbers: Vec<u64> = held.ringing.iter().map(|call| call.number).collect();
    assert_eq!(numbers.len(), 1, "it rings still");
    assert_ne!(numbers, [handed.ring.number]);
    assert_eq!(held.endpoints[0].ringing, 0, "it does not ring on the endpoint");
    assert!(station.vhf.is_empty(), "the caller is told nothing");
}

#[tokio::test]
async fn a_call_handed_over_leaves_its_place_in_the_backlog() {
    let station = station();
    let first = station.registered().await;
    let asked = Bind { backlog: Bounded::new(1), ..ax25("KZ2X-7") };
    let bound = station.bind_ax25(&first, asked).await.unwrap();
    let mut events = station.listen(&first, &bound.endpoint).await.unwrap();
    let socket = station.matched(&first).await;
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    station.hand_ax25(&first, &ring.ringing).await.unwrap();
    let _connection = received(&socket, ring.number).await;
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Handed(ring.ringing));

    station.hears(&sabm("W1AW", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller, caller("W1AW", "KZ2X-7"));
}

#[tokio::test]
async fn register_on_the_connection_passed_gives_the_client_that_holds_the_call_and_only_once() {
    let station = station();
    let handed = station.handed_over().await;
    let channel = channel(handed.connection);
    let (_registration, registered) = registered(&channel).await;
    assert_eq!(registered.instance, station.service.0.clients.instance());
    assert_ne!(registered.client, handed.first);
    let Some(HandedCall::Ax25(ring)) = registered.handed else {
        panic!("{:?} is not an AX.25 call", registered.handed);
    };
    assert_eq!(ring.caller, caller("N7LEM", "KZ2X-7"));

    let again = PacketClient::new(channel).register(v1::RegisterRequest {}).await;
    assert_eq!(reason(&again.unwrap_err()), ErrorReason::AlreadyOpen);
    assert_eq!(
        station.reject_ax25(&registered.client, &ring.ringing).await.unwrap(),
        Found::Live,
        "the call is still the client's"
    );
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
}

#[tokio::test]
async fn a_call_handed_over_is_answered_and_carries_packets_without_its_first_client() {
    let station = station();
    let (caller, first) = (station.client().await, station.registered().await);
    let bound = station.bind_ax25(&first, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&first, &bound.endpoint).await.unwrap();
    let dialing = caller.dial::<Ax25>(n7lem(), here()).await.unwrap();
    let ring: Ring<Ax25> = rung(&mut events).await;
    let socket = station.matched(&first).await;
    station.hand_ax25(&first, &ring.ringing).await.unwrap();
    let (client, mut rung) = taken(received(&socket, ring.number).await).await;
    station.leaves(&first);
    drop(events);

    let mut theirs = soon(rung.answer(Settings::default())).await.unwrap();
    let mut ours = soon(dialing.connected()).await.unwrap();
    ours.send(Bytes::from_static(b"hello")).await.unwrap();
    assert_eq!(soon(theirs.recv()).await, Received::Packet(Bytes::from_static(b"hello")));
    theirs.send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(soon(ours.recv()).await, Received::Packet(Bytes::from_static(b"hi")));

    drop((theirs, rung, client));
    assert_eq!(soon(ours.recv()).await, Received::Closed(disconnected()));
}

#[tokio::test]
async fn a_circuit_is_disconnected_when_the_connection_its_call_was_handed_over_on_closes() {
    let station = station();
    let handed = station.handed_over().await;
    let channel = channel(handed.connection);
    let (registration, registered) = registered(&channel).await;
    let Some(HandedCall::Ax25(ring)) = registered.handed else { panic!("an AX.25 call") };
    connected(station.answer_ax25(&registered.client, &ring.ringing).await.unwrap());
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
    drop((registration, channel));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_call_is_rejected_when_the_connection_passed_closes_before_a_client_registers() {
    let station = station();
    let handed = station.handed_over().await;
    assert!(station.vhf.is_empty());
    drop(handed.connection);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
}

#[tokio::test]
async fn a_client_with_no_descriptor_socket_keeps_the_call_it_would_hand_over() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _events, ringing) = station.ringing(&client).await;
    let refused = station.hand_ax25(&client, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NoDescriptorSocket);

    drop(station.matched(&client).await);
    let refused = station.hand_ax25(&client, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NoDescriptorSocket);
    connected(station.answer_ax25(&client, &ringing).await.unwrap());
}

#[tokio::test]
async fn only_a_ringing_call_of_the_clients_own_is_handed_over() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let (_endpoint, _events, ringing) = station.ringing(&one).await;
    let _sockets = (station.matched(&one).await, station.matched(&two).await);
    let refused = station.hand_ax25(&two, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);
    assert_eq!(station.reject_ax25(&one, &ringing).await.unwrap(), Found::Live);
    let refused = station.hand_ax25(&one, &ringing).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Ended);
}

#[tokio::test]
async fn the_answer_time_of_a_call_runs_on_when_it_is_handed_over() {
    let mut station = station();
    let handed = station.handed_over().await;
    let (answer_time, run_out) = station.answers.recv().await.unwrap();
    assert_eq!(answer_time, Duration::from_secs(5));
    let (_client, mut rung) = taken(handed.connection).await;
    assert!(station.answers.try_recv().is_err(), "it is not started again");

    run_out.send(()).unwrap();
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
    let unanswered = soon(rung.answer(Settings::default())).await.err();
    assert!(
        matches!(unanswered, Some(NotConnected::Error(Error::Gone(Gone::Ended)))),
        "{unanswered:?}"
    );
}

#[tokio::test]
async fn a_call_handed_over_is_answered_under_a_pid_unless_a_third_client_lists_it() {
    let ip = ax25::wire::Setting::Pid(ax25::wire::ClientPid::try_from(0xCC).unwrap());
    let station = station();
    let handed = station.handed_over().await;
    let (_client, mut rung) = taken(handed.connection).await;
    let third = station.registered().await;
    let listed = station.bind_ax25(&third, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let options = Settings::new(vec![ip]).unwrap();
    let refused = soon(rung.answer(options.clone())).await.err();
    let Some(NotConnected::Error(refused)) = refused else { panic!("{refused:?}") };
    assert_eq!(refused.reason(), Some(ErrorReason::InUse));

    station.close_ax25(&third, &listed.endpoint).await.unwrap();
    let circuit = soon(rung.answer(options)).await.unwrap();
    assert_eq!(circuit.established().effective.pid, 0xCC);
}

#[tokio::test]
async fn a_netrom_call_is_handed_over_and_answered() {
    let station = station_with(true, false);
    let first = station.registered().await;
    station.configure(&first, netrom_at(&["KZ2X-7"]), None).await.unwrap();
    let mut events = station.answers_netrom(&first, "KZ2X-7", &[]).await;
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
    let socket = station.matched(&first).await;
    let ringing = v1::hand_request::Ringing::Netrom(ring.ringing.clone().into());
    station.hand(&first, ringing).await.unwrap();
    assert_eq!(next(&mut events).await, ListenEvent::<Netrom>::Handed(ring.ringing));

    let connection = received(&socket, ring.number).await;
    let (_client, handed) = soon(Handle::handed(connection)).await.unwrap();
    let Handed::Netrom(mut rung) = handed else { panic!("{handed:?} is not a NET/ROM call") };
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
    assert_eq!(rung.caller(), &expected);
    let up = session::Established::Netrom {
        window: std::num::NonZeroU8::new(2).unwrap(),
        through: Some(LinkKey::between(VHF, "W7AAA", "KZ2X")),
    };
    let accepting = accepts(decisions, up);
    let circuit = soon(rung.answer(Settings::default())).await.unwrap();
    assert_eq!(circuit.established().remote, expected.remote);
    accepting.join().unwrap();
}

#[tokio::test]
async fn a_rose_call_is_handed_over_with_its_user_data_and_cleared_with_the_cause_given() {
    let station = station_with(false, true);
    let first = station.registered().await;
    station.configure(&first, rose_alone(), None).await.unwrap();
    let address = X121::parse_str("2043651001").unwrap();
    let calling = X121::parse_str("3100201002").unwrap();
    let name = rose::wire::Name::new(rose::wire::Station { address, ax25: id("KZ2X-7") });
    let asked = Bind::<Rose> { name, backlog: None, answer_time: None };
    let bound = station.bind(&first, v1::bind_request::Protocol::Rose(asked.into())).await;
    let Ok(v1::bound::Protocol::Rose(bound)) = bound else { panic!("bound {bound:?}") };
    let request = from(&first, v1::rose::ListenRequest { endpoint: bound.endpoint });
    let listening = rose_server::Rose::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();
    let user_data = rose::wire::UserData::new(Bytes::from_static(&[0xCC, 1, 2])).unwrap();
    let (held, _abandoning, decisions) = decided();
    let call = Incoming::Rose {
        called: address,
        ax25: Some(id("KZ2X-7")),
        calling,
        user: Some(id("VK2DOT")),
        via: vec![],
        called_via: vec![],
        through: LinkKey::between(VHF, "W7AAA", "KZ2X"),
        lci: Lci::try_from(9).unwrap(),
        random_number: Some(0x01A5),
        held,
        user_data: user_data.clone(),
    };
    assert!(station.switch.listeners().offer(call).is_ok());
    let ring: Ring<Rose> = rung(&mut events).await;
    let socket = station.matched(&first).await;
    let ringing = v1::hand_request::Ringing::Rose(ring.ringing.clone().into());
    station.hand(&first, ringing).await.unwrap();
    assert_eq!(next(&mut events).await, ListenEvent::<Rose>::Handed(ring.ringing));

    let connection = received(&socket, ring.number).await;
    let (_client, handed) = soon(Handle::handed(connection)).await.unwrap();
    let Handed::Rose(rung) = handed else { panic!("{handed:?} is not a ROSE call") };
    let expected = rose::wire::Caller {
        remote: rose::wire::Party { address: calling, ax25: Some(id("VK2DOT")) },
        local: rose::wire::Party { address, ax25: Some(id("KZ2X-7")) },
        via: Via::DIRECT,
        called_via: Via::DIRECT,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W7AAA"),
            link: vhf(),
            local: id("KZ2X"),
        },
        lci: Lci::try_from(9).unwrap(),
        random_number: Some(0x01A5),
        user_data,
    };
    assert_eq!(rung.caller(), &expected);
    soon(rung.reject(Some(rose::wire::Cause { cause: 0x01, diagnostic: 7 }))).await;
    let Ok(Decision::Refuse(cleared)) = decisions.try_recv() else { panic!("not refused") };
    assert_eq!(cleared, Some(session::Clear { cause: ClearCause::NumberBusy, diagnostic: 7 }));
}

#[tokio::test]
async fn two_calls_handed_over_at_once_are_each_matched_to_their_connection() {
    let station = station();
    let first = station.client().await;
    station.serves_clients().await.unwrap();
    let mut endpoint = first.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let mut one = ring(&mut endpoint).await;
    station.hears(&sabm("W1AW", "KZ2X-7"));
    let mut two = ring(&mut endpoint).await;
    let descriptors = soon(first.descriptor_socket(&station.socket(DESCRIPTORS))).await.unwrap();
    let (from_w1aw, from_n7lem) =
        soon(async { tokio::join!(descriptors.hand(&mut two), descriptors.hand(&mut one)) }).await;
    let (_n7lem, rung) = taken(from_n7lem.unwrap()).await;
    assert_eq!(rung.caller(), &caller("N7LEM", "KZ2X-7"));
    let (_w1aw, rung) = taken(from_w1aw.unwrap()).await;
    assert_eq!(rung.caller(), &caller("W1AW", "KZ2X-7"));
}

#[tokio::test]
async fn a_call_handed_over_is_handed_on() {
    let station = station();
    let handed = station.handed_over().await;
    let (second, mut rung) = taken(handed.connection).await;
    let descriptors = soon(second.descriptor_socket(&station.socket(DESCRIPTORS))).await.unwrap();
    let connection = soon(descriptors.hand(&mut rung)).await.unwrap();
    drop((rung, descriptors, second));
    let (_third, mut rung) = taken(connection).await;
    assert_eq!(rung.caller(), &caller("N7LEM", "KZ2X-7"));
    soon(rung.answer(Settings::default())).await.unwrap();
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
}

#[tokio::test]
async fn a_descriptor_socket_that_names_no_client_is_closed() {
    let station = station();
    let mut socket = station.descriptor_socket().await;
    socket.write_all(&[0; 50]).await.unwrap();
    assert!(is_closed(&mut socket).await);

    let gone = station.registered().await;
    station.leaves(&gone);
    let mut socket = station.descriptor_socket().await;
    socket.write_all(gone.as_ref()).await.unwrap();
    assert!(is_closed(&mut socket).await);
}

#[tokio::test]
async fn a_client_has_one_descriptor_socket_which_ends_with_it() {
    let station = station();
    let client = station.registered().await;
    let mut first = station.matched(&client).await;
    let mut second = station.descriptor_socket().await;
    second.write_all(client.as_ref()).await.unwrap();
    assert!(is_closed(&mut second).await);

    let (_endpoint, _events, ringing) = station.ringing(&client).await;
    station.hand_ax25(&client, &ringing).await.unwrap();
    assert!(soon(handover::receive(&first)).await.unwrap().is_some(), "the first is still open");
    station.leaves(&client);
    assert!(is_closed(&mut first).await);
}
