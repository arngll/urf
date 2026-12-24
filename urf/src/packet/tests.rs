// SPDX-License-Identifier: ISC

use super::*;
use crate::wire::status::refused;

#[test]
fn a_status_is_a_lost_connection_a_lost_registration_an_ended_object_or_a_refusal() {
    let cases = [
        (ErrorReason::NotRegistered, Fault::Unregistered),
        (ErrorReason::StaleInstance, Fault::Unregistered),
        (ErrorReason::UnknownDescriptor, Fault::Ended),
        (ErrorReason::Ended, Fault::Ended),
        (ErrorReason::Stopping, Fault::Lost),
        (ErrorReason::Malformed, Fault::Refused),
        (ErrorReason::InUse, Fault::Refused),
        (ErrorReason::AddressNotAvailable, Fault::Refused),
    ];
    for (reason, fault) in cases {
        assert_eq!(Fault::from(&refused(reason, "")), fault, "{reason:?}");
    }
    assert_eq!(Fault::from(&Status::unknown("transport error")), Fault::Lost);
    assert_eq!(Fault::from(&Status::unimplemented("")), Fault::Refused);
}

#[cfg(feature = "full")]
mod handing;

#[cfg(feature = "full")]
mod recording {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;

    use crate::packet::double::{Double, serve_at};
    use crate::packet::{Arrival, Handle};
    use crate::types::port;
    use crate::types::station::testing::id;
    use crate::wire::Via;
    use crate::wire::ax25;
    use crate::wire::calls::{Ax25, Bind};

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn bind(call: &str) -> Bind<Ax25> {
        Bind { name: ax25::Name::new(id(call).into(), vec![]), backlog: None, answer_time: None }
    }

    #[tokio::test]
    async fn a_bind_is_recorded_and_answered() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        client.bind::<Ax25>(bind("KZ2X-7")).await.unwrap();
        let binds = recorder.binds();
        assert_eq!(binds.len(), 1);
        let Some(v1::bind_request::Protocol::Ax25(asked)) = &binds[0].protocol else {
            panic!("an AX.25 bind");
        };
        assert_eq!(asked.clone(), bind("KZ2X-7").into());
    }

    #[tokio::test]
    async fn a_bind_at_an_address_told_in_use_is_refused_with_in_use_and_others_are_not() {
        let (double, recorder) = Double::recording();
        recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
        let client = client(double).await;
        let refused = client.bind::<Ax25>(bind("KZ2X-7")).await.err().expect("refused");
        assert!(refused.to_string().contains("in use"), "{refused}");
        client.bind::<Ax25>(bind("KZ2X-8")).await.unwrap();
    }

    fn received() -> ax25::Received {
        ax25::testing::received(id("W1AW"), id("KZ2X-7"), 0xCC)
    }

    #[tokio::test]
    async fn a_packet_fed_to_a_listen_stream_arrives_at_the_endpoint() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let mut endpoint = client.bind::<Ax25>(bind("KZ2X-7")).await.unwrap();
        let received = received();
        recorder.hears(0, received.clone());
        let arrived = tokio::time::timeout(Duration::from_secs(5), endpoint.next()).await.unwrap();
        assert!(matches!(arrived, Some(Arrival::Packet(packet)) if packet == received));
    }

    #[tokio::test]
    async fn a_send_pkt_is_recorded_byte_for_byte() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let sent = ax25::Send {
            port: port::Name::parse("vhf").unwrap(),
            source: id("KZ2X-7"),
            destination: id("QST"),
            via: Via::DIRECT,
            pid: ax25::ClientPid::TEXT,
            info: Bytes::from_static(b"hello"),
            mode: None,
        };
        client.send(sent.clone()).await.unwrap();
        let recorded = recorder.sent();
        assert_eq!(
            recorded,
            vec![v1::SendPktRequest {
                packet: Some(v1::send_pkt_request::Packet::Ax25(sent.into()))
            }]
        );
    }

    #[tokio::test]
    async fn an_endpoint_is_unbound_while_its_registration_is_lost_and_bound_once_bound_again() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let mut endpoint = client.bind::<Ax25>(bind("KZ2X-7")).await.unwrap();
        let mut bound = endpoint.bound();
        assert!(*bound.borrow());
        recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
        recorder.end_registration();
        let wait = Duration::from_secs(5);
        tokio::time::timeout(wait, bound.wait_for(|bound| !*bound)).await.unwrap().unwrap();
        recorder.refuse_binds_at(vec![]);
        tokio::time::timeout(wait, bound.wait_for(|bound| *bound)).await.unwrap().unwrap();
        recorder.hears(0, received());
        let arrived = tokio::time::timeout(wait, endpoint.next()).await.unwrap();
        assert!(matches!(arrived, Some(Arrival::Packet(packet)) if packet == received()));
    }

    #[tokio::test]
    async fn an_endpoint_closed_is_closed_at_packetd_when_close_returns() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let endpoint = client.bind::<Ax25>(bind("KZ2X-7")).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), endpoint.close()).await.unwrap();
        let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
        let endpoint = v1::close_request::Endpoint::Ax25(v1::ax25::Endpoint { descriptor });
        assert_eq!(recorder.closes(), vec![v1::CloseRequest { endpoint: Some(endpoint) }]);
    }
}

#[cfg(feature = "full")]
#[tokio::test]
async fn a_client_attaches_to_a_packetd_that_starts_after_it() {
    use std::time::Duration;

    use crate::packet::Handle;
    use crate::packet::double::{Double, serve_on};
    use crate::types::port;

    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let at = reserved.local_addr().unwrap();
    let attaching = tokio::spawn(Handle::attach(crate::dial::dial_lazy(&at.into())));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!attaching.is_finished());
    serve_on(Double::default(), reserved.listen(16).unwrap());
    let client = tokio::time::timeout(Duration::from_secs(10), attaching).await.unwrap().unwrap();
    let ports = client.ports().await.unwrap().into_iter().map(|port| port.name);
    assert_eq!(ports.collect::<Vec<_>>(), [port::Name::parse("vhf").unwrap(), port::Name::local()]);
}

#[cfg(feature = "full")]
#[tokio::test]
async fn a_client_registered_once_is_not_registered_again_when_its_registration_ends() {
    use crate::packet::double::{Double, serve_at};
    use crate::packet::{Error, Gone, Handle};

    let (double, recorder) = Double::recording();
    let address = serve_at(double).await;
    let client = Handle::register_once(crate::dial::dial_lazy(&address)).await.unwrap();
    let over = client.registration().borrow().over();
    recorder.end_registration();
    let ended = std::time::Duration::from_secs(10);
    tokio::time::timeout(ended, over.cancelled()).await.expect("the registration ends");
    let refused = client.ports().await.unwrap_err();
    assert!(matches!(refused, Error::Gone(Gone::Ended)), "{refused:?}");
    assert_eq!(recorder.steps(), ["register"]);
}

#[cfg(feature = "full")]
mod calling {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;
    use tonic::Code;

    use crate::packet::double::{Double, Recorder, serve_at};
    use crate::packet::{Arrival, Closed, Error, Handle, NotConnected, Received, Unsent};
    use crate::types::port;
    use crate::types::station::testing::id;
    use crate::wire::calls::{Ax25, Bind, Cause, Figures, SequenceNumbers};
    use crate::wire::link::{Link, Medium};
    use crate::wire::{Settings, State, Via, ax25};

    const WAIT: Duration = Duration::from_secs(5);

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn vhf() -> port::Name {
        port::Name::parse("vhf").unwrap()
    }

    fn ip() -> Settings<ax25::Setting> {
        Settings::new(vec![ax25::Setting::Pid(ax25::ClientPid::IP)]).unwrap()
    }

    pub(super) fn established() -> ax25::Established {
        ax25::Established {
            remote: id("W1AW-5"),
            local: id("KZ2X-7"),
            via: Via::DIRECT,
            effective: ax25::Effective {
                pid: 0xCC,
                ..ax25::testing::effective(ax25::Version::V2_0)
            },
            largest_packet: 300,
            link: Link { port: vhf(), medium: Medium::Wire, bit_rate: 1200, largest_frame: 256 },
        }
    }

    fn name() -> ax25::Name {
        ax25::Name::new(id("KZ2X-7").into(), vec![vhf()])
    }

    fn dial() -> ax25::Dial {
        ax25::Dial {
            destination: id("W1AW-5"),
            ssid: None,
            via: Via::DIRECT,
            port: Some(vhf()),
            mode: None,
            options: ip(),
            behalf: None,
        }
    }

    async fn until<T>(what: impl Fn() -> Option<T>) -> T {
        let polled = async {
            loop {
                if let Some(found) = what() {
                    return found;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(WAIT, polled).await.expect("in time")
    }

    async fn written(recorder: &Recorder, circuit: usize) -> Vec<Bytes> {
        until(|| Some(recorder.written(circuit)).filter(|written| !written.is_empty())).await
    }

    #[tokio::test]
    async fn a_connect_is_recorded_and_its_circuit_carries_both_ways() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        let client = client(double).await;
        let mut circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        assert_eq!(circuit.established(), &established());
        assert_eq!(circuit.writer().largest_packet(), 300);
        let connects = recorder.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].dial, Some(dial().into()));
        let bind = Bind::<Ax25> { name: name(), backlog: None, answer_time: None };
        let bound =
            v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Ax25(bind.into())) };
        assert_eq!(recorder.binds(), vec![bound]);
        circuit.send(Bytes::from_static(b"out")).await.unwrap();
        assert_eq!(written(&recorder, 0).await, vec![Bytes::from_static(b"out")]);
        recorder.send_on(0, Bytes::from_static(b"in"));
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert!(matches!(received, Received::Packet(packet) if packet == "in"));
    }

    #[tokio::test]
    async fn a_refused_connect_fails_the_dial() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(None);
        let client = client(double).await;
        let failed = client.call::<Ax25>(name(), dial()).await.err().expect("refused");
        assert!(matches!(
            failed,
            NotConnected::Failed(Cause::Protocol(ax25::NotConnected::Refused))
        ));
    }

    #[tokio::test]
    async fn a_disconnect_is_recorded_and_closes_the_circuit() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        let client = client(double).await;
        let circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        let closed = tokio::time::timeout(WAIT, circuit.disconnect(None)).await.unwrap();
        assert_eq!(closed, Closed::Ended(Cause::Protocol(ax25::Ended::Disconnected)));
        assert_eq!(recorder.disconnects(0), 1);
    }

    #[tokio::test]
    async fn packets_written_while_the_double_holds_writes_are_recorded_once_it_takes_them() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        let client = client(double).await;
        let circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        recorder.hold_writes();
        circuit.send(Bytes::from_static(b"one")).await.unwrap();
        circuit.send(Bytes::from_static(b"two")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(recorder.written(0), Vec::<Bytes>::new());
        recorder.take_writes();
        let taken = until(|| Some(recorder.written(0)).filter(|written| written.len() >= 2)).await;
        assert_eq!(taken, [Bytes::from_static(b"one"), Bytes::from_static(b"two")]);
    }

    fn figures() -> Figures {
        Figures {
            packets_sent: 12,
            packets_received: 9,
            bytes_sent: 400,
            bytes_received: 310,
            frames_sent: 20,
            frames_received: 15,
            retransmissions: 2,
            rejects: 1,
            round_trip: Some(Duration::from_millis(1500)),
            window: 4,
            unsent: 3,
            unacknowledged: 2,
            since_heard: Duration::from_secs(7),
            sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        }
    }

    #[tokio::test]
    async fn a_circuits_status_is_its_established_link_and_the_figures_the_double_is_given() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        recorder.figures_as(Some(figures()));
        let client = client(double).await;
        let circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        let status = tokio::time::timeout(WAIT, circuit.status()).await.unwrap().unwrap();
        let described = (status.inbound, status.attached, status.state);
        assert_eq!(described, (false, true, State::Connected));
        assert_eq!((status.established, status.figures), (established(), figures()));
    }

    fn taking(largest_packet: u32) -> ax25::Established {
        ax25::Established { largest_packet, ..established() }
    }

    async fn sizes_written(recorder: &Recorder, packets: usize) -> Vec<usize> {
        let sizes = || recorder.written(0).iter().map(Bytes::len).collect::<Vec<_>>();
        until(|| Some(sizes()).filter(|sizes| sizes.len() >= packets)).await
    }

    #[tokio::test]
    async fn a_packet_longer_than_the_circuit_took_when_it_connected_goes_whole_once_it_takes_that()
    {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(taking(256)));
        recorder.figures_as(Some(figures()));
        let client = client(double).await;
        let circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        recorder.circuits_as(Some(taking(32_512)));
        let sending = circuit.send(Bytes::from(vec![0x55; 600]));
        assert_eq!(tokio::time::timeout(WAIT, sending).await.unwrap(), Ok(()));
        assert_eq!(sizes_written(&recorder, 1).await, [600]);
        assert_eq!(circuit.writer().largest_packet(), 32_512);
    }

    #[tokio::test]
    async fn what_is_written_is_cut_at_the_largest_packet_the_circuit_takes_now() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(taking(256)));
        recorder.figures_as(Some(figures()));
        let client = client(double).await;
        let circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        recorder.circuits_as(Some(taking(500)));
        let writer = circuit.writer();
        let writing = writer.write(Bytes::from(vec![0x55; 600]), u32::MAX);
        assert_eq!(tokio::time::timeout(WAIT, writing).await.unwrap(), Ok(()));
        assert_eq!(sizes_written(&recorder, 2).await, [500, 100]);
    }

    #[tokio::test]
    async fn a_packet_longer_than_the_circuit_takes_now_is_refused_with_what_it_takes() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(taking(256)));
        recorder.figures_as(Some(figures()));
        let client = client(double).await;
        let circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        recorder.circuits_as(Some(taking(500)));
        let sending = circuit.send(Bytes::from(vec![0x55; 501]));
        let refused = Err(Unsent::TooLarge { length: 501, largest: 500 });
        assert_eq!(tokio::time::timeout(WAIT, sending).await.unwrap(), refused);
    }

    #[tokio::test]
    async fn a_circuits_status_the_double_has_no_figures_for_is_refused() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        let client = client(double).await;
        let circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        let refused = tokio::time::timeout(WAIT, circuit.status()).await.unwrap().unwrap_err();
        assert!(matches!(refused, Error::Refused(status) if status.code() == Code::Unimplemented));
    }

    #[tokio::test]
    async fn a_circuit_the_far_end_closes_ends_with_closed() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        let client = client(double).await;
        let mut circuit = client.call::<Ax25>(name(), dial()).await.unwrap();
        recorder.close(0);
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert!(matches!(
            received,
            Received::Closed(Closed::Ended(Cause::Protocol(ax25::Ended::Disconnected)))
        ));
    }

    pub(super) fn caller() -> ax25::Caller {
        ax25::Caller {
            remote: id("W1AW-5"),
            local: id("KZ2X-7"),
            via: Via::DIRECT,
            link: established().link,
            version: Some(ax25::Version::V2_0),
            rides_link: true,
            pid: ax25::ClientPid::IP,
            behind: Via::DIRECT,
        }
    }

    async fn rung(
        recorder: &Recorder,
        client: &Handle,
    ) -> (crate::packet::Endpoint<Ax25>, crate::packet::Rung<Ax25>) {
        let bind = Bind::<Ax25> { name: name(), backlog: None, answer_time: None };
        let mut endpoint = client.bind::<Ax25>(bind).await.unwrap();
        recorder.rings(0, caller());
        let arrival = tokio::time::timeout(WAIT, endpoint.next()).await.unwrap();
        let Some(Arrival::Ring(rung)) = arrival else { panic!("a ring") };
        (endpoint, rung)
    }

    #[tokio::test]
    async fn a_ring_answered_is_recorded_and_its_circuit_carries() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        let client = client(double).await;
        let (_endpoint, mut rung) = rung(&recorder, &client).await;
        assert_eq!(rung.caller(), &caller());
        let mut circuit = rung.answer(ip()).await.unwrap();
        let answers = recorder.answers();
        assert_eq!(answers.len(), 1);
        let Some(v1::answer_request::Protocol::Ax25(answer)) = &answers[0].protocol else {
            panic!("an AX.25 answer");
        };
        let options: Vec<v1::ax25::Option> = ip().iter().cloned().map(Into::into).collect();
        assert_eq!(answer.options, options);
        recorder.send_on(0, Bytes::from_static(b"in"));
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert!(matches!(received, Received::Packet(packet) if packet == "in"));
    }

    #[tokio::test]
    async fn a_ring_rejected_is_recorded() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let (_endpoint, rung) = rung(&recorder, &client).await;
        rung.reject(None).await;
        assert_eq!(recorder.rejects().len(), 1);
    }

    #[tokio::test]
    async fn a_call_placed_from_an_endpoint_names_its_current_binding_and_binds_nothing() {
        let (double, recorder) = Double::recording();
        recorder.circuits_as(Some(established()));
        let client = client(double).await;
        let bind = Bind::<Ax25> { name: name(), backlog: None, answer_time: None };
        let endpoint = client.bind::<Ax25>(bind).await.unwrap();
        let mut bound = endpoint.bound();
        recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
        recorder.end_registration();
        tokio::time::timeout(WAIT, bound.wait_for(|bound| !*bound)).await.unwrap().unwrap();
        recorder.refuse_binds_at(vec![]);
        tokio::time::timeout(WAIT, bound.wait_for(|bound| *bound)).await.unwrap().unwrap();
        let binds = recorder.binds().len();
        let dialing = endpoint.dial(dial()).await.unwrap();
        let _circuit = dialing.connected().await.unwrap();
        assert_eq!(recorder.binds().len(), binds);
        let connects = recorder.connects();
        let current = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 3]);
        assert_eq!(connects[0].endpoint, Some(v1::ax25::Endpoint { descriptor: current }));
        recorder.hears(0, heard());
        let mut endpoint = endpoint;
        let arrived = tokio::time::timeout(WAIT, endpoint.next()).await.unwrap();
        assert!(matches!(arrived, Some(Arrival::Packet(_))));
    }

    fn heard() -> ax25::Received {
        ax25::testing::received(id("W1AW-5"), id("KZ2X-7"), 0xCC)
    }
}

#[cfg(feature = "full")]
mod datagrams {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;
    use packet_api::v1::ErrorReason;

    use crate::packet::double::{Double, serve_at};
    use crate::packet::{Arrival, Handle};
    use crate::types::station::testing::id;
    use crate::wire::calls::{Bind, Netrom};
    use crate::wire::netrom::{self, ClientFamily, Families};
    use crate::wire::station::Identity;

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn n7lem() -> Identity {
        let address = id("N7LEM");
        let node = netrom::Node { address, alias: None, own_addresses: Default::default() };
        Identity { netrom: Some(node), ..Default::default() }
    }

    fn datagrams() -> Bind<Netrom> {
        let families = Families::new([ClientFamily::IP]).unwrap();
        let name = netrom::Name::Datagrams { node: id("N7LEM"), families };
        Bind { name, backlog: None, answer_time: None }
    }

    fn datagram(to: &str) -> netrom::Send {
        netrom::Send {
            source: id("N7LEM"),
            destination: id(to),
            family: ClientFamily::IP,
            info: Bytes::from_static(b"ip"),
        }
    }

    #[tokio::test]
    async fn a_netrom_bind_is_recorded_and_a_datagram_fed_arrives() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(n7lem());
        let client = client(double).await;
        let mut endpoint = client.bind::<Netrom>(datagrams()).await.unwrap();
        let bound = v1::BindRequest {
            protocol: Some(v1::bind_request::Protocol::Netrom(datagrams().into())),
        };
        assert_eq!(recorder.binds(), vec![bound]);
        let received = netrom::Received {
            at: jiff::Timestamp::UNIX_EPOCH,
            source: id("K1ABC-4"),
            destination: id("N7LEM"),
            family: ClientFamily::IP,
            info: Bytes::from_static(b"ip"),
        };
        recorder.netrom_hears(0, received.clone());
        let arrived = tokio::time::timeout(Duration::from_secs(5), endpoint.next()).await.unwrap();
        assert!(matches!(arrived, Some(Arrival::Packet(packet)) if packet == received));
    }

    #[tokio::test]
    async fn a_datagram_sent_is_recorded_or_refused_with_no_route() {
        let (double, recorder) = Double::recording();
        recorder.no_route_to(vec![id("K1ABC-4")]);
        let client = client(double).await;
        client.send_datagram(datagram("W1AW-5")).await.unwrap();
        let refused = client.send_datagram(datagram("K1ABC-4")).await.expect_err("refused");
        assert_eq!(refused.reason(), Some(ErrorReason::RouteNotFound));
        let sent = |to: &str| v1::SendPktRequest {
            packet: Some(v1::send_pkt_request::Packet::Netrom(datagram(to).into())),
        };
        assert_eq!(recorder.sent(), vec![sent("W1AW-5"), sent("K1ABC-4")]);
    }
}

#[cfg(feature = "full")]
mod netrom_calls {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;

    use crate::packet::double::{Double, serve_at};
    use crate::packet::{Arrival, Closed, Handle, NotConnected, Received};
    use crate::types::port;
    use crate::types::station::testing::id;
    use crate::wire::ax25::NeighborLinked;
    use crate::wire::calls::{Bind, Cause, Netrom};
    use crate::wire::link::{Link, Medium};
    use crate::wire::station::Identity;
    use crate::wire::{Bounded, Local, Settings, netrom};

    const WAIT: Duration = Duration::from_secs(5);

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    pub(super) fn kz2x() -> Identity {
        let own_addresses = [id("KZ2X-3")].into();
        let node = netrom::Node { address: id("KZ2X"), alias: None, own_addresses };
        Identity { netrom: Some(node), ..Default::default() }
    }

    fn name() -> netrom::Name {
        netrom::Name::Station { id: id("KZ2X-3"), advertise: Vec::new() }
    }

    fn n2(n2: u32) -> netrom::Setting {
        netrom::Setting::N2(Bounded::new(n2).unwrap())
    }

    fn dial(node: &str) -> netrom::Dial {
        netrom::Dial {
            destination: netrom::Called::Node(id(node)),
            user: id("G4KLX-5"),
            through: None,
            options: Settings::new(vec![n2(5)]).unwrap(),
        }
    }

    fn through() -> NeighborLinked {
        let link = Link {
            port: port::Name::parse("vhf").unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 256,
        };
        NeighborLinked { neighbor: id("N0CALL"), link }
    }

    pub(super) fn established() -> netrom::Established {
        netrom::Established {
            remote: netrom::Address { node: id("N0CALL"), user: id("G4KLX") },
            local: netrom::Address { node: id("KZ2X"), user: id("KZ2X-3") },
            window: 4,
            largest_packet: 32_639,
            through: through(),
        }
    }

    async fn bound(client: &Handle) -> crate::packet::Endpoint<Netrom> {
        client
            .bind::<Netrom>(Bind { name: name(), backlog: None, answer_time: None })
            .await
            .unwrap()
    }

    async fn until<T>(what: impl Fn() -> Option<T>) -> T {
        let polled = async {
            loop {
                if let Some(found) = what() {
                    return found;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(WAIT, polled).await.expect("in time")
    }

    #[tokio::test]
    async fn a_netrom_connect_is_recorded_and_its_circuit_carries_takes_options_and_disconnects() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(kz2x());
        recorder.netrom_circuits_as(Some(established()));
        let client = client(double).await;
        let endpoint = bound(&client).await;
        let dialing = endpoint.dial(dial("N0CALL")).await.unwrap();
        let mut circuit = dialing.connected().await.unwrap();
        assert_eq!(circuit.established(), &established());
        let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
        let connect = v1::netrom::ConnectRequest {
            endpoint: Some(v1::netrom::Endpoint { descriptor }),
            dial: Some(dial("N0CALL").into()),
        };
        assert_eq!(recorder.netrom_connects(), vec![connect]);
        circuit.send(Bytes::from_static(b"out")).await.unwrap();
        let written = until(|| Some(recorder.written(0)).filter(|written| !written.is_empty()));
        assert_eq!(written.await, [Bytes::from_static(b"out")]);
        recorder.send_on(0, Bytes::from_static(b"in"));
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert!(matches!(received, Received::Packet(packet) if packet == "in"));
        let set = tokio::time::timeout(WAIT, circuit.writer().set(n2(12))).await.unwrap();
        assert_eq!(set.unwrap(), Ok(n2(12)));
        assert_eq!(recorder.netrom_options(0), vec![v1::netrom::Option::from(n2(12))]);
        assert_eq!(recorder.options(0), Vec::new());
        let closed = tokio::time::timeout(WAIT, circuit.disconnect(None)).await.unwrap();
        assert_eq!(closed, Closed::Ended(Cause::Protocol(netrom::Ended::Disconnected)));
        assert_eq!(recorder.disconnects(0), 1);
    }

    #[tokio::test]
    async fn a_netrom_connect_with_no_circuit_set_is_refused_and_one_to_a_node_without_a_route_has_no_route()
     {
        let (double, recorder) = Double::recording();
        recorder.identity_as(kz2x());
        recorder.no_route_to(vec![id("K1ABC-4")]);
        let client = client(double).await;
        let endpoint = bound(&client).await;
        let refused = endpoint.dial(dial("N0CALL")).await.unwrap().connected().await.err();
        assert!(matches!(
            refused,
            Some(NotConnected::Failed(Cause::Protocol(netrom::NotConnected::Refused)))
        ));
        recorder.netrom_circuits_as(Some(established()));
        let unrouted = endpoint.dial(dial("K1ABC-4")).await.unwrap().connected().await.err();
        assert!(matches!(unrouted, Some(NotConnected::Failed(Cause::Local(Local::NoRoute)))));
        assert_eq!(recorder.netrom_connects().len(), 2);
    }

    #[tokio::test]
    async fn a_call_to_a_node_or_alias_names_its_user_and_is_placed_from_no_address() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(kz2x());
        recorder.netrom_circuits_as(Some(established()));
        recorder.no_route_to(vec![id("KZXBBS")]);
        let client = client(double).await;
        client.call_node_or_alias(id("KZXBBS"), id("G4KLX-5")).await.unwrap();
        let user = v1::ax25::Address { callsign: "G4KLX".to_owned(), ssid: 5 };
        let connects = recorder.netrom_connects();
        let users: Vec<_> = connects.into_iter().map(|asked| asked.dial.unwrap().user).collect();
        assert_eq!(users, [Some(user.clone()), Some(user)]);
        let bind = v1::netrom::Bind {
            name: Some(v1::netrom::Name { station: None, advertise: vec![], families: vec![] }),
            backlog: None,
            answer_time: None,
        };
        let bind = v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Netrom(bind)) };
        assert_eq!(recorder.binds(), [bind.clone(), bind]);
    }

    #[tokio::test]
    async fn a_held_netrom_call_connects_or_fails_when_the_test_says() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(kz2x());
        recorder.netrom_circuits_as(Some(established()));
        recorder.hold_calls();
        let client = client(double).await;
        let endpoint = bound(&client).await;
        let first = endpoint.dial(dial("N0CALL")).await.unwrap();
        let second = endpoint.dial(dial("N0CALL")).await.unwrap();
        until(|| (recorder.netrom_connects().len() == 2).then_some(())).await;
        recorder.connects_held(0);
        let connected = tokio::time::timeout(WAIT, first.connected()).await.unwrap();
        assert_eq!(connected.unwrap().established(), &established());
        let reason = v1::netrom::not_connected::Reason::TimedOut.into();
        let timed_out = v1::netrom::failed::Cause::Netrom(v1::netrom::NotConnected { reason });
        let failed = v1::netrom::Failed { cause: Some(timed_out) };
        recorder.netrom_tells_held(1, v1::netrom::connect_event::Event::Failed(failed));
        let failed = tokio::time::timeout(WAIT, second.connected()).await.unwrap().err();
        assert!(matches!(
            failed,
            Some(NotConnected::Failed(Cause::Protocol(netrom::NotConnected::TimedOut)))
        ));
    }

    pub(super) fn caller() -> netrom::Caller {
        netrom::Caller {
            remote: netrom::Address { node: id("N0CALL"), user: id("G4KLX") },
            local: id("KZ2X-3"),
            window: 4,
            through: through(),
        }
    }

    #[tokio::test]
    async fn a_netrom_ring_answered_is_recorded_and_its_circuit_carries() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(kz2x());
        recorder.netrom_circuits_as(Some(established()));
        let client = client(double).await;
        let mut endpoint = bound(&client).await;
        recorder.netrom_rings(0, caller());
        let arrival = tokio::time::timeout(WAIT, endpoint.next()).await.unwrap();
        let Some(Arrival::Ring(mut rung)) = arrival else { panic!("a ring") };
        assert_eq!(rung.caller(), &caller());
        let mut circuit = rung.answer(Settings::new(vec![n2(7)]).unwrap()).await.unwrap();
        let ringing = Bytes::from_static(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3]);
        let answer = v1::netrom::Answer {
            ringing: Some(v1::netrom::Ringing { descriptor: ringing }),
            options: vec![n2(7).into()],
        };
        let answered =
            v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Netrom(answer)) };
        assert_eq!(recorder.answers(), vec![answered]);
        recorder.send_on(0, Bytes::from_static(b"in"));
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert!(matches!(received, Received::Packet(packet) if packet == "in"));
    }
}

#[cfg(feature = "full")]
mod rose_calls {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;
    use packet_api::v1::ErrorReason;

    use crate::codec::rose::packet::InterruptData;
    use crate::packet::double::{Double, Recorder, serve_at};
    use crate::packet::{Arrival, Closed, Handle, NotConnected, Received};
    use crate::types::port;
    use crate::types::rose::Address;
    use crate::types::station::testing::id;
    use crate::wire::ax25::NeighborLinked;
    use crate::wire::calls::{Bind, Cause, Figures, Rose};
    use crate::wire::link::{Link, Medium};
    use crate::wire::rose::{self, Digipeaters, Identifiers, Path, Station, UserData};
    use crate::wire::station::Identity;
    use crate::wire::{Settings, rose::Node};

    const WAIT: Duration = Duration::from_secs(5);

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn at(digits: &str) -> Station {
        Station { address: Address::parse_str(digits).unwrap(), ax25: id("IP") }
    }

    pub(super) fn identity() -> Identity {
        let Station { address, .. } = at("2403110100");
        let node = Node {
            ax25: id("KZ2X-1"),
            address,
            coverage: Vec::new(),
            far_ends: Default::default(),
        };
        Identity { rose: Some(node), ..Default::default() }
    }

    fn name() -> rose::Name {
        let Station { address, ax25 } = at("2403110100");
        rose::Name { address, ax25: Some(ax25), identifiers: Identifiers::new([0xCC]) }
    }

    fn through() -> NeighborLinked {
        let link = Link {
            port: port::Name::parse("vhf").unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 256,
        };
        NeighborLinked { neighbor: id("W1AW"), link }
    }

    pub(super) fn established() -> rose::Established {
        rose::Established {
            remote: at("2403110200").into(),
            local: at("2403110100").into(),
            lci: 1,
            largest_packet: 32_639,
            through: through(),
        }
    }

    fn user_data() -> UserData {
        UserData::new(Bytes::from_static(&[0xCC])).unwrap()
    }

    async fn bound(recorder: &Recorder, client: &Handle) -> crate::packet::Endpoint<Rose> {
        recorder.rose_circuits_as(Some(established()));
        client.bind::<Rose>(Bind { name: name(), backlog: None, answer_time: None }).await.unwrap()
    }

    #[tokio::test]
    async fn a_rose_bind_lists_its_identifiers() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        let client = client(double).await;
        bound(&recorder, &client).await;
        let bind = Bind::<Rose> { name: name(), backlog: None, answer_time: None };
        let asked =
            v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Rose(bind.into())) };
        assert_eq!(recorder.binds(), vec![asked]);
    }

    #[tokio::test]
    async fn a_rose_connect_is_recorded_with_its_user_data_and_carries() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        let client = client(double).await;
        let endpoint = bound(&recorder, &client).await;
        let dial = rose::Dial {
            destination: Address::parse_str("2403110200").unwrap(),
            called: Some(id("IP")),
            via: Digipeaters::DIRECT,
            options: Settings::default(),
            user_data: user_data(),
        };
        let circuit = endpoint.dial(dial.clone()).await.unwrap().connected().await.unwrap();
        let connects = recorder.rose_connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].dial, Some(dial.into()));
        circuit.send(Bytes::from_static(b"out")).await.unwrap();
        let written = async {
            while recorder.written(0).is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            recorder.written(0)
        };
        assert_eq!(
            tokio::time::timeout(WAIT, written).await.unwrap(),
            [Bytes::from_static(b"out")]
        );
    }

    #[tokio::test]
    async fn a_rose_ring_answered_carries_data_and_qualified_data() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        let client = client(double).await;
        let mut endpoint = bound(&recorder, &client).await;
        let caller = rose::Caller {
            remote: at("2403110200").into(),
            local: at("2403110100").into(),
            via: Path::DIRECT,
            called_via: Path::DIRECT,
            through: through(),
            lci: crate::codec::rose::packet::Lci::try_from(9).unwrap(),
            random_number: Some(0x01A5),
            user_data: user_data(),
        };
        recorder.rose_rings(0, caller.clone());
        let arrival = tokio::time::timeout(WAIT, endpoint.next()).await.unwrap();
        let Some(Arrival::Ring(mut rung)) = arrival else { panic!("a ring") };
        assert_eq!(rung.caller(), &caller);
        let mut circuit = rung.answer(Settings::default()).await.unwrap();
        assert_eq!(recorder.answers().len(), 1);
        recorder.send_on(0, Bytes::from_static(b"in"));
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert!(matches!(received, Received::Packet(packet) if packet == "in"));
        recorder.qualified_on(0, Bytes::from_static(b"q"));
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert!(matches!(received, Received::Qualified(packet) if packet == "q"));
    }

    fn dial() -> rose::Dial {
        rose::Dial {
            destination: Address::parse_str("2403110200").unwrap(),
            called: Some(id("IP")),
            via: Digipeaters::DIRECT,
            options: Settings::default(),
            user_data: UserData::default(),
        }
    }

    fn t2(seconds: u64) -> rose::Setting {
        rose::Setting::T2(Duration::from_secs(seconds))
    }

    async fn until<T>(what: impl Fn() -> Option<T>) -> T {
        let polled = async {
            loop {
                if let Some(found) = what() {
                    return found;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(WAIT, polled).await.expect("in time")
    }

    #[tokio::test]
    async fn a_rose_circuit_records_qualified_data_options_and_the_clear_it_is_disconnected_with() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        let client = client(double).await;
        let endpoint = bound(&recorder, &client).await;
        let circuit = endpoint.dial(dial()).await.unwrap().connected().await.unwrap();
        circuit.writer().send_qualified(Bytes::from_static(b"q")).await.unwrap();
        let qualified = until(|| Some(recorder.qualified(0)).filter(|sent| !sent.is_empty()));
        assert_eq!(qualified.await, [Bytes::from_static(b"q")]);
        let set = tokio::time::timeout(WAIT, circuit.writer().set(t2(45))).await.unwrap();
        assert_eq!(set.unwrap(), Ok(t2(45)));
        assert_eq!(recorder.rose_options(0), vec![v1::rose::Option::from(t2(45))]);
        let clear = rose::Cause { cause: 0x09, diagnostic: 0x30 };
        let closed = tokio::time::timeout(WAIT, circuit.disconnect(Some(clear))).await.unwrap();
        let cleared = rose::Cleared {
            cause: rose::Cause { cause: 0, diagnostic: 0 },
            local: false,
            failed_at: None,
        };
        assert_eq!(closed, Closed::Ended(Cause::Protocol(cleared)));
        assert_eq!(recorder.disconnects(0), 1);
        assert_eq!(
            recorder.rose_clears(0),
            vec![Some(v1::rose::Clear { cause: 0x09, diagnostic: 0x30 })]
        );
    }

    fn interrupt_data(octets: &'static [u8]) -> InterruptData {
        InterruptData::new(Bytes::from_static(octets)).unwrap()
    }

    #[tokio::test]
    async fn a_rose_circuit_sends_interrupts_has_each_answered_and_hears_the_far_ends() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        let client = client(double).await;
        let endpoint = bound(&recorder, &client).await;
        let mut circuit = endpoint.dial(dial()).await.unwrap().connected().await.unwrap();
        let writer = circuit.writer();
        let interrupting = writer.interrupt(interrupt_data(b"i"));
        let interrupted = tokio::time::timeout(WAIT, interrupting).await.unwrap();
        assert_eq!(interrupted.unwrap(), Ok(()));
        assert_eq!(recorder.interrupts(0), vec![Bytes::from_static(b"i")]);
        recorder.interrupts_on(0, Bytes::from_static(b"j"));
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert_eq!(received, Received::Interrupt(interrupt_data(b"j")));
    }

    #[tokio::test]
    async fn a_rose_call_with_no_circuit_set_is_cleared_with_the_cause_the_test_gives() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        let client = client(double).await;
        let endpoint = client
            .bind::<Rose>(Bind { name: name(), backlog: None, answer_time: None })
            .await
            .unwrap();
        let cleared = rose::Cleared {
            cause: rose::Cause { cause: 0x0d, diagnostic: 0x43 },
            local: false,
            failed_at: None,
        };
        recorder.rose_clears_with(cleared.clone());
        let refused = endpoint.dial(dial()).await.unwrap().connected().await.err();
        assert!(
            matches!(refused, Some(NotConnected::Failed(Cause::Protocol(why))) if why == cleared)
        );
    }

    #[tokio::test]
    async fn a_held_rose_call_connects_when_the_test_says() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        recorder.hold_calls();
        let client = client(double).await;
        let endpoint = bound(&recorder, &client).await;
        let dialing = endpoint.dial(dial()).await.unwrap();
        until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
        recorder.connects_held(0);
        let connected = tokio::time::timeout(WAIT, dialing.connected()).await.unwrap();
        assert_eq!(connected.unwrap().established(), &established());
    }

    #[tokio::test]
    async fn a_rose_circuit_is_told_of_a_reset_with_its_cause() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        let client = client(double).await;
        let endpoint = bound(&recorder, &client).await;
        let mut circuit = endpoint.dial(dial()).await.unwrap().connected().await.unwrap();
        recorder.rose_resets(0, rose::Cause { cause: 0x07, diagnostic: 0x01 });
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert_eq!(received, Received::Reset(rose::Cause { cause: 0x07, diagnostic: 0x01 }));
    }

    #[tokio::test]
    async fn after_a_reset_what_is_written_is_cut_at_the_largest_packet_the_circuit_takes_now() {
        let (double, recorder) = Double::recording();
        recorder.identity_as(identity());
        recorder.figures_as(Some(Figures::default()));
        let client = client(double).await;
        let endpoint = bound(&recorder, &client).await;
        let mut circuit = endpoint.dial(dial()).await.unwrap().connected().await.unwrap();
        recorder.rose_circuits_as(Some(rose::Established { largest_packet: 128, ..established() }));
        recorder.rose_resets(0, rose::Cause { cause: 0x07, diagnostic: 0x01 });
        let received = tokio::time::timeout(WAIT, circuit.recv()).await.unwrap();
        assert_eq!(received, Received::Reset(rose::Cause { cause: 0x07, diagnostic: 0x01 }));
        let writer = circuit.writer();
        let writing = writer.write(Bytes::from(vec![0x55; 200]), u32::MAX);
        assert_eq!(tokio::time::timeout(WAIT, writing).await.unwrap(), Ok(()));
        let written = until(|| Some(recorder.written(0)).filter(|sent| sent.len() >= 2)).await;
        assert_eq!(written.iter().map(Bytes::len).collect::<Vec<_>>(), [128, 72]);
    }

    #[tokio::test]
    async fn the_station_identity_set_is_the_configuration_packetd_gives() {
        let (double, recorder) = Double::recording();
        let node = Node {
            ax25: id("KZ2X-1"),
            address: Address::parse_str("3100123456").unwrap(),
            coverage: Vec::new(),
            far_ends: Default::default(),
        };
        let identity = Identity { netrom: None, rose: Some(node), arngll: None, ports: Vec::new() };
        recorder.identity_as(identity.clone());
        let client = client(double).await;
        let configuration = client.configuration().await.unwrap();
        assert_eq!(configuration.identity, identity);
    }

    #[tokio::test]
    async fn a_double_refuses_a_name_that_is_none_of_the_stations_as_packetd_does() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let refused = async |asked: rose::Name| {
            let bind = Bind { name: asked, backlog: None, answer_time: None };
            client.bind::<Rose>(bind).await.err().map(|why| why.reason())
        };
        let elsewhere = rose::Name::new(at("2403110200"));
        assert_eq!(refused(name()).await, Some(Some(ErrorReason::NotConfigured)));
        recorder.identity_as(identity());
        assert_eq!(refused(elsewhere).await, Some(Some(ErrorReason::AddressNotAvailable)));
        assert_eq!(refused(name()).await, None);
    }
}

#[cfg(feature = "full")]
mod arngll_packets {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;

    use crate::packet::Handle;
    use crate::packet::double::{Double, serve_at};
    use crate::types::arngll::{Address, Group, Protocol};
    use crate::types::port;
    use crate::wire::arngll::{self, Arngll, Destination, ListenEvent, Protocols};
    use crate::wire::link::{Offers, Port};

    const WAIT: Duration = Duration::from_secs(5);

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn uhf() -> port::Name {
        port::Name::parse("uhf").unwrap()
    }

    fn ham(text: &str) -> Address {
        Address::parse(text).unwrap()
    }

    fn bind() -> arngll::Bind {
        let name = arngll::Name {
            address: ham("N6DRC"),
            port: uhf(),
            groups: vec![Group::Ipv4([0, 0, 1])],
            protocols: Protocols::new([Protocol::new(4).unwrap()]),
        };
        arngll::Bind { name }
    }

    async fn bound(client: &Handle) -> crate::packet::Endpoint<Arngll> {
        client.bind::<Arngll>(bind()).await.unwrap()
    }

    fn send() -> arngll::Send {
        arngll::Send {
            port: uhf(),
            source: ham("N6DRC"),
            destination: Destination::Station(ham("NA1SS")),
            relay: None,
            acknowledge: Some(true),
            payload: Bytes::from_static(b"ip"),
            mode: None,
            protocol: Protocol::new(4),
        }
    }

    #[tokio::test]
    async fn an_arngll_bind_lists_its_protocols_and_groups() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        bound(&client).await;
        let asked =
            v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Arngll(bind().into())) };
        assert_eq!(recorder.binds(), vec![asked]);
    }

    #[tokio::test]
    async fn a_packet_fed_to_an_arngll_endpoint_arrives() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let mut endpoint = bound(&client).await;
        let received = arngll::Received {
            port: uhf(),
            at: jiff::Timestamp::UNIX_EPOCH,
            source: ham("NA1SS"),
            destination: Destination::Station(ham("N6DRC")),
            relayed: None,
            payload: Bytes::from_static(b"ip"),
            reception: None,
            protocol: Protocol::new(4),
        };
        recorder.arngll_hears(0, received.clone());
        let arrived = tokio::time::timeout(WAIT, endpoint.next()).await.unwrap();
        assert_eq!(arrived, Some(ListenEvent::Received(received)));
    }

    #[tokio::test]
    async fn an_arngll_packet_sent_is_recorded_and_acknowledged_or_not() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let sent = client.send_arngll(send()).await.unwrap();
        assert_eq!(sent, arngll::Sent { acknowledged: true, tries: 1 });
        recorder.acknowledges(false);
        let sent = client.send_arngll(send()).await.unwrap();
        assert_eq!(sent, arngll::Sent { acknowledged: false, tries: 3 });
        let asked = v1::SendPktRequest {
            packet: Some(v1::send_pkt_request::Packet::Arngll(send().into())),
        };
        assert_eq!(recorder.sent(), vec![asked.clone(), asked]);
    }

    #[tokio::test]
    async fn the_groups_set_are_recorded() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let endpoint = bound(&client).await;
        endpoint.set_groups(vec![Group::Ipv4([0, 0, 22])]).await.unwrap();
        let groups = recorder.groups_set();
        assert_eq!(groups.len(), 1);
        let ipv4: v1::arngll::Group = Group::Ipv4([0, 0, 22]).into();
        assert_eq!(groups[0].groups, vec![ipv4]);
    }

    #[tokio::test]
    async fn the_ports_are_what_the_test_says() {
        let (double, recorder) = Double::recording();
        let port = Port {
            name: uhf(),
            offers: Offers::Wire,
            bit_rate: 9600,
            largest_frame: 200,
            arngll_protocol: Protocol::new(4),
        };
        recorder.ports_as(vec![port.clone()]);
        let client = client(double).await;
        assert_eq!(client.ports().await.unwrap(), vec![port]);
    }

    #[tokio::test]
    async fn the_groups_set_survive_a_lost_registration() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let endpoint = bound(&client).await;
        endpoint.set_groups(vec![Group::Ipv4([0, 0, 22])]).await.unwrap();
        recorder.end_registration();
        let rebound = async {
            while recorder.binds().len() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            recorder.binds()
        };
        let binds = tokio::time::timeout(WAIT, rebound).await.unwrap();
        let mut expected = bind();
        expected.name.groups = vec![Group::Ipv4([0, 0, 22])];
        let asked =
            v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Arngll(expected.into())) };
        assert_eq!(binds[1], asked);
    }
}

#[cfg(feature = "full")]
mod monitoring {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;
    use urf_protocol::ax25::{ControlField, Final, Pid, PollFinal, UnnumberedKind};

    use crate::packet::Handle;
    use crate::packet::double::{Double, serve_at};
    use crate::types::ax25::Frame;
    use crate::types::port;
    use crate::types::station::testing::id;
    use crate::wire::ax25;
    use crate::wire::monitor::{Event, Frame as Monitored, How, Observed, Seen, Watch, Watched};

    const WAIT: Duration = Duration::from_secs(5);

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn vhf() -> port::Name {
        port::Name::parse("vhf").unwrap()
    }

    fn frames_on_vhf() -> Watch {
        Watch {
            watched: Watched::Frames,
            ports: vec![vhf()],
            directions: vec![],
            ax25: None,
            arngll: None,
        }
    }

    fn beacon() -> Frame {
        Frame {
            src: id("KZ2X-1"),
            dst: id("BEACON"),
            via: vec![],
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Final(Final::NotFinal),
            },
            pid: Some(Pid::NoLayer3),
            info: Bytes::from_static(b"hello"),
        }
    }

    fn heard() -> Event {
        Event::Observed(Box::new(Observed {
            port: vhf(),
            at: jiff::Timestamp::UNIX_EPOCH,
            how: How::Received(None),
            frame: Monitored::Ax25(Seen { frame: beacon(), modulus_known: false }),
        }))
    }

    async fn until(what: impl Fn() -> bool) {
        let polled = async {
            while !what() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(WAIT, polled).await.expect("in time");
    }

    #[tokio::test]
    async fn a_monitor_is_recorded_and_sees_each_event_the_double_observes() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let mut monitor = client.monitor(frames_on_vhf()).await.unwrap();
        assert_eq!(recorder.watches(), vec![v1::MonitorRequest::from(frames_on_vhf())]);
        recorder.observes(heard());
        recorder.observes(Event::Dropped(3));
        let seen = tokio::time::timeout(WAIT, monitor.next()).await.unwrap();
        assert_eq!(seen, Some(heard()));
        let seen = tokio::time::timeout(WAIT, monitor.next()).await.unwrap();
        assert_eq!(seen, Some(Event::Dropped(3)));
    }

    #[tokio::test]
    async fn a_monitor_dropped_is_no_longer_watching() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let first = client.monitor(frames_on_vhf()).await.unwrap();
        let _second = client.monitor(frames_on_vhf()).await.unwrap();
        assert_eq!(recorder.watching(), 2);
        drop(first);
        until(|| recorder.watching() == 1).await;
    }

    #[tokio::test]
    async fn a_raw_frame_sent_is_recorded_as_sent() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let raw = ax25::SendRaw { port: vhf(), frame: beacon(), mode: None };
        client.send_raw(raw.clone()).await.unwrap();
        let sent =
            v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25Raw(raw.into())) };
        assert_eq!(recorder.sent(), vec![sent]);
    }

    #[tokio::test]
    async fn a_raw_frame_is_refused_with_source_not_bound_once_the_double_is_told_to() {
        let (double, recorder) = Double::recording();
        recorder.refuse_raw_frames();
        let client = client(double).await;
        let raw = ax25::SendRaw { port: vhf(), frame: beacon(), mode: None };
        let refused = client.send_raw(raw).await.expect_err("refused");
        assert_eq!(refused.reason(), Some(v1::ErrorReason::SourceNotBound));
        assert_eq!(recorder.sent().len(), 1);
    }
}

#[cfg(feature = "full")]
mod tables {
    use std::collections::BTreeSet;

    use crate::packet::double::{Double, serve_at};
    use crate::packet::{Error, Handle};
    use crate::types::netrom::Alias;
    use crate::types::netrom::routing::{Destination, Obsolescence, Quality, Word};
    use crate::types::port;
    use crate::types::station::testing::id;
    use crate::wire::Via;
    use crate::wire::station::{Neighbor, NeighborOptions, NeighborStatus, Routes};
    use crate::wire::{ax25, rose};

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn vhf() -> port::Name {
        port::Name::parse("vhf").unwrap()
    }

    #[tokio::test]
    async fn the_routes_are_what_the_test_says() {
        let (double, recorder) = Double::recording();
        let routes = Routes {
            destinations: vec![Destination {
                station: id("KZ2Y"),
                aliases: vec![Alias::new("KZYNOD").unwrap()],
                neighbor: id("KZ2Y"),
                quality: Quality::new(192).unwrap(),
                word: Word::Netrom { obsolescence: Obsolescence::count(5).unwrap() },
                port: vhf(),
            }],
            rose: Vec::new(),
            loopback: Vec::new(),
        };
        recorder.routes_as(routes.clone());
        let client = client(double).await;
        assert_eq!(client.routes().await.unwrap(), routes);
    }

    #[tokio::test]
    async fn the_neighbors_are_what_the_test_says() {
        let (double, recorder) = Double::recording();
        let neighbors = vec![NeighborStatus {
            neighbor: Neighbor {
                port: vhf(),
                address: id("KZ2Y"),
                via: Via::new(vec![id("RELAY")]).unwrap(),
                mode: None,
                netrom: None,
                max_calls: None,
                options: NeighborOptions {
                    link: BTreeSet::from([ax25::Workaround::LongInfoFields]),
                    call: BTreeSet::from([rose::Workaround::MessagePerPacket]),
                },
            },
            configured: false,
            heard_in: None,
            last_heard: None,
            frames_sent: 3,
            frames_received: 4,
            bytes_sent: 30,
            bytes_received: 40,
            conditions: None,
            quality: Some(192),
            rose: None,
        }];
        recorder.neighbors_as(neighbors.clone());
        let client = client(double).await;
        assert_eq!(client.neighbors().await.unwrap(), neighbors);
    }

    #[tokio::test]
    async fn the_routes_and_neighbors_are_refused_when_the_test_gives_none() {
        let (double, _) = Double::recording();
        let client = client(double).await;
        assert!(matches!(client.routes().await, Err(Error::Refused(_))));
        assert!(matches!(client.neighbors().await, Err(Error::Refused(_))));
    }
}
