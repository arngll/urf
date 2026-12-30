// SPDX-License-Identifier: ISC

use tokio::sync::broadcast;
use urf::circuit::{Close, Received as Got};
use urf::dial::SocketPath;
use urf::monitor;
use urf::monitor::wire::{Event, Seen};
use urf::packet::{Arrival, Dialing, Handle, Received};
use urf::packetd::{NotConnected, Protocol as Attached, ProtocolError, Sockets};
use urf::session::{Established, Info, Ringing, Router};
use urf::transport::{self, Address, Endpoint, Protocol as Over};
use urf_config::destinations::Destinations;
use urf_protocol::ax25::{Seq, SupervisoryKind};

use super::client::{Cable, soon};
use super::*;
use crate::listener::Called;

const IDENTITY: &str = r#"
netrom {
    id "KZ2X-3"
    route "N7LEM" port="vhf" quality=200
}
rose {
    ax25 "KZ2X-1"
    address "2043651001"
    address "2043651002"
    route "2043" via="N7LEM" port="vhf"
    node "2080175526" "F6BVP-10"
}
"#;

const SERVICES: &str = r#"
services {
    chat {
        address ax25 "KZ2X-2"
        address netrom "KZCHAT" quality=200
    }
}
"#;

struct Recorder(mpsc::UnboundedSender<(Info, Established)>);

#[async_trait::async_trait]
impl Router for Recorder {
    async fn route(&self, call: Box<dyn Ringing>) {
        let info = call.info().clone();
        if let Ok(established) = call.answer().await {
            let _ = self.0.send((info, established));
        }
    }
}

struct Attachment {
    protocol: Attached,
    calls: mpsc::UnboundedReceiver<(Info, Established)>,
    monitor: broadcast::Receiver<Event>,
}

impl Attachment {
    async fn to(station: &Station, at: &SocketPath, configuration: &str) -> Self {
        Self::over(&station.serve_control().await, at, configuration).await
    }

    async fn over(control: &SocketPath, at: &SocketPath, configuration: &str) -> Self {
        let text = format!(
            "station {{ id \"KZ2X\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\n{configuration}"
        );
        let config = urf_config::testing::parse(&text).unwrap();
        let destinations = Destinations::from_config(&config).unwrap();
        let listeners = urf_config::packetd::listeners(&config, &destinations);
        let (events, monitor) = broadcast::channel(64);
        let identity = urf_config::packetd::identity(&config, &listeners);
        let sockets =
            Sockets { control: control.clone(), clients: at.clone().into(), descriptors: None };
        let protocol = Attached::bring_up(sockets, listeners, identity, events);
        let (arrived, calls) = mpsc::unbounded_channel();
        protocol.listen(Arc::new(Recorder(arrived)));
        until(async || protocol.status().await.is_ok()).await;
        Self { protocol, calls, monitor }
    }

    async fn called(&mut self) -> (Info, Established) {
        soon(self.calls.recv()).await.unwrap()
    }
}

async fn until(mut holds: impl AsyncFnMut() -> bool) {
    soon(async {
        while !holds().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

async fn bound(client: &Handle, endpoints: usize) {
    until(async || {
        let held = client.objects().await.unwrap();
        held.ax25.endpoints.len() + held.netrom.endpoints.len() + held.rose.endpoints.len()
            == endpoints
    })
    .await;
}

async fn answered(station: &Station, kind: Kind, called: Called) {
    until(async || station.switch.listeners().listens_at(kind, called)).await;
}

fn x121(digits: &str) -> X121 {
    digits.parse().unwrap()
}

fn kz2x_7() -> Endpoint {
    Endpoint {
        called: transport::Called::Ax25 { port: None, dst: id("KZ2X-7"), via: vec![] },
        src: id("N7LEM"),
    }
}

async fn failed(call: impl Future<Output = Result<Established, ProtocolError>>) -> String {
    soon(call).await.err().expect("the call fails").to_string()
}

#[tokio::test]
async fn a_call_placed_is_named_by_its_ends_and_what_it_sends_is_cut_at_the_circuits_paclen() {
    let station = station();
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let attached = Attachment::to(&station, &at, "").await;
    let mut endpoint = client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let answering = async {
        let mut rung = client::ring(&mut endpoint).await;
        rung.answer(Settings::default()).await.unwrap()
    };
    let (placed, mut far) = tokio::join!(soon(attached.protocol.connect(kz2x_7())), answering);
    let mut placed = placed.unwrap();
    assert_eq!((placed.protocol, placed.port), (Over::Ax25, Some(port::Name::local())));

    let paclen = far.established().effective.paclen as usize;
    let written = Bytes::from(vec![b'x'; paclen * 2 + 1]);
    placed.circuit.sender().send(written).await.unwrap();
    for length in [paclen, paclen, 1] {
        let packet = Received::Packet(Bytes::from(vec![b'x'; length]));
        assert_eq!(soon(far.recv()).await, packet);
    }
    far.send(Bytes::from_static(b"hello")).await.unwrap();
    assert_eq!(soon(placed.circuit.recv()).await, Got::Data(Bytes::from_static(b"hello")));
    drop(far);
    assert_eq!(soon(placed.circuit.recv()).await, Got::Closed(Close::normal()));
}

#[tokio::test]
async fn text_for_a_link_that_segments_still_goes_out_in_packets_of_the_links_paclen() {
    let station = station();
    let attached = Attachment::to(&station, &station.serve().await, "").await;
    let vhf = "vhf".parse::<port::Name>().unwrap();
    let endpoint = Endpoint {
        called: transport::Called::Ax25 { port: Some(vhf), dst: id("W1AW"), via: vec![] },
        src: id("N7LEM"),
    };
    let answering = async {
        let asked = Frame::parse(&station.on_the_air().await).unwrap();
        let agreed = response(Unnumbered::Xid, "N7LEM").with_info(asked.info().clone());
        station.hears(&agreed);
        assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabme));
        station.hears(&response(Unnumbered::Ua, "N7LEM"));
    };
    let (placed, ()) = tokio::join!(soon(attached.protocol.connect(endpoint)), answering);
    let placed = placed.unwrap();
    placed.circuit.sender().send(Bytes::from(vec![b'x'; 513])).await.unwrap();
    let mut lengths = Vec::new();
    until(async || {
        for bytes in station.vhf.try_iter() {
            let frame = Frame::parse_with_modulus(&bytes, Modulus::Mod128).unwrap();
            if let ControlField::I { .. } = frame.control() {
                assert_eq!(frame.pid(), Some(Pid::NoLayer3));
                lengths.push(frame.info().len());
            }
        }
        lengths.iter().sum::<usize>() >= 513
    })
    .await;
    assert_eq!(lengths, [256, 256, 1]);
}

impl Station {
    async fn sends_text(&self) -> String {
        let frame = self.sent_frame().await;
        assert_eq!(frame.pid(), Some(Pid::NoLayer3), "{frame:?}");
        String::from_utf8(frame.info().to_vec()).unwrap()
    }
}

#[tokio::test]
async fn a_listing_and_a_prompt_in_several_writes_go_out_in_full_frames_and_one_for_the_rest() {
    let station = station();
    let mut attached = Attachment::to(&station, &station.serve().await, "").await;
    answered(&station, Kind::Ax25, Called::Station(id("KZ2X"))).await;
    station.hears(&sabm("N7LEM", "KZ2X"));
    let (_, Established { mut circuit, .. }) = attached.called().await;
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));

    circuit.send("x".repeat(4 * 256).into()).await.unwrap();
    for _ in 0..4 {
        assert_eq!(station.sends_text().await, "x".repeat(256));
    }
    let (listing, rest) = ("a".repeat(300), "b".repeat(100));
    for text in [&listing, &rest, "KZ2X> "] {
        circuit.send(text.to_owned().into()).await.unwrap();
    }
    let outbound = circuit.outbound().unwrap();
    let reading = tokio::spawn(async move { circuit.recv().await });
    until(async || outbound.outgoing().await.unwrap().accepted == 4 * 256 + 406).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(station.vhf.is_empty());

    let acknowledged = Seq::new(4, Modulus::Mod8).unwrap();
    let kind = SupervisoryKind::Rr;
    let rr = Frame::response_s(id("KZ2X"), id("N7LEM"), kind, acknowledged, Final::NotFinal);
    station.hears(&rr);
    assert_eq!(station.sends_text().await, "a".repeat(256));
    assert_eq!(station.sends_text().await, format!("{}{rest}KZ2X> ", "a".repeat(44)));
    reading.abort();
}

#[tokio::test]
async fn what_was_written_before_a_circuit_is_let_go_of_still_arrives() {
    let station = station();
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let attached = Attachment::to(&station, &at, "").await;
    let mut endpoint = client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let answering = async {
        let mut rung = client::ring(&mut endpoint).await;
        rung.answer(Settings::default()).await.unwrap()
    };
    let (placed, mut far) = tokio::join!(soon(attached.protocol.connect(kz2x_7())), answering);
    let placed = placed.unwrap();
    for text in [&b"one"[..], b"two"] {
        placed.circuit.sender().send(Bytes::from_static(text)).await.unwrap();
    }
    drop(placed);
    assert_eq!(soon(far.recv()).await, Received::Packet(Bytes::from_static(b"one")));
    assert_eq!(soon(far.recv()).await, Received::Packet(Bytes::from_static(b"two")));
    assert_eq!(soon(far.recv()).await, Received::Closed(client::disconnected()));
}

#[tokio::test]
async fn a_program_calls_from_the_stations_address_and_its_call_ends_when_it_goes() {
    let station = station();
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let _attached = Attachment::to(&station, &at, "").await;
    answered(&station, Kind::Ax25, Called::Station(id("KZ2X"))).await;
    let mut endpoint = client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let from_the_station = || Endpoint {
        called: transport::Called::Ax25 { port: None, dst: id("KZ2X-7"), via: vec![] },
        src: id("KZ2X"),
    };

    let program = Attached::attach(&at.into(), broadcast::channel(4).0);
    let answering = async {
        let mut rung = client::ring(&mut endpoint).await;
        assert_eq!(rung.caller().remote, id("KZ2X"));
        rung.answer(Settings::default()).await.unwrap()
    };
    let (placed, mut far) = tokio::join!(soon(program.connect(from_the_station())), answering);
    drop((placed.unwrap(), program));
    assert_eq!(soon(far.recv()).await, Received::Closed(client::disconnected()));
}

#[tokio::test]
async fn a_call_that_fails_says_busy_or_that_there_is_no_route() {
    let station = station_with(true, true);
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let attached = Attachment::to(&station, &at, IDENTITY).await;
    let mut endpoint = client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let refusing = async {
        client::ring(&mut endpoint).await.reject(None).await;
    };
    let (refused, ()) = tokio::join!(soon(attached.protocol.connect(kz2x_7())), refusing);
    assert_eq!(refused.err(), Some(ProtocolError::NotConnected(NotConnected::Refused)));
    let nowhere =
        Endpoint { called: transport::Called::Netrom { dst: id("W1AW") }, src: id("N7LEM") };
    assert_eq!(failed(attached.protocol.connect(nowhere)).await, "no route");
    let too_far = Endpoint {
        called: transport::Called::Ax25 {
            port: Some("vhf".parse::<port::Name>().unwrap()),
            dst: id("W1AW"),
            via: vec![id("RELAY"); 9],
        },
        src: id("N7LEM"),
    };
    let said = failed(attached.protocol.connect(too_far)).await;
    assert_eq!(said, "via: 9 digipeaters are too many");
}

#[tokio::test]
async fn a_netrom_name_that_no_node_is_called_by_is_called_as_an_alias() {
    let station = station_with(true, true);
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let identity = format!(
        "{IDENTITY}reserve {{\n    address netrom \"KZ2X-7\"\n    address netrom \"KZXCHT-2\"\n}}\n"
    );
    let attached = Attachment::to(&station, &at, &identity).await;
    let advertisement = |alias: &str| netrom::wire::Advertisement {
        alias: Alias::new(alias).unwrap(),
        quality: Quality::new(255).unwrap(),
    };
    let named = |call: &str, alias: &str| Bind {
        name: netrom::wire::Name::Station { id: id(call), advertise: vec![advertisement(alias)] },
        backlog: None,
        answer_time: None,
    };
    let mut chat = client.bind::<Netrom>(named("KZ2X-7", "KZXCHT")).await.unwrap();
    let mut other = client.bind::<Netrom>(named("KZXCHT-2", "KZXOTH")).await.unwrap();
    for (dst, endpoint) in [("KZXCHT", &mut chat), ("KZXCHT-2", &mut other)] {
        let call =
            Endpoint { called: transport::Called::Netrom { dst: id(dst) }, src: id("N7LEM") };
        let answering = async {
            let Some(Arrival::Ring(mut rung)) = soon(endpoint.next()).await else {
                panic!("the call to {dst} rings where it is answered");
            };
            soon(rung.answer(Settings::default())).await.unwrap()
        };
        let (placed, _answered) = tokio::join!(soon(attached.protocol.connect(call)), answering);
        assert!(placed.is_ok());
    }
    let nobody =
        Endpoint { called: transport::Called::Netrom { dst: id("KZXCHT-3") }, src: id("N7LEM") };
    assert_eq!(failed(attached.protocol.connect(nobody)).await, "no route");
}

#[tokio::test]
async fn a_call_over_each_protocol_reaches_the_station_with_who_called_whom() {
    let station = station_with(true, true);
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let mut attached = Attachment::to(&station, &at, &format!("{IDENTITY}{SERVICES}")).await;
    bound(&client, 10).await;
    answered(&station, Kind::Ax25, Called::Station(id("KZ2X-2"))).await;
    answered(&station, Kind::Netrom, Called::Station(id("KZ2X-2"))).await;
    let kz2x = Called::Rose { address: x121("2043651002"), ax25: Some(id("KZ2X")) };
    answered(&station, Kind::Rose, kz2x).await;

    let dial = ax25::wire::Dial { destination: id("KZ2X-2"), port: None, ..to_w1aw() };
    let dialing: Dialing<Ax25> = client.dial(client::n7lem(), dial).await.unwrap();
    let (info, Established { mut circuit, .. }) = attached.called().await;
    assert_eq!((info.protocol, info.port()), (Over::Ax25, Some(&port::Name::local())));
    assert_eq!(info.remote, Address::Station(id("N7LEM")));
    assert_eq!((info.local, info.user), (Address::Station(id("KZ2X-2")), None));
    let far = soon(dialing.connected()).await.unwrap();
    far.send(Bytes::from_static(b"hello")).await.unwrap();
    assert_eq!(soon(circuit.recv()).await, Got::Data(Bytes::from_static(b"hello")));

    let dial = netrom::wire::Dial {
        destination: netrom::wire::Called::Node(id("KZ2X-2")),
        user: id("N7LEM"),
        through: None,
        options: Settings::default(),
    };
    let _dialing: Dialing<Netrom> = client.dial(netrom::wire::Name::CallsOnly, dial).await.unwrap();
    let (info, _answered) = attached.called().await;
    assert_eq!((info.protocol, info.port()), (Over::Netrom, None));
    assert_eq!(info.remote, Address::Station(id("KZ2X-3")));
    assert_eq!((info.local, info.user), (Address::Station(id("KZ2X-2")), Some(id("N7LEM"))));

    let dial = rose::wire::Dial {
        destination: x121("2043651002"),
        called: Some(id("KZ2X")),
        via: rose::wire::Digipeaters::DIRECT,
        options: Settings::default(),
        user_data: Default::default(),
    };
    let from = client.rose_station(id("N7LEM")).await.unwrap();
    assert_eq!(from, rose::wire::Station { address: x121("2043651001"), ax25: id("N7LEM") });
    let _dialing: Dialing<Rose> = client.dial(rose::wire::Name::new(from), dial).await.unwrap();
    let (info, _answered) = attached.called().await;
    assert_eq!((info.protocol, info.port()), (Over::Rose, None));
    assert_eq!(info.remote, Address::X121(x121("2043651001")));
    assert_eq!((info.local, info.user), (Address::Station(id("KZ2X")), Some(id("N7LEM"))));
}

#[tokio::test]
async fn the_station_answers_at_its_services_its_node_and_each_rose_address() {
    let station = station_with(true, true);
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let _attached = Attachment::to(&station, &at, &format!("{IDENTITY}{SERVICES}")).await;
    bound(&client, 10).await;
    let held = client.objects().await.unwrap();
    let mut ax25: Vec<_> = held.ax25.endpoints.into_iter().map(|of| of.name).collect();
    ax25.sort_by_key(|name| format!("{name:?}"));
    let on_every_port = |call| ax25::wire::Name::new(id(call).into(), vec![]);
    let mut expected = vec![on_every_port("KZ2X"), on_every_port("KZ2X-2")];
    expected.sort_by_key(|name| format!("{name:?}"));
    assert_eq!(ax25, expected);

    let chat = netrom::wire::Advertisement {
        alias: Alias::new("KZCHAT").unwrap(),
        quality: Quality::new(200).unwrap(),
    };
    let mut netrom: Vec<_> = held.netrom.endpoints.into_iter().map(|of| of.name).collect();
    netrom.sort_by_key(|name| format!("{name:?}"));
    let mut expected = vec![
        netrom::wire::Name::Station { id: id("KZ2X-2"), advertise: vec![chat] },
        netrom::wire::Name::Station { id: id("KZ2X-3"), advertise: vec![] },
    ];
    expected.sort_by_key(|name| format!("{name:?}"));
    assert_eq!(netrom, expected);

    let mut rose: Vec<_> = held
        .rose
        .endpoints
        .into_iter()
        .map(|of| (of.name.address().to_string(), of.name.ax25().map(|ax25| ax25.to_string())))
        .collect();
    rose.sort();
    let at = |address: &str, call: &str| (address.to_owned(), Some(call.to_owned()));
    assert_eq!(
        rose,
        [
            at("2043651001", "KZ2X"),
            at("2043651001", "KZ2X-1"),
            at("2043651001", "KZ2X-2"),
            at("2043651002", "KZ2X"),
            at("2043651002", "KZ2X-1"),
            at("2043651002", "KZ2X-2"),
        ]
    );
}

#[tokio::test]
async fn a_station_that_states_no_identity_answers_at_the_rose_address_packetd_already_has() {
    let station = station_with(true, true);
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let configure = station_wire::Configure { identity: identity(), expected_generation: None };
    station.control().await.configure(configure).await.unwrap();
    let _attached = Attachment::to(&station, &at, "").await;
    until(async || client.objects().await.unwrap().rose.endpoints.len() == 4).await;
}

#[tokio::test]
async fn the_identity_replaces_the_neighbors_and_routes_that_were_there() {
    let station = station_with(true, true);
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let control = station.control().await;
    control
        .configure(station_wire::Configure { identity: identity(), expected_generation: None })
        .await
        .unwrap();
    let vhf = "vhf".parse::<port::Name>().unwrap();
    for call in ["W1AW", "N7LEM"] {
        let neighbor = station_wire::Neighbor {
            port: vhf.clone(),
            address: id(call),
            via: Via::DIRECT,
            mode: None,
            netrom: None,
            max_calls: None,
            options: station_wire::NeighborOptions::default(),
        };
        control.neighbor_add(neighbor).await.unwrap();
    }
    let route = |digits: u32, neighbor: &str| rose::wire::Route {
        prefix: x121("2043000000"),
        digits: Bounded::new(digits).unwrap(),
        neighbor: id(neighbor),
        port: vhf.clone(),
    };
    control.route_add(station_wire::RouteAdd::Rose(route(3, "W1AW"))).await.unwrap();
    let gone = rose::wire::NamedNode { ax25: id("F6BVP-8"), address: x121("2080175520") };
    control.route_add(station_wire::RouteAdd::RoseNode(gone)).await.unwrap();

    let named = format!("{IDENTITY}services {{ node {{ address netrom \"OZARK\" }} }}\n");
    let attached = Attachment::to(&station, &at, &named).await;
    let there = client.neighbors().await.unwrap();
    let there: Vec<_> = there.into_iter().filter(|of| of.configured).collect();
    assert_eq!(there.iter().map(|of| of.neighbor.address).collect::<Vec<_>>(), [id("N7LEM")]);
    let routes = client.routes().await.unwrap();
    assert_eq!(routes.rose, [route(4, "N7LEM")]);
    let f6bvp_10 = rose::wire::NamedNode { ax25: id("F6BVP-10"), address: x121("2080175526") };
    assert_eq!(routes.rose_nodes, [f6bvp_10]);
    let node = client.configuration().await.unwrap().identity.netrom;
    assert_eq!(
        node,
        Some(netrom::wire::Node {
            id: id("KZ2X-3"),
            alias: Alias::new("OZARK"),
            addresses: Default::default()
        })
    );

    let tables = attached.protocol.routes().await.unwrap();
    let neighbor = urf::netrom::routing::Neighbor {
        station: id("N7LEM"),
        port: vhf,
        quality: Quality::new(200).unwrap(),
        locked: true,
    };
    assert_eq!(tables.neighbors, [neighbor]);
}

#[tokio::test]
async fn a_restarted_packetd_is_given_the_identity_again_and_answered_at_again() {
    let (before, after) = (station_with(true, true), station_with(true, true));
    let cable = Cable::to(&before).await;
    let near = before.socket("control-cable.sock");
    let control = Cable::between(near, before.serve_control().await).await;
    let mut attached = Attachment::over(control.at(), cable.at(), IDENTITY).await;
    bound(&before.client().await, 6).await;
    control.cut();
    cable.cut();
    control.mend(after.serve_control().await);
    cable.mend(after.serve().await);
    let client = after.client().await;
    soon(async {
        while client.configuration().await.unwrap().identity.netrom.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    bound(&client, 6).await;
    answered(&after, Kind::Ax25, Called::Station(id("KZ2X"))).await;
    let dial = ax25::wire::Dial { destination: id("KZ2X"), port: None, ..to_w1aw() };
    let _dialing: Dialing<Ax25> = client.dial(client::n7lem(), dial).await.unwrap();
    let (info, _answered) = attached.called().await;
    assert_eq!(info.remote, Address::Station(id("N7LEM")));
}

#[tokio::test]
async fn the_stations_status_counts_its_endpoints_and_lists_its_circuits() {
    let station = station();
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let mut attached = Attachment::to(&station, &at, "").await;
    answered(&station, Kind::Ax25, Called::Station(id("KZ2X"))).await;
    let dial = ax25::wire::Dial { destination: id("KZ2X"), port: None, ..to_w1aw() };
    let dialing: Dialing<Ax25> = client.dial(client::n7lem(), dial).await.unwrap();
    let (info, answered) = attached.called().await;
    let _far = soon(dialing.connected()).await.unwrap();
    until(async || client.objects().await.unwrap().ax25.endpoints.len() == 1).await;
    let status = attached.protocol.status().await.unwrap();
    assert_eq!((status.listeners, status.circuits.len()), (1, 2));
    let ours = status.circuits.iter().find(|of| of.circuit == answered.id).unwrap();
    assert!(ours.inbound);
    assert_eq!((&ours.remote, &ours.local), (&info.remote, &info.local));
    assert_eq!((ours.protocol, &ours.port), (Over::Ax25, &Some(port::Name::local())));
}

#[tokio::test]
async fn a_ui_frame_is_sent_from_a_callsign_nobody_has_bound_and_is_seen_by_the_monitor() {
    let station = station();
    let mut attached = Attachment::to(&station, &station.serve().await, "").await;
    let vhf = "vhf".parse::<port::Name>().unwrap();
    let text = Bytes::from_static(b"N7LEM beacon");
    let seen = soon(async {
        loop {
            let via = [id("RELAY")];
            attached
                .protocol
                .send_ui(&vhf, id("N7LEM"), id("ID"), &via, text.clone())
                .await
                .unwrap();
            let on_the_air = station.on_the_air().await;
            station.gives_the_modem(&on_the_air);
            let waited = Duration::from_millis(50);
            if let Ok(event) = tokio::time::timeout(waited, attached.monitor.recv()).await {
                break (event.unwrap(), on_the_air);
            }
        }
    });
    let (Event::Observed(observed), on_the_air) = seen.await else { panic!("a frame is seen") };
    let monitor::wire::Frame::Ax25(Seen { frame, .. }) = observed.frame else {
        panic!("an AX.25 frame")
    };
    assert_eq!((frame.src, frame.dst), (id("N7LEM"), id("ID")));
    assert_eq!(frame.via.iter().map(|hop| hop.id).collect::<Vec<_>>(), [id("RELAY")]);
    assert_eq!((frame.pid, frame.info), (Some(Pid::NoLayer3), text));
    assert_eq!(Frame::parse(&on_the_air).unwrap().info(), &b"N7LEM beacon"[..]);
}

#[tokio::test]
async fn a_service_answers_only_on_the_ports_it_names_and_not_on_one_there_is_not() {
    let station = station();
    let at = station.serve().await;
    let client = client::registered(&at).await;
    let services = r#"
services {
    chat { address ax25 "KZ2X-2" ports="uhf" }
    convers { address ax25 "KZ2X-4" ports="hf" }
}
"#;
    let _attached = Attachment::to(&station, &at, services).await;
    until(async || client.objects().await.unwrap().ax25.endpoints.len() == 2).await;
    let held = client.objects().await.unwrap().ax25.endpoints;
    let mut ports: Vec<_> = held.into_iter().map(|of| of.name.ports).collect();
    ports.sort_by_key(Vec::len);
    assert_eq!(ports, [vec![], vec!["uhf".parse::<port::Name>().unwrap()]]);
}
