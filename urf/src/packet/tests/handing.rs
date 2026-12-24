// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use packet_api::v1::ErrorReason;
use packet_api::v1::packet_client::PacketClient;

use super::{calling, netrom_calls, rose_calls};
use crate::codec::rose::packet::Lci;
use crate::dial::SocketPath;
use crate::packet::double::{self, Double, Recorder};
use crate::packet::{
    Arrival, Calls, DescriptorSocket, Endpoint, Error, Gone, Handed, Handle, NotConnected,
    Received, Rung,
};
use crate::types::station::testing::id;
use crate::wire::calls::{Ax25, Bind, HandedCall, Netrom, Ring, Ringing, Rose};
use crate::wire::{Settings, Via, ax25, netrom, rose, status};

const WAIT: Duration = Duration::from_secs(5);

async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, what).await.expect("in time")
}

struct Served {
    _dir: tempfile::TempDir,
    descriptors: SocketPath,
    recorder: Recorder,
    client: Handle,
}

impl Served {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let descriptors = SocketPath::new(dir.path().join("descriptors.sock")).unwrap();
        let (double, recorder) = Double::recording();
        double::serve_descriptors(double.clone(), &descriptors);
        let address = double::serve_at(double).await;
        let client = Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap();
        Self { _dir: dir, descriptors, recorder, client }
    }

    async fn descriptor_socket(&self) -> DescriptorSocket {
        soon(self.client.descriptor_socket(&self.descriptors)).await.unwrap()
    }

    async fn bound<P: Calls>(&self, name: P::Name) -> Endpoint<P> {
        let bind = Bind { name, backlog: None, answer_time: None };
        self.client.bind::<P>(bind).await.unwrap()
    }

    async fn bound_ax25(&self) -> Endpoint<Ax25> {
        self.bound(ax25::Name::new(id("KZ2X-7").into(), vec![])).await
    }
}

async fn rung<P: Calls>(endpoint: &mut Endpoint<P>) -> Rung<P> {
    let Some(Arrival::Ring(rung)) = soon(endpoint.next()).await else { panic!("a ring") };
    rung
}

fn calling_from(remote: &str) -> ax25::Caller {
    ax25::Caller { remote: id(remote), ..calling::caller() }
}

fn rose_caller() -> rose::Caller {
    let established = rose_calls::established();
    rose::Caller {
        remote: established.remote,
        local: established.local,
        via: Via::DIRECT,
        called_via: Via::DIRECT,
        through: established.through,
        lci: Lci::try_from(9).unwrap(),
        random_number: Some(0x01A5),
        user_data: rose::UserData::new(Bytes::from_static(&[0xCC, 1, 2])).unwrap(),
    }
}

async fn taken(connection: OwnedFd) -> (Handle, Handed) {
    soon(Handle::handed(connection)).await.unwrap()
}

async fn taken_ax25(connection: OwnedFd) -> (Handle, Rung<Ax25>) {
    let (client, handed) = taken(connection).await;
    let Handed::Ax25(rung) = handed else { panic!("{handed:?} is not an AX.25 call") };
    (client, rung)
}

#[tokio::test]
async fn a_call_handed_over_is_answered_on_the_connection_passed_and_carries() {
    let served = Served::new().await;
    served.recorder.circuits_as(Some(calling::established()));
    let mut endpoint = served.bound_ax25().await;
    served.recorder.rings(0, calling::caller());
    let mut ringing = rung(&mut endpoint).await;
    let descriptors = served.descriptor_socket().await;
    let connection = soon(descriptors.hand(&mut ringing)).await.unwrap();
    let asked = v1::hand_request::Ringing::Ax25(ringing.ringing().clone().into());
    assert_eq!(served.recorder.hands(), [v1::HandRequest { ringing: Some(asked) }]);
    let arrival = soon(endpoint.next()).await;
    assert!(
        matches!(&arrival, Some(Arrival::Handed(handed)) if handed == ringing.ringing()),
        "{arrival:?}"
    );
    let again = soon(ringing.answer(Settings::default())).await.err();
    assert!(matches!(again, Some(NotConnected::Error(Error::Gone(Gone::Ended)))), "{again:?}");
    drop(ringing);

    let (_client, mut rung) = taken_ax25(connection).await;
    assert_eq!(rung.caller(), &calling::caller());
    let mut circuit = soon(rung.answer(Settings::default())).await.unwrap();
    served.recorder.send_on(0, Bytes::from_static(b"in"));
    assert_eq!(soon(circuit.recv()).await, Received::Packet(Bytes::from_static(b"in")));
    assert_eq!(served.recorder.answers().len(), 1);
    assert_eq!(served.recorder.rejects(), [], "the first client leaves the call alone");
}

#[tokio::test]
async fn a_netrom_call_is_handed_over_as_a_netrom_call() {
    let served = Served::new().await;
    served.recorder.identity_as(netrom_calls::kz2x());
    let name = netrom::Name::Station { id: id("KZ2X-3"), advertise: Vec::new() };
    let mut endpoint = served.bound::<Netrom>(name).await;
    served.recorder.netrom_rings(0, netrom_calls::caller());
    let mut ringing = rung(&mut endpoint).await;
    let descriptors = served.descriptor_socket().await;
    let (_client, handed) = taken(soon(descriptors.hand(&mut ringing)).await.unwrap()).await;
    let Handed::Netrom(rung) = handed else { panic!("{handed:?} is not a NET/ROM call") };
    assert_eq!(rung.caller(), &netrom_calls::caller());
}

#[tokio::test]
async fn a_rose_call_is_handed_over_as_a_rose_call_with_its_user_data() {
    let served = Served::new().await;
    served.recorder.identity_as(rose_calls::identity());
    let local = rose_calls::established().local;
    let name = rose::Name::new(rose::Station { address: local.address, ax25: local.ax25.unwrap() });
    let mut endpoint = served.bound::<Rose>(name).await;
    served.recorder.rose_rings(0, rose_caller());
    let mut ringing = rung(&mut endpoint).await;
    let descriptors = served.descriptor_socket().await;
    let (_client, handed) = taken(soon(descriptors.hand(&mut ringing)).await.unwrap()).await;
    let Handed::Rose(rung) = handed else { panic!("{handed:?} is not a ROSE call") };
    assert_eq!(rung.caller(), &rose_caller());
}

#[tokio::test]
async fn two_calls_handed_over_at_once_are_each_matched_to_their_connection() {
    let served = Served::new().await;
    let mut endpoint = served.bound_ax25().await;
    served.recorder.rings(0, calling_from("W1AW"));
    served.recorder.rings(0, calling_from("N7LEM"));
    let mut one = rung(&mut endpoint).await;
    let mut two = rung(&mut endpoint).await;
    let descriptors = served.descriptor_socket().await;
    let (from_n7lem, from_w1aw) =
        soon(async { tokio::join!(descriptors.hand(&mut two), descriptors.hand(&mut one)) }).await;
    let (_w1aw, rung) = taken_ax25(from_w1aw.unwrap()).await;
    assert_eq!(rung.caller(), &calling_from("W1AW"));
    let (_n7lem, rung) = taken_ax25(from_n7lem.unwrap()).await;
    assert_eq!(rung.caller(), &calling_from("N7LEM"));
}

#[tokio::test]
async fn a_call_whose_hand_over_is_refused_can_still_be_answered() {
    let served = Served::new().await;
    served.recorder.circuits_as(Some(calling::established()));
    served.recorder.refuse_hands(Some(ErrorReason::NoRoom));
    let mut endpoint = served.bound_ax25().await;
    served.recorder.rings(0, calling::caller());
    let mut ringing = rung(&mut endpoint).await;
    let descriptors = served.descriptor_socket().await;
    let refused = soon(descriptors.hand(&mut ringing)).await.unwrap_err();
    assert_eq!(refused.reason(), Some(ErrorReason::NoRoom));
    let circuit = soon(ringing.answer(Settings::default())).await.unwrap();
    assert_eq!(circuit.established(), &calling::established());
}

#[tokio::test]
async fn a_descriptor_socket_ends_with_the_registration_it_was_connected_for() {
    let served = Served::new().await;
    let mut endpoint = served.bound_ax25().await;
    served.recorder.rings(0, calling::caller());
    let mut ringing = rung(&mut endpoint).await;
    let descriptors = served.descriptor_socket().await;
    served.recorder.end_registration();
    let ended = soon(descriptors.hand(&mut ringing)).await.unwrap_err();
    assert!(matches!(ended, Error::Gone(Gone::Ended)), "{ended:?}");
}

fn ring() -> HandedCall {
    let ringing = Ringing::new(Bytes::from_static(b"ringing"));
    HandedCall::Ax25(Ring { ringing, number: 7, caller: calling::caller() })
}

#[tokio::test]
async fn a_connection_carrying_a_call_registers_one_client() {
    let (double, _) = Double::recording();
    let connection = double::connection(double, Some(ring()));
    let channel = crate::dial::over(crate::handover::stream(connection).unwrap()).await.unwrap();
    let mut client = PacketClient::new(channel);
    let mut registration = client.register(v1::RegisterRequest {}).await.unwrap().into_inner();
    let registered = registration.message().await.unwrap().unwrap();
    assert_eq!(registered.handed, Some(ring().into()));
    let refused = client.register(v1::RegisterRequest {}).await.unwrap_err();
    assert_eq!(status::reason(&refused), Some(ErrorReason::AlreadyOpen));
}

#[tokio::test]
async fn a_descriptor_that_carries_no_call_is_an_error() {
    let (double, _) = Double::recording();
    let ordinary = soon(Handle::handed(double::connection(double, None))).await.err();
    assert!(matches!(ordinary, Some(Error::Malformed(_))), "{ordinary:?}");

    let file = std::fs::File::open("/dev/null").unwrap();
    let not_a_socket = soon(Handle::handed(file.into())).await.err();
    assert!(matches!(not_a_socket, Some(Error::Gone(_))), "{not_a_socket:?}");

    let (ours, theirs) = UnixStream::pair().unwrap();
    drop(theirs);
    assert!(soon(Handle::handed(ours.into())).await.is_err(), "its far end has closed");
}
