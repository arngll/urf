// SPDX-License-Identifier: ISC

use urf::arngll::wire::EndpointStatus as ArngllEndpoint;
use urf::packet::calls::{
    AttachEvent, AttachRequest, CircuitStatus, Control, DialedStatus, EndpointStatus, Figures,
    Response as Said, RingingStatus, SequenceNumbers,
};
use urf::packet::wire::State;
use urf::station::wire::{Objects, ProtocolObjects};
use urf_protocol::ax25::SupervisoryKind;

use super::*;

impl Station {
    pub(super) async fn objects(&self, client: &Client) -> Objects {
        let reply = self.service.objects(from(client, v1::ObjectsRequest {})).await;
        reply.unwrap().into_inner().try_into().unwrap()
    }

    async fn status(
        &self,
        client: &Client,
        circuit: &calls::Circuit<Ax25>,
    ) -> Result<CircuitStatus<Ax25>, Status> {
        let circuit = Some(v1::circuit_stat_request::Circuit::Ax25(circuit.clone().into()));
        let request = from(client, v1::CircuitStatRequest { circuit });
        match self.service.circuit_stat(request).await?.into_inner().protocol.unwrap() {
            v1::circuit_stat_reply::Protocol::Ax25(status) => Ok(status.try_into().unwrap()),
            other => panic!("the status of {other:?}"),
        }
    }

    pub(super) async fn until<T>(
        &self,
        what: &str,
        mut holds: impl AsyncFnMut() -> Option<T>,
    ) -> T {
        let waited = async {
            loop {
                if let Some(held) = holds().await {
                    return held;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(SOON, waited).await.unwrap_or_else(|_| panic!("{what}"))
    }
}

#[tokio::test]
async fn circuit_stat_describes_a_circuit_from_its_answer_until_it_has_ended() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _listening, ringing) = station.ringing(&client).await;
    let before = jiff::Timestamp::now();
    let up = connected(station.answer_ax25(&client, &ringing).await.unwrap());
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
    let status = station
        .until("the link reports", async || {
            let status = station.status(&client, &up.circuit).await.unwrap();
            (status.figures.frames_sent == 1).then_some(status)
        })
        .await;
    assert!((before..=jiff::Timestamp::now()).contains(&status.since));
    assert!(status.figures.since_heard < SOON);
    let call = status.call.expect("the link's timers");
    assert_eq!((call.t1_left, call.t2_left, call.tries), (None, None, 0));
    let nearly = |whole: Duration| whole - SOON..=whole;
    assert!(nearly(Duration::from_secs(180)).contains(&call.t3_left.unwrap()));
    assert!(nearly(Duration::from_secs(600)).contains(&call.idle_left.unwrap()));
    let expected = CircuitStatus {
        number: up.number,
        circuit: Some(up.circuit.clone()),
        inbound: true,
        attached: false,
        state: State::Connected,
        since: status.since,
        established: over_afsk(ax25::wire::Version::V2_0),
        figures: Figures {
            frames_sent: 1,
            frames_received: 1,
            window: 4,
            since_heard: status.figures.since_heard,
            ..Figures::default()
        },
        call: status.call,
        ended: None,
    };
    assert_eq!(status, expected);

    let mut attached = station.attach_ax25(&client, &up.circuit).await.unwrap();
    assert!(station.status(&client, &up.circuit).await.unwrap().attached);
    attached.writes(AttachRequest::Control(Control::Disconnect(None)));
    assert_eq!(attached.reads().await, AttachEvent::Response(Said::Disconnecting));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Disc));
    let status = station.status(&client, &up.circuit).await.unwrap();
    assert_eq!((status.state, status.figures.frames_sent), (State::Disconnecting, 2));
    assert_eq!(status.since, expected.since);

    let confirms = Frame::response_u(id("KZ2X-7"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    station.hears(&confirms);
    assert_eq!(attached.reads().await, closed(Cause::Protocol(ax25::wire::Ended::Shutdown)));
    station
        .until("the circuit is gone", async || {
            let refused = station.status(&client, &up.circuit).await.err()?;
            (reason(&refused) == ErrorReason::Ended).then_some(())
        })
        .await;
}

fn window(k: u32) -> ax25::wire::Setting {
    ax25::wire::Setting::Window(Bounded::new(k).unwrap())
}

fn paclen(length: u32) -> ax25::wire::Setting {
    ax25::wire::Setting::Paclen(Bounded::new(length).unwrap())
}

impl Attached<Ax25, v1::ax25::AttachRequest> {
    async fn sets(&mut self, setting: ax25::wire::Setting) {
        self.asks(setting.clone(), setting).await;
    }

    async fn asks(&mut self, asked: ax25::wire::Setting, in_effect: ax25::wire::Setting) {
        self.writes(AttachRequest::Control(Control::Set(asked)));
        assert_eq!(self.reads().await, AttachEvent::Response(Said::Option(in_effect)));
    }
}

#[tokio::test]
async fn circuit_stat_gives_the_window_and_paclen_set_on_a_live_circuit() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _listening, ringing) = station.ringing(&client).await;
    let up = connected(station.answer_ax25(&client, &ringing).await.unwrap());
    let mut attached = station.attach_ax25(&client, &up.circuit).await.unwrap();
    let as_connected = over_afsk(ax25::wire::Version::V2_0);
    assert_eq!(up.established, as_connected);

    attached.sets(window(3)).await;
    let effective = ax25::wire::Effective { window: 3, ..as_connected.effective.clone() };
    let narrower = ax25::wire::Established { effective, ..as_connected };
    assert_eq!(station.status(&client, &up.circuit).await.unwrap().established, narrower);

    attached.sets(paclen(100)).await;
    let effective = ax25::wire::Effective { paclen: 100, ..narrower.effective.clone() };
    let shorter = ax25::wire::Established { effective, ..narrower };
    assert_eq!(station.status(&client, &up.circuit).await.unwrap().established, shorter);
}

impl Station {
    async fn window_goes_from_2_to_the_ports_4(&self, client: &Client, up: &Connected<Ax25>) {
        let mut attached = self.attach_ax25(client, &up.circuit).await.unwrap();
        assert_eq!(up.established.effective.window, 2);
        attached.sets(window(3)).await;
        attached.asks(window(7), window(4)).await;
        let status = self.status(client, &up.circuit).await.unwrap();
        assert_eq!((status.established.effective.window, status.figures.window), (4, 4));
    }
}

#[tokio::test]
async fn a_window_set_on_a_live_circuit_passes_the_one_its_call_was_answered_with() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _listening, ringing) = station.ringing(&client).await;
    let answered = station.answer_ax25_with(&client, &ringing, vec![window(2)]).await;
    station.window_goes_from_2_to_the_ports_4(&client, &connected(answered.unwrap())).await;
}

async fn placed_with(
    station: &Station,
    client: &Client,
    asked: ax25::wire::Setting,
) -> Connected<Ax25> {
    let options =
        Settings::new(vec![ax25::wire::Setting::Version(ax25::wire::Version::V2_0), asked])
            .unwrap();
    let dial = ax25::wire::Dial { options, ..to_w1aw() };
    let mut events = station.dial_ax25(client, "KZ2X-7", dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    connected(outcome(&mut events).await)
}

#[tokio::test]
async fn a_window_set_on_a_live_circuit_passes_the_one_its_call_was_placed_with() {
    let station = station();
    let client = station.registered().await;
    let up = placed_with(&station, &client, window(2)).await;
    station.window_goes_from_2_to_the_ports_4(&client, &up).await;
}

#[tokio::test]
async fn circuit_stat_gives_the_figures_and_the_paclen_of_a_circuit_under_a_listed_pid() {
    let station = station();
    let client = station.registered().await;
    let ip = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let pid = ax25::wire::Setting::Pid(ax25::wire::ClientPid::try_from(0xCC).unwrap());
    let version = ax25::wire::Setting::Version(ax25::wire::Version::V2_0);
    let options = Settings::new(vec![version.clone(), pid, paclen(64)]).unwrap();
    let dial = ax25::wire::Dial { options, ..to_w1aw() };
    let mut events = station.connect_ax25(&client, &ip.endpoint, dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "KZ2X-7"));
    let up = connected(outcome(&mut events).await);
    let status = station
        .until("the link reports", async || {
            let status = station.status(&client, &up.circuit).await.unwrap();
            (status.figures.frames_received == 1).then_some(status)
        })
        .await;
    assert_eq!((status.figures.frames_sent, status.figures.window), (1, 4));
    assert_eq!(status.established.effective.paclen, 64);

    let mut attached = station.attach_ax25(&client, &up.circuit).await.unwrap();
    attached.sets(paclen(100)).await;
    let status = station.status(&client, &up.circuit).await.unwrap();
    assert_eq!(status.established.effective.paclen, 100);

    let text = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let options = Settings::new(vec![version]).unwrap();
    let dial = ax25::wire::Dial { options, ..to_w1aw() };
    let mut events = station.connect_ax25(&client, &text.endpoint, dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let text = connected(outcome(&mut events).await);
    let status = station
        .until("the link reports", async || {
            let status = station.status(&client, &text.circuit).await.unwrap();
            (status.figures.frames_received == 1).then_some(status)
        })
        .await;
    assert_eq!(status.established.effective.paclen, 256);
}

fn xid_that_segments() -> Frame {
    let parameters = [
        0x82, 0x80, 0x00, 0x10, 0x02, 0x02, 0x21, 0x00, 0x03, 0x03, 0x82, 0xA8, 0x02, 0x06, 0x02,
        0x08, 0x00, 0x08, 0x01, 0x04,
    ];
    let asked = Frame::command_u(id("KZ2X-7"), id("N7LEM"), Unnumbered::Xid, Poll::Poll);
    Frame::parse(&[&asked.encode()[..], &parameters].concat()).unwrap()
}

fn still_there() -> Frame {
    let zero = urf_protocol::ax25::Seq::zero(Modulus::Mod128);
    Frame::response_s(id("KZ2X-7"), id("N7LEM"), SupervisoryKind::Rr, zero, Final::NotFinal)
}

fn ip_datagram() -> Frame {
    let zero = urf_protocol::ax25::Seq::zero(Modulus::Mod128);
    let pid = Pid::from(0xCC);
    let data = Bytes::from_static(b"ip");
    Frame::command_i(id("KZ2X-7"), id("N7LEM"), zero, zero, Poll::NoPoll, pid, data)
}

#[tokio::test]
async fn circuit_stat_and_the_longest_write_follow_an_xid_on_the_link_and_then_the_peers_sabm() {
    let station = station();
    let client = station.registered().await;
    let text = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut text_rings = station.listen(&client, &text.endpoint).await.unwrap();
    let ip = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let mut ip_rings = station.listen(&client, &ip.endpoint).await.unwrap();
    let to_us = |kind| Frame::command_u(id("KZ2X-7"), id("N7LEM"), kind, Poll::Poll);
    station.hears(&to_us(Unnumbered::Sabme));
    let ring: Ring<Ax25> = rung(&mut text_rings).await;
    let text = connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    station.hears(&ip_datagram());
    let ring: Ring<Ax25> = rung(&mut ip_rings).await;
    let ip = connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    let reported = async |effective: &ax25::wire::Effective, largest_packet: u32| {
        for (up, pid) in [(&text, 0xF0), (&ip, 0xCC)] {
            let effective = ax25::wire::Effective { pid, ..effective.clone() };
            let now =
                ax25::wire::Established { effective, largest_packet, ..up.established.clone() };
            station
                .until("CircuitStat gives what the link has now", async || {
                    let status = station.status(&client, &up.circuit).await.unwrap();
                    (status.established == now).then_some(())
                })
                .await;
        }
    };

    let v20 = over_afsk(ax25::wire::Version::V2_0).effective;
    let v22 = ax25::wire::Effective {
        version: Some(ax25::wire::Version::V2_2),
        modulus: Some(Modulus::Mod128),
        ..v20.clone()
    };
    reported(&v22, 256).await;
    station.hears(&xid_that_segments());
    reported(&v22, 32_639).await;
    let mut attached = [
        station.attach_ax25(&client, &text.circuit).await.unwrap(),
        station.attach_ax25(&client, &ip.circuit).await.unwrap(),
    ];
    assert_eq!(attached[1].reads().await, AttachEvent::Data(Bytes::from_static(b"ip")));
    for attached in &mut attached {
        attached.writes(AttachRequest::Data(Bytes::from(vec![0; 257])));
        attached.sets(paclen(256)).await;
    }

    station.hears(&still_there());
    station.hears(&to_us(Unnumbered::Sabm));
    reported(&v20, 256).await;
    assert_eq!(attached[0].reads().await, AttachEvent::Reset(ax25::wire::Restarted::Remote));
    for attached in &mut attached {
        attached.writes(AttachRequest::Data(Bytes::from(vec![0; 257])));
        assert_eq!(attached.over().await, Some(ErrorReason::Malformed));
    }
}

#[tokio::test]
async fn a_call_is_placed_with_no_larger_a_window_than_its_port_gives() {
    let station = station();
    let client = station.registered().await;
    let up = placed_with(&station, &client, window(7)).await;
    assert_eq!(up.established.effective.window, 4);
}

#[tokio::test]
async fn circuit_stat_gives_the_paclen_set_on_a_circuit_within_the_station_and_no_window() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, answered) = station.circuit_here(&caller, &called).await;
    let effective = async |client, circuit| {
        station.status(client, circuit).await.unwrap().established.effective
    };
    let as_connected = ax25::wire::Effective {
        version: None,
        modulus: None,
        window: 0,
        n1: 32_639,
        paclen: 32_639,
        pid: 0xF0,
        compression: false,
    };
    assert_eq!(effective(&caller, &calling).await, as_connected);

    let mut attached = station.attach_ax25(&caller, &calling).await.unwrap();
    attached.sets(paclen(100)).await;
    let shorter = ax25::wire::Effective { paclen: 100, ..as_connected.clone() };
    assert_eq!(effective(&caller, &calling).await, shorter);
    assert_eq!(effective(&called, &answered).await, as_connected, "each end has its own");
}

#[tokio::test]
async fn circuit_stat_is_for_a_circuit_of_the_clients_own() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, _answered) = station.circuit_here(&caller, &called).await;
    assert!(!station.status(&caller, &calling).await.unwrap().inbound, "this end placed the call");
    let refused = station.status(&called, &calling).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);

    let nothing = v1::CircuitStatRequest { circuit: None };
    let refused = station.service.circuit_stat(from(&caller, nothing)).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
}

fn numbered<P: Protocol>(of: &ProtocolObjects<P>) -> [Vec<(u64, bool)>; 4] {
    [
        of.endpoints.iter().map(|of| (of.number, of.endpoint.is_some())).collect(),
        of.dialed.iter().map(|of| (of.number, of.dialed.is_some())).collect(),
        of.ringing.iter().map(|of| (of.number, of.ringing.is_some())).collect(),
        of.circuits.iter().map(|of| (of.number, of.circuit.is_some())).collect(),
    ]
}

#[tokio::test]
async fn objects_lists_what_every_client_holds_and_names_only_the_callers_own() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let before = jiff::Timestamp::now();
    let asked = Bind {
        backlog: Some(Bounded::new(3).unwrap()),
        answer_time: Some(Duration::from_secs(90)),
        ..ax25("KZ2X-7")
    };
    let bound = station.bind_ax25(&one, asked).await.unwrap();
    let mut listening = station.listen(&one, &bound.endpoint).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut listening).await;
    let source = station.bind_ax25(&two, ax25("N7LEM-2")).await.unwrap();
    let mut dialing = station.connect_ax25(&two, &source.endpoint, to_w1aw()).await.unwrap();
    let ConnectEvent::<Ax25>::Dialing { dialed, number } = said(&mut dialing).await else {
        panic!("a dialed call is named first");
    };

    let mut seen = station.objects(&one).await.ax25;
    let (rang, placed) = (seen.ringing[0].since, seen.dialed[0].since);
    let now = jiff::Timestamp::now();
    assert!((before..=now).contains(&rang) && (before..=now).contains(&placed));
    assert_eq!(seen.endpoints.remove(1).number, source.number);
    let expected = ProtocolObjects {
        endpoints: vec![EndpointStatus {
            number: bound.number,
            endpoint: Some(bound.endpoint.clone()),
            name: ax25("KZ2X-7").name,
            backlog: 3,
            answer_time: Duration::from_secs(90),
            ringing: 1,
        }],
        dialed: vec![DialedStatus {
            number,
            dialed: None,
            source: id("N7LEM-2"),
            dial: to_w1aw(),
            since: placed,
        }],
        ringing: vec![RingingStatus {
            number: ring.number,
            ringing: Some(ring.ringing.clone()),
            caller: ring.caller,
            since: rang,
        }],
        circuits: vec![],
    };
    assert_eq!(seen, expected);

    let seen = station.objects(&two).await.ax25;
    assert_eq!(
        numbered(&seen),
        [
            vec![(bound.number, false), (source.number, true)],
            vec![(number, true)],
            vec![(ring.number, false)],
            vec![]
        ]
    );
    assert_eq!(seen.dialed[0].dialed, Some(dialed));
}

#[tokio::test]
async fn a_call_that_is_over_is_not_an_object_and_the_circuit_it_became_is() {
    let station = station();
    let (caller, called) = (station.registered().await, station.registered().await);
    let (calling, _answered) = station.circuit_here(&caller, &called).await;
    let seen = station.objects(&caller).await.ax25;
    assert!(seen.dialed.is_empty() && seen.ringing.is_empty());
    let near = station.status(&caller, &calling).await.unwrap().number;
    assert_eq!(seen.circuits.len(), 2);
    for circuit in &seen.circuits {
        let ours = circuit.number == near;
        assert_eq!((circuit.circuit.is_some(), circuit.inbound), (ours, !ours));
    }
    assert!(seen.circuits.is_sorted_by_key(|of| of.number));

    let bound = station.bind_ax25(&called, ax25("KZ2X-7")).await.unwrap();
    let _listening = station.listen(&called, &bound.endpoint).await.unwrap();
    station.bind_ax25(&called, ax25("KZ2X-8")).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let rings = station
        .until("the call rings", async || {
            let seen = station.objects(&called).await.ax25;
            let rings = seen.endpoints.iter().map(|of| of.ringing).collect::<Vec<_>>();
            (seen.ringing.len() == 1).then_some(rings)
        })
        .await;
    assert_eq!(rings, [0, 1, 0]);
    station.hears(&disc("N7LEM", "KZ2X-7"));
    station
        .until("the call is over", async || {
            station.objects(&called).await.ax25.ringing.is_empty().then_some(())
        })
        .await;
}

#[tokio::test]
async fn objects_covers_each_protocol_and_the_text_nobody_took() {
    let station = station_with(true, true);
    let client = station.registered().await;
    station.configure(&client, further(&["KZ2X-7"]), None).await.unwrap();
    let netrom = station.bind_netrom(&client, "KZ2X-7", &[]).await.unwrap();
    let at =
        rose::wire::Station { address: X121::parse_str("2043651002").unwrap(), ax25: id("KZ2X") };
    let asked = Bind::<Rose> { name: rose::wire::Name::new(at), backlog: None, answer_time: None };
    let asked = v1::bind_request::Protocol::Rose(asked.into());
    let v1::bound::Protocol::Rose(rose) = station.bind(&client, asked).await.unwrap() else {
        panic!("a ROSE endpoint");
    };
    let name = arngll::wire::Name {
        address: urf::arngll::Address::parse("KZ2X").unwrap(),
        port: port::Name::parse("vhf").unwrap(),
        groups: vec![urf::arngll::Group::Ipv4([0, 0, 251])],
        protocols: None,
    };
    let asked =
        v1::bind_request::Protocol::Arngll(arngll::wire::Bind { name: name.clone() }.into());
    let v1::bound::Protocol::Arngll(bound) = station.bind(&client, asked).await.unwrap() else {
        panic!("an ARNGLL endpoint");
    };
    let bound = arngll::wire::Bound::try_from(bound).unwrap();
    station.switch.discarded().text(&Bytes::from_static(b"hello"));

    let seen = station.objects(&client).await;
    let [endpoints, ..] = numbered(&seen.netrom);
    assert_eq!(endpoints, [(netrom.number, true)]);
    assert_eq!(numbered(&seen.rose)[0], [(rose.number, true)]);
    let endpoint = Some(bound.endpoint);
    assert_eq!(seen.arngll, [ArngllEndpoint { number: bound.number, endpoint, name }]);
    assert_eq!(seen.text_on_layer3_links, ax25::wire::Discarded { count: 1, bytes: 5 });
    assert_eq!(seen.switched, []);
    assert_eq!(seen.neighbor_links, []);

    let other = station.registered().await;
    let seen = station.objects(&other).await;
    assert_eq!(seen.arngll[0].endpoint, None);
    let unnamed = station.service.objects(Request::new(v1::ObjectsRequest {})).await.unwrap();
    assert_eq!(Objects::try_from(unnamed.into_inner()).unwrap(), seen);
}

#[tokio::test]
async fn objects_lists_a_link_to_a_netrom_neighbor() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.runs_a_node_that_knows(&client, "KZ2X-7").await;
    let _calling = station
        .dial_netrom(&client, to_node(netrom::wire::Called::Node(id("KZ2X-7"))))
        .await
        .unwrap();
    let links = station
        .until("the request goes down the link", async || {
            let links = station.objects(&client).await.neighbor_links;
            links.iter().any(|link| link.sequence.send == 1).then_some(links)
        })
        .await;
    let [ax25::wire::NeighborLink { call: Some(call), .. }] = links[..] else {
        panic!("one link, with its timers: {links:?}");
    };
    assert_eq!((call.t1_left.is_some(), call.t2_left, call.tries), (true, None, 1));
    let expected = ax25::wire::NeighborLink {
        neighbor: id("W1AW"),
        port: port::Name::parse("vhf").unwrap(),
        local: id("NJ7P"),
        via: Via::DIRECT,
        effective: Some(ax25::wire::Effective {
            version: Some(ax25::wire::Version::V2_0),
            modulus: Some(Modulus::Mod8),
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xCF,
            compression: false,
        }),
        round_trip: None,
        sequence: SequenceNumbers { send: 1, receive: 0, acknowledged: 0 },
        call: Some(call),
    };
    assert_eq!(links, [expected]);
}
