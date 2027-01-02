// SPDX-License-Identifier: ISC

use std::time::Instant;

use protocol::arngll::{Direction, FrameInfo, FrameType, relay};
use urf::arngll;
use urf::arngll::testing::ham;
use urf::arngll::{Address, Group, Protocol};
use urf::monitor::Hop;
use urf::packet::link::Reception;
use urf_protocol::ax25::{PollFinal, Seq, SupervisoryKind};

use super::*;
use crate::busy::Report;

type Sent = v1::send_pkt_reply::Protocol;

fn vhf_port() -> port::Name {
    "vhf".parse().unwrap()
}

pub(super) fn packet(from: &str, to: &str, info: &'static [u8]) -> ax25::wire::Send {
    ax25::wire::Send {
        port: vhf_port(),
        source: id(from),
        destination: id(to),
        via: Via::DIRECT,
        pid: ax25::wire::ClientPid::TEXT,
        info: Bytes::from_static(info),
        mode: None,
    }
}

pub(super) fn raw(frame: urf::monitor::Frame) -> ax25::wire::SendRaw {
    ax25::wire::SendRaw { port: vhf_port(), frame, mode: None }
}

fn to_station(call: &str) -> arngll::wire::Destination {
    arngll::wire::Destination::Station(Address::parse(call).unwrap())
}

pub(super) fn reception() -> Reception {
    Reception {
        mode: Some(Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p }),
        level: 0.25,
        noise_floor: 0.125,
        snr_db: 6.0,
        corrected: Some(2),
    }
}

pub(super) fn message(to: arngll::wire::Destination) -> arngll::wire::Send {
    arngll::wire::Send {
        port: vhf_port(),
        source: Address::parse("KZ2X").unwrap(),
        destination: to,
        relay: None,
        acknowledge: None,
        payload: Bytes::from_static(b"hello"),
        mode: None,
        protocol: None,
    }
}

impl Station {
    async fn sends_pkt(
        &self,
        client: &Client,
        packet: v1::send_pkt_request::Packet,
    ) -> Result<Sent, Status> {
        let request = from(client, v1::SendPktRequest { packet: Some(packet) });
        Ok(self.service.send_pkt(request).await?.into_inner().protocol.unwrap())
    }

    pub(super) async fn sends_ui(
        &self,
        client: &Client,
        packet: ax25::wire::Send,
    ) -> Result<Sent, Status> {
        self.sends_pkt(client, v1::send_pkt_request::Packet::Ax25(packet.into())).await
    }

    pub(super) async fn sends_raw(
        &self,
        client: &Client,
        frame: ax25::wire::SendRaw,
    ) -> Result<Sent, Status> {
        self.sends_pkt(client, v1::send_pkt_request::Packet::Ax25Raw(frame.into())).await
    }

    pub(super) async fn sends_arngll(
        &self,
        client: &Client,
        packet: arngll::wire::Send,
    ) -> Result<Sent, Status> {
        self.sends_pkt(client, v1::send_pkt_request::Packet::Arngll(packet.into())).await
    }

    pub(super) fn gives_the_modem(&self, leaving: &port::Leaving) {
        let vhf = self.switch.mac(VHF).unwrap();
        self.switch.transmitted((VHF, vhf), leaving);
    }

    pub(super) async fn on_the_air(&self) -> port::Leaving {
        let deadline = tokio::time::Instant::now() + SOON;
        loop {
            if let Ok(bytes) = self.vhf.try_recv() {
                return bytes;
            }
            assert!(tokio::time::Instant::now() < deadline, "nothing was sent");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    pub(super) async fn bind_arngll(
        &self,
        client: &Client,
        call: &str,
        port: &str,
    ) -> Result<Events<v1::arngll::ListenEvent>, Status> {
        self.bind_arngll_in(client, call, port, &[]).await
    }

    async fn bind_arngll_in(
        &self,
        client: &Client,
        call: &str,
        port: &str,
        groups: &[Group],
    ) -> Result<Events<v1::arngll::ListenEvent>, Status> {
        self.bind_arngll_listing(client, (call, port), groups, &[]).await
    }

    pub(super) async fn bind_arngll_listing(
        &self,
        client: &Client,
        (call, port): (&str, &str),
        groups: &[Group],
        protocols: &[u32],
    ) -> Result<Events<v1::arngll::ListenEvent>, Status> {
        let port = port.parse::<port::Name>().unwrap();
        let groups = groups.to_vec();
        let protocols =
            arngll::wire::Protocols::new(protocols.iter().map(|&n| Protocol::new(n).unwrap()));
        let name =
            arngll::wire::Name { address: Address::parse(call).unwrap(), port, groups, protocols };
        let asked = v1::bind_request::Protocol::Arngll(arngll::wire::Bind { name }.into());
        let v1::bound::Protocol::Arngll(bound) = self.bind(client, asked).await? else {
            panic!("not an ARNGLL endpoint");
        };
        let request = from(client, v1::arngll::ListenRequest { endpoint: bound.endpoint });
        let listening = v1::arngll::arngll_server::Arngll::listen(&self.service, request);
        Ok(listening.await?.into_inner())
    }
}

pub(super) async fn arngll_event(
    events: &mut Events<v1::arngll::ListenEvent>,
) -> arngll::wire::ListenEvent {
    let event = tokio::time::timeout(SOON, events.next()).await.expect("an event");
    event.expect("the stream goes on").unwrap().try_into().unwrap()
}

async fn heard_by(events: &mut Events<v1::ax25::ListenEvent>) -> ax25::wire::Received {
    match next::<Ax25, _>(events).await {
        ListenEvent::Received(packet) => packet,
        other => panic!("{other:?} is not a packet"),
    }
}

#[tokio::test]
async fn a_packet_goes_out_as_one_ui_frame_on_the_port_and_path_it_names() {
    let station = station();
    let client = station.registered().await;
    let via = ax25::wire::Path::new(vec![id("K1ABC"), id("WIDE2-1")]).unwrap();
    let beacon = ax25::wire::Send { via, ..packet("N0CALL-10", "APZ001", b">on the air") };
    let sent = station.sends_ui(&client, beacon).await.unwrap();
    assert_eq!(sent, Sent::Ax25(v1::ax25::Sent {}));
    let mut expected = vec![
        0x82, 0xA0, 0xB4, 0x60, 0x60, 0x62, 0xE0, 0x9C, 0x60, 0x86, 0x82, 0x98, 0x98, 0x74, 0x96,
        0x62, 0x82, 0x84, 0x86, 0x40, 0x60, 0xAE, 0x92, 0x88, 0x8A, 0x64, 0x40, 0x63, 0x03, 0xF0,
    ];
    expected.extend_from_slice(b">on the air");
    let leaving = station.on_the_air().await;
    assert_eq!(leaving.frame, expected);
    assert!(leaving.link.is_none(), "a UI frame is no link's");
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_packet_the_station_cannot_send_is_refused_and_nothing_goes_out() {
    let station = station();
    let (client, other) = (station.registered().await, station.registered().await);
    station.bind_ax25(&other, ax25("KZ2X-7")).await.unwrap();
    let plain = || packet("KZ2X-9", "QST", b"hello");
    let on = |name: &str| ax25::wire::Send { port: name.parse::<port::Name>().unwrap(), ..plain() };
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    let long = Bytes::from(vec![0; 257]);
    for (asked, why, said) in [
        (on("hf"), ErrorReason::NoSuchPort, "ax25.port: there is no port hf"),
        (on("local"), ErrorReason::NoSuchPort, "ax25.port: there is no port local"),
        (
            ax25::wire::Send { mode: Some(il2p), ..plain() },
            ErrorReason::ModeNotOffered,
            "ax25.mode: the port does not offer it",
        ),
        (
            ax25::wire::Send { info: long, ..plain() },
            ErrorReason::TooLong,
            "ax25.info: 257 bytes is more than the 256 of a frame on vhf",
        ),
        (packet("KZ2X-7", "QST", b"hello"), ErrorReason::InUse, "another client holds that name"),
    ] {
        let refused = station.sends_ui(&client, asked).await.unwrap_err();
        assert_eq!((reason(&refused), refused.message()), (why, said));
    }
    assert!(station.vhf.is_empty());
    let full = ax25::wire::Send { info: Bytes::from(vec![0; 256]), ..plain() };
    let afsk = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    station.sends_ui(&client, ax25::wire::Send { mode: Some(afsk), ..full }).await.unwrap();
    assert_eq!(station.on_the_air().await.len(), 16 + 256);
    station.sends_ui(&other, packet("KZ2X-7", "QST", b"hello")).await.unwrap();
}

#[tokio::test]
async fn a_raw_frame_goes_out_as_given_from_an_endpoint_that_is_its_source_or_repeated_it() {
    let station = station();
    let (client, other) = (station.registered().await, station.registered().await);
    station.bind_ax25(&client, on(&["vhf"], ax25("KZ2X-7"))).await.unwrap();
    station.bind_ax25(&other, ax25("K1ABC")).await.unwrap();
    let frame = |from: &str, hops: &[(&str, bool)]| urf::monitor::Frame {
        src: id(from),
        dst: id("W1AW"),
        via: hops.iter().map(|&(hop, repeated)| Hop { id: id(hop), repeated }).collect(),
        control: ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(100, Modulus::Mod128).unwrap(),
            poll_final: PollFinal::Final(Final::Final),
        },
        pid: None,
        info: Bytes::from_static(b"odd"),
    };
    for not_ours in [
        frame("N7LEM", &[]),
        frame("N7LEM", &[("KZ2X-7", false)]),
        frame("KZ2X-8", &[("K1ABC", true)]),
    ] {
        let refused = station.sends_raw(&client, raw(not_ours)).await.unwrap_err();
        assert_eq!(reason(&refused), ErrorReason::SourceNotBound);
    }
    let uhf = ax25::wire::SendRaw {
        port: "uhf".parse::<port::Name>().unwrap(),
        ..raw(frame("KZ2X-7", &[]))
    };
    let refused = station.sends_raw(&client, uhf).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::SourceNotBound);
    assert!(station.vhf.is_empty());

    let direct = raw(frame("KZ2X-7", &[]));
    station.sends_raw(&client, direct).await.unwrap();
    let expected = [
        0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0x60, 0x96, 0xB4, 0x64, 0xB0, 0x40, 0x40, 0xEF, 0x01,
        0xC9, b'o', b'd', b'd',
    ];
    assert_eq!(station.on_the_air().await.frame, expected[..]);
    let repeated = raw(frame("N7LEM", &[("KZ2X-7", true), ("K1ABC", false)]));
    station.sends_raw(&client, repeated).await.unwrap();
    let repeated = Frame::parse(&station.on_the_air().await).unwrap();
    assert_eq!(*repeated.src_id(), id("N7LEM"));
    assert_eq!(repeated.digipeaters(), [id("KZ2X-7"), id("K1ABC")]);
}

#[tokio::test]
async fn a_packet_reaches_the_most_specific_endpoint_it_is_addressed_to_and_no_other() {
    let station = station();
    let (client, other) = (station.registered().await, station.registered().await);
    let open = station::Pattern { callsign: id("KZ2X").callsign(), ssid: None };
    let any = Bind { name: ax25::wire::Name::new(open, vec![]), backlog: None, answer_time: None };
    let any = station.bind_ax25(&other, any).await.unwrap();
    let mut any = station.listen(&other, &any.endpoint).await.unwrap();
    let seven = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut seven = station.listen(&client, &seven.endpoint).await.unwrap();

    let ui = |to: &str, info: &[u8]| Frame::ui(id(to), id("N7LEM"), &[], Pid::from(0xCC), info);
    let own = packet("KZ2X-7", "KZ2X-9", b"not back");
    let before = jiff::Timestamp::now();
    let raw = ui("KZ2X-7", b"for seven").encode();
    station.switch.route_frame_at(VHF, &raw, Some(reception()), Instant::now());
    station.hears(&ui("QST", b"for nobody"));
    let mut through = ui("KZ2X-9", b"still to be repeated");
    through.along(&[(id("K1ABC"), true), (id("W1AW"), false)]);
    station.hears(&through);
    through = ui("KZ2X-9", b"for any");
    through.along(&[(id("K1ABC"), true), (id("W1AW"), true)]);
    station.hears(&through);

    let packet = heard_by(&mut seven).await;
    assert!((before..=jiff::Timestamp::now()).contains(&packet.at));
    let expected = ax25::wire::Received {
        port: vhf_port(),
        at: packet.at,
        source: id("N7LEM"),
        destination: id("KZ2X-7"),
        via: vec![],
        pid: 0xCC,
        command: true,
        poll: false,
        info: Bytes::from_static(b"for seven"),
        reception: Some(reception()),
    };
    assert_eq!(packet, expected);
    let packet = heard_by(&mut any).await;
    assert_eq!((packet.destination, packet.info), (id("KZ2X-9"), Bytes::from_static(b"for any")));
    let hop = |call: &str| Hop { id: id(call), repeated: true };
    assert_eq!(packet.via, [hop("K1ABC"), hop("W1AW")]);

    station.sends_ui(&client, own).await.unwrap();
    station.hears(&ui("KZ2X-9", b"next"));
    assert_eq!(heard_by(&mut any).await.info, Bytes::from_static(b"next"));
}

#[tokio::test]
async fn a_packet_reaches_the_endpoint_that_lists_its_pid() {
    let station = station();
    let client = station.registered().await;
    let text = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut text = station.listen(&client, &text.endpoint).await.unwrap();
    let ip = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC, 0xCD])).await.unwrap();
    let mut ip = station.listen(&client, &ip.endpoint).await.unwrap();

    let ui = |pid: u8, info| Frame::ui(id("KZ2X-7"), id("N7LEM"), &[], Pid::from(pid), info);
    station.hears(&ui(0xCC, b"ip"));
    station.hears(&ui(0xF0, b"text"));
    let packet = heard_by(&mut ip).await;
    assert_eq!((packet.pid, packet.info), (0xCC, Bytes::from_static(b"ip")));
    let packet = heard_by(&mut text).await;
    assert_eq!((packet.pid, packet.info), (0xF0, Bytes::from_static(b"text")));
}

#[tokio::test]
async fn a_packet_under_a_listed_pid_is_sent_only_by_the_client_that_lists_it() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    station.bind_ax25(&two, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let ip = ax25::wire::Send {
        pid: ax25::wire::ClientPid::try_from(0xCC).unwrap(),
        ..packet("KZ2X-7", "QST", b"ip")
    };

    let refused = station.sends_ui(&one, ip.clone()).await.unwrap_err();
    assert_eq!(
        (reason(&refused), refused.message()),
        (ErrorReason::InUse, "another client holds that name")
    );
    station.sends_ui(&two, ip).await.unwrap();
    let refused = station.sends_ui(&two, packet("KZ2X-7", "QST", b"text")).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    station.sends_ui(&one, packet("KZ2X-7", "QST", b"text")).await.unwrap();
}

#[tokio::test]
async fn a_raw_frame_is_sent_by_the_client_whose_name_takes_its_pid() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    station.bind_ax25(&two, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let frame = |control, pid| urf::monitor::Frame {
        src: id("KZ2X-7"),
        dst: id("N7LEM"),
        via: vec![],
        control,
        pid,
        info: Bytes::from_static(b"ip"),
    };
    let ui = frame(
        ControlField::U { kind: UnnumberedKind::Ui, poll_final: PollFinal::Poll(Poll::NoPoll) },
        Some(Pid::from(0xCC)),
    );
    let rr = ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: Seq::new(0, Modulus::Mod8).unwrap(),
        poll_final: PollFinal::Final(Final::Final),
    };
    let rr = urf::monitor::Frame { info: Bytes::new(), ..frame(rr, None) };

    let refused = station.sends_raw(&one, raw(ui.clone())).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::SourceNotBound);
    station.sends_raw(&two, raw(ui)).await.unwrap();
    station.sends_raw(&one, raw(rr.clone())).await.unwrap();
    station.sends_raw(&two, raw(rr)).await.unwrap();
}

#[tokio::test]
async fn packets_are_dropped_uncounted_until_their_endpoint_is_listened_on() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let ui = |info: &[u8]| Frame::ui(id("KZ2X-7"), id("N7LEM"), &[], Pid::NoLayer3, info);
    station.hears(&ui(b"too soon"));
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears(&ui(b"heard"));
    assert_eq!(heard_by(&mut events).await.info, Bytes::from_static(b"heard"));
}

#[tokio::test]
async fn an_arngll_message_is_acknowledged_once_its_endpoint_is_listened_on() {
    let station = station();
    let client = station.registered().await;
    for call in ["KZ2X", "NJ7P"] {
        let name = arngll::wire::Name {
            address: Address::parse(call).unwrap(),
            port: vhf_port(),
            groups: vec![],
            protocols: None,
        };
        let asked = v1::bind_request::Protocol::Arngll(arngll::wire::Bind { name }.into());
        let v1::bound::Protocol::Arngll(bound) = station.bind(&client, asked).await.unwrap() else {
            panic!("not an ARNGLL endpoint");
        };
        let info = FrameInfo::data(ham(call), ham("N7LEM"), None).with_ack_requested(true);
        station.switch.route_frame(VHF, &info.to_vec(b"too soon"));
        assert!(station.vhf.is_empty(), "nothing is sent to {call}'s caller");

        let request = from(&client, v1::arngll::ListenRequest { endpoint: bound.endpoint });
        let listening = v1::arngll::arngll_server::Arngll::listen(&station.service, request);
        let mut events = listening.await.unwrap().into_inner();
        let raw = info.to_vec(b"heard");
        station.switch.route_frame(VHF, &raw);
        let (ack, _) = FrameInfo::parse(&station.on_the_air().await).unwrap();
        assert_eq!(ack.frame_type(), FrameType::Ack);
        assert_eq!(ack.ack_crc(), relay::acknowledgment(&raw));
        let arngll::wire::ListenEvent::Received(packet) = arngll_event(&mut events).await else {
            panic!("not a packet");
        };
        assert_eq!(packet.payload, Bytes::from_static(b"heard"));
    }
}

#[tokio::test]
async fn an_arngll_message_to_a_station_is_sent_until_acknowledged_or_given_up() {
    let mut station = station();
    let mut acks = std::mem::replace(&mut station.acks, mpsc::unbounded_channel().1);
    let client = station.registered().await;
    let hdlc = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Hdlc };
    station.switch.modem_lists(VHF, vec![hdlc]);
    let named = arngll::link::Mode {
        modulation: Modulation::G3ruh9600,
        framing: arngll::link::Framing::Hdlc,
    };
    let at_9600 = arngll::wire::Send { mode: Some(named), ..message(to_station("N7LEM")) };
    let asked = station.sends_arngll(&client, at_9600);
    let acknowledged = async {
        let (_, fire) = acks.recv().await.unwrap();
        fire.send(()).unwrap();
        let (waits, _fire) = acks.recv().await.unwrap();
        assert_eq!(waits, Duration::from_secs(3));
        let frames: Vec<port::Leaving> = station.vhf.try_iter().collect();
        let modes: Vec<_> = frames.iter().map(|sent| sent.mode).collect();
        assert_eq!(modes, [Some(hdlc), Some(hdlc)]);
        let (info, payload) = FrameInfo::parse(&frames[1]).unwrap();
        assert_eq!((info.src(), info.dst()), (ham("KZ2X"), ham("N7LEM")));
        assert_eq!(payload, b"hello");
        let ack = relay::Ack::to_await(&info, &frames[1]).unwrap().frame();
        station.switch.route_frame(VHF, &ack.to_vec(&[]));
    };
    let (sent, ()) = tokio::join!(asked, acknowledged);
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: true, tries: 2 }));

    let asked = station.sends_arngll(&client, message(to_station("N7LEM")));
    let silent = async {
        for _ in 0..4 {
            let (_, fire) = acks.recv().await.unwrap();
            fire.send(()).unwrap();
        }
    };
    let (sent, ()) = tokio::join!(asked, silent);
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: false, tries: 4 }));
}

#[tokio::test]
async fn two_messages_of_the_same_octets_to_a_station_need_an_ack_each() {
    let mut station = station();
    let mut acks = std::mem::replace(&mut station.acks, mpsc::unbounded_channel().1);
    let client = station.registered().await;
    let one = station.sends_arngll(&client, message(to_station("N7LEM")));
    let another = station.sends_arngll(&client, message(to_station("N7LEM")));
    let answered = async {
        let (_, first) = acks.recv().await.unwrap();
        let (_, second) = acks.recv().await.unwrap();
        let sent: Vec<port::Leaving> = station.vhf.try_iter().collect();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].to_vec(), sent[1].to_vec());

        hears_an_ack_of(&station, &sent[0]);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(first.is_closed(), "the first is acknowledged");
        assert!(!second.is_closed(), "the second still waits");
        hears_an_ack_of(&station, &sent[1]);
    };
    let (one, another, ()) = tokio::join!(one, another, answered);
    let acknowledged = Sent::Arngll(v1::arngll::Sent { acknowledged: true, tries: 1 });
    assert_eq!([one.unwrap(), another.unwrap()], [acknowledged; 2]);
}

fn relayed_by(relay: &str, direction: Direction, asks: bool) -> FrameInfo {
    let relay = Some((ham(relay), direction));
    FrameInfo::data(ham("N7LEM"), ham("KZ2X"), relay).with_ack_requested(asks)
}

#[tokio::test]
async fn a_message_through_a_relay_goes_until_its_destination_acknowledges_what_the_relay_sent() {
    let mut station = station();
    let mut acks = std::mem::replace(&mut station.acks, mpsc::unbounded_channel().1);
    let client = station.registered().await;
    let through_w1aw = arngll::wire::Send {
        relay: Some(Address::parse("W1AW").unwrap()),
        ..message(to_station("N7LEM"))
    };
    let asked = station.sends_arngll(&client, through_w1aw);
    let onward = relayed_by("W1AW", Direction::Outbound, true).to_vec(b"hello");
    let ack = |of: &[u8]| {
        let ack = relay::Ack { acs: relay::acknowledgment(of), from: ham("N7LEM") };
        station.switch.route_frame(VHF, &ack.frame().to_vec(&[]));
    };
    let answered = async {
        let (waits, fire) = acks.recv().await.unwrap();
        assert_eq!(waits, Duration::from_secs(18));
        let toward = station.vhf.try_recv().unwrap();
        assert_eq!(toward.to_vec(), relayed_by("W1AW", Direction::Inbound, true).to_vec(b"hello"));
        ack(&toward);
        fire.send(()).unwrap();

        let (_, fire) = acks.recv().await.unwrap();
        station.switch.route_frame(VHF, &onward);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!fire.is_closed(), "the frame sent on neither ends the wait nor begins it again");
        ack(&onward);
    };
    let (sent, ()) = tokio::join!(asked, answered);
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: true, tries: 2 }));
    assert!(acks.try_recv().is_err());
}

#[tokio::test]
async fn a_source_that_never_heard_its_relay_knows_the_destinations_ack() {
    let mut station = station();
    let mut acks = std::mem::replace(&mut station.acks, mpsc::unbounded_channel().1);
    let client = station.registered().await;
    let through_w1aw = arngll::wire::Send {
        relay: Some(Address::parse("W1AW").unwrap()),
        ..message(to_station("N7LEM"))
    };
    let asked = station.sends_arngll(&client, through_w1aw);
    let answered = async {
        let (_, _fire) = acks.recv().await.unwrap();
        let onward = relay::sent_on(&station.vhf.try_recv().unwrap());
        let ack = relay::Ack { acs: relay::acknowledgment(&onward), from: ham("N7LEM") };
        station.switch.route_frame(VHF, &ack.frame().to_vec(&[]));
    };
    let (sent, ()) = tokio::join!(asked, answered);
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: true, tries: 1 }));
}

#[tokio::test]
async fn a_frame_beyond_those_that_may_wait_for_an_ack_goes_once() {
    let mut station = station();
    let mut acks = relays(&mut station);
    let client = station.registered().await;
    let all: Vec<_> = std::iter::from_fn(|| station.switch.acks().hold()).collect();
    assert_eq!(all.len(), 64);

    let sent = station.sends_arngll(&client, message(to_station("N7LEM"))).await;
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: false, tries: 1 }));
    assert_eq!(station.vhf.try_iter().count(), 1);

    station.switch.route_frame(VHF, &relayed_by("NJ7P", Direction::Inbound, true).to_vec(b"hello"));
    let onward = relayed_by("NJ7P", Direction::Outbound, true).to_vec(b"hello");
    assert_eq!(station.on_the_air().await.to_vec(), onward);
    assert!(acks.try_recv().is_err());
    assert!(station.vhf.is_empty());
}

fn relays(station: &mut Station) -> Started {
    let (timer, acks) = mpsc::unbounded_channel();
    let relaying = std::mem::replace(&mut station.relaying, mpsc::channel(1).1);
    let relay = crate::arngll::relay(station.switch.clone(), Arc::new(Manual(timer)), relaying);
    tokio::spawn(relay);
    acks
}

async fn no_sender_waits(station: &Station) {
    let emptied = async {
        while !station.switch.acks().is_empty() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(SOON, emptied).await.expect("nobody waits for an ack");
}

#[tokio::test]
async fn a_relay_sends_a_frame_again_until_its_destination_acknowledges_it_and_repeats_the_ack() {
    let mut station = station();
    let mut acks = relays(&mut station);
    let inbound = relayed_by("NJ7P", Direction::Inbound, true).to_vec(b"hello");
    let onward = relayed_by("NJ7P", Direction::Outbound, true).to_vec(b"hello");
    station.switch.route_frame(VHF, &inbound);

    let (waits, fire) = acks.recv().await.unwrap();
    assert_eq!(waits, Duration::from_secs(3));
    assert_eq!(station.vhf.try_recv().unwrap().to_vec(), onward);
    assert!(station.vhf.is_empty(), "the relay sends no ack of its own");
    fire.send(()).unwrap();
    let (_, _fire) = acks.recv().await.unwrap();
    assert_eq!(station.vhf.try_recv().unwrap().to_vec(), onward);

    station.switch.route_frame(VHF, &inbound);
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(station.vhf.is_empty(), "the tries under way serve the same octets heard again");

    let ack = relay::Ack { acs: relay::acknowledgment(&onward), from: ham("N7LEM") };
    let ack = ack.frame().to_vec(&[]);
    station.switch.route_frame(VHF, &ack);
    assert_eq!(station.on_the_air().await.to_vec(), ack);
    no_sender_waits(&station).await;
    station.switch.route_frame(VHF, &ack);
    assert!(station.vhf.is_empty(), "an ack is repeated once");
}

#[tokio::test]
async fn on_an_fx25_port_a_relay_sends_a_frame_on_and_passes_its_ack_back_in_hdlc() {
    let fx25 = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Fx25 };
    let hdlc = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Hdlc };
    let medium = crate::config::Medium::Radio(fx25);
    let mut station = station_over(None, false, |vhf| vhf.with_medium(medium));
    let mut acks = relays(&mut station);
    station.switch.route_frame(VHF, &relayed_by("NJ7P", Direction::Inbound, true).to_vec(b"hello"));
    let (_, _fire) = acks.recv().await.unwrap();
    let onward = station.on_the_air().await;
    hears_an_ack_of(&station, &onward);
    let ack = station.on_the_air().await;
    let (info, _) = FrameInfo::parse(&ack).unwrap();
    assert_eq!(info.frame_type(), FrameType::Ack);
    assert_eq!([onward.mode, ack.mode], [Some(hdlc), Some(hdlc)]);
}

#[tokio::test]
async fn a_relay_drops_a_frame_its_destination_never_acknowledges() {
    let mut station = station();
    let mut acks = relays(&mut station);
    station.switch.route_frame(VHF, &relayed_by("NJ7P", Direction::Inbound, true).to_vec(b"hello"));
    for _ in 0..4 {
        let (_, fire) = acks.recv().await.unwrap();
        fire.send(()).unwrap();
    }
    no_sender_waits(&station).await;
    let onward = relayed_by("NJ7P", Direction::Outbound, true).to_vec(b"hello");
    let sent: Vec<_> = station.vhf.try_iter().map(|sent| sent.to_vec()).collect();
    assert_eq!(sent, vec![onward; 4]);
}

fn hears_an_ack_of(station: &Station, sent: &port::Leaving) {
    let (info, _) = FrameInfo::parse(sent).unwrap();
    let ack = relay::Ack::to_await(&info, sent).unwrap().frame();
    station.switch.route_frame(VHF, &ack.to_vec(&[]));
}

#[tokio::test]
async fn an_acknowledgment_is_waited_for_as_much_longer_as_the_channel_was_busy_meanwhile() {
    let mut station = station();
    let mut acks = std::mem::replace(&mut station.acks, mpsc::unbounded_channel().1);
    let client = station.registered().await;
    let mac = station.switch.mac(VHF).unwrap();
    let asked = station.sends_arngll(&client, message(to_station("N7LEM")));
    let answered = async {
        let (waits, fire) = acks.recv().await.unwrap();
        assert_eq!(waits, Duration::from_secs(3));
        let sent_at = Instant::now();
        for (report, after) in [
            (Report::Sending(true), 0),
            (Report::Carrier(true), 1),
            (Report::Sending(false), 2),
            (Report::Carrier(false), 5),
        ] {
            mac.hears_of_channel(report, sent_at + Duration::from_secs(after));
        }
        fire.send(()).unwrap();

        let (waits, fire) = acks.recv().await.unwrap();
        assert_eq!(waits, Duration::from_secs(5));
        assert_eq!(station.vhf.try_iter().count(), 1);
        fire.send(()).unwrap();

        let (waits, _fire) = acks.recv().await.unwrap();
        assert_eq!(waits, Duration::from_secs(3));
        hears_an_ack_of(&station, &station.vhf.try_recv().unwrap());
    };
    let (sent, ()) = tokio::join!(asked, answered);
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: true, tries: 2 }));
}

#[tokio::test]
async fn an_arngll_message_is_not_sent_again_while_the_channel_is_busy() {
    let mut station = station();
    let mut acks = std::mem::replace(&mut station.acks, mpsc::unbounded_channel().1);
    let client = station.registered().await;
    let mac = station.switch.mac(VHF).unwrap();
    let asked = station.sends_arngll(&client, message(to_station("N7LEM")));
    let answered = async {
        let (_, fire) = acks.recv().await.unwrap();
        let second = Duration::from_secs(1);
        let busy_since = Instant::now();
        mac.hears_of_channel(Report::Sending(true), busy_since.checked_sub(second).unwrap());
        fire.send(()).unwrap();
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(acks.try_recv().is_err());
        let sent = station.vhf.try_recv().unwrap();
        assert_eq!(station.vhf.try_iter().count(), 0);

        mac.hears_of_channel(Report::Sending(false), Instant::now());
        let (waits, _fire) = acks.recv().await.unwrap();
        assert!(waits >= second, "{waits:?}");
        assert_eq!(station.vhf.try_iter().count(), 0);
        hears_an_ack_of(&station, &sent);
    };
    let (sent, ()) = tokio::join!(asked, answered);
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: true, tries: 1 }));
}

fn under(protocol: u32, payload: &'static [u8]) -> arngll::wire::Send {
    arngll::wire::Send {
        payload: Bytes::from_static(payload),
        protocol: Protocol::new(protocol),
        ..message(arngll::wire::Destination::AllStations)
    }
}

async fn payload_on_the_air(station: &Station) -> Vec<u8> {
    let on_the_air = station.on_the_air().await;
    let (_, payload) = FrameInfo::parse(&on_the_air).unwrap();
    payload.to_vec()
}

#[tokio::test]
async fn a_packet_on_a_multi_protocol_network_begins_with_its_protocol_number() {
    let station = station();
    let client = station.registered().await;
    let _ip = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    station.sends_arngll(&client, under(4, b"ip")).await.unwrap();
    assert_eq!(payload_on_the_air(&station).await, [0x04, b'i', b'p']);
}

#[tokio::test]
async fn a_packet_on_a_network_of_one_protocol_is_sent_as_it_is() {
    let station = super::station_over(None, false, |vhf| vhf.carrying(4));
    let client = station.registered().await;
    let _ip = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    station.sends_arngll(&client, under(4, b"ip")).await.unwrap();
    assert_eq!(payload_on_the_air(&station).await, b"ip");
}

#[tokio::test]
async fn a_send_under_a_protocol_the_network_does_not_carry_is_refused() {
    let station = super::station_over(None, false, |vhf| vhf.carrying(4));
    let client = station.registered().await;
    let refused = station.sends_arngll(&client, under(5, b"v6")).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
}

#[tokio::test]
async fn a_packet_from_an_endpoint_that_lists_no_protocol_is_sent_untouched() {
    let station = station();
    let client = station.registered().await;
    let _all = station.bind_arngll(&client, "KZ2X", "vhf").await.unwrap();
    station.sends_arngll(&client, message(arngll::wire::Destination::AllStations)).await.unwrap();
    assert_eq!(payload_on_the_air(&station).await, b"hello");
}

#[tokio::test]
async fn an_arngll_message_to_all_stations_is_sent_once_and_asks_nothing() {
    let station = station();
    let (client, other) = (station.registered().await, station.registered().await);
    let sent = station.sends_arngll(&client, message(arngll::wire::Destination::AllStations)).await;
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: false, tries: 1 }));
    let on_the_air = station.on_the_air().await;
    let (info, _) = FrameInfo::parse(&on_the_air).unwrap();
    assert_eq!(info.dst(), urf::arngll::HamAddr::BROADCAST);
    assert_eq!(relay::Ack::to_await(&info, &on_the_air), None);
    let _held = station.bind_arngll(&other, "KZ2X", "vhf").await.unwrap();
    let refused = station.sends_arngll(&client, message(to_station("N7LEM"))).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    let long =
        arngll::wire::Send { payload: Bytes::from(vec![0; 257]), ..message(to_station("N7LEM")) };
    let refused = station.sends_arngll(&other, long).await.unwrap_err();
    let why = "arngll.payload: 257 bytes is more than the 256 of a frame on vhf";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(256), why));
}

async fn refused_in(framing: Framing) -> String {
    let station = station();
    let client = station.registered().await;
    let mode = Mode { modulation: Modulation::Afsk1200, framing };
    station.switch.modem_lists(VHF, vec![mode]);
    let to_all = message(arngll::wire::Destination::AllStations);
    let named = v1::arngll::Send { mode: Some(mode.into()), ..to_all.into() };
    let packet = v1::send_pkt_request::Packet::Arngll(named);
    let refused = station.sends_pkt(&client, packet).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    assert!(station.vhf.is_empty());
    refused.message().to_owned()
}

#[tokio::test]
async fn an_arngll_packet_that_names_fx25_is_refused_and_nothing_goes_out() {
    let why = "arngll.mode.framing: an ARNGLL frame cannot be sent in FX25";
    assert_eq!(refused_in(Framing::Fx25).await, why);
}

#[tokio::test]
async fn an_arngll_packet_that_names_il2p_is_refused_and_nothing_goes_out() {
    let why = "arngll.mode.framing: an ARNGLL frame cannot be sent in IL2P";
    assert_eq!(refused_in(Framing::Il2p).await, why);
}

#[tokio::test]
async fn a_packet_that_does_not_fit_after_its_protocol_number_is_refused_with_what_does() {
    let station = station();
    let client = station.registered().await;
    let _ip = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    let of = |octets: usize| arngll::wire::Send {
        payload: Bytes::from(vec![0x45; octets]),
        ..under(4, b"")
    };
    let refused = station.sends_arngll(&client, of(256)).await.unwrap_err();
    let why = "arngll.payload: 256 bytes is more than the 255 of a frame on vhf";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(255), why));
    station.sends_arngll(&client, of(255)).await.unwrap();
}

#[tokio::test]
async fn a_raw_frame_with_more_than_a_frame_carries_is_refused_with_the_most_that_goes() {
    let station = station();
    let client = station.registered().await;
    station.bind_ax25(&client, on(&["vhf"], ax25("KZ2X-7"))).await.unwrap();
    let of = |octets: usize| {
        raw(urf::monitor::Frame {
            src: id("KZ2X-7"),
            dst: id("W1AW"),
            via: Vec::new(),
            control: ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(0, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::Final),
            },
            pid: None,
            info: Bytes::from(vec![0; octets]),
        })
    };
    let refused = station.sends_raw(&client, of(257)).await.unwrap_err();
    let why = "ax25_raw.frame.info: 257 bytes is more than the 256 of a frame on vhf";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(256), why));
    station.sends_raw(&client, of(256)).await.unwrap();
}

#[tokio::test]
async fn an_arngll_endpoint_hears_what_is_for_it_and_for_all_and_the_station_acknowledges_its_own()
{
    let station = station();
    let (client, other) = (station.registered().await, station.registered().await);
    let mut kz2x = station.bind_arngll(&client, "KZ2X", "vhf").await.unwrap();
    let mut nj7p = station.bind_arngll(&other, "NJ7P", "vhf").await.unwrap();
    let mut uhf = station.bind_arngll(&client, "KZ2X", "uhf").await.unwrap();
    let hears = |to, relay, payload: &[u8]| {
        let info = FrameInfo::data(to, ham("N7LEM"), relay);
        let raw = info.with_ack_requested(to.is_unicast()).to_vec(payload);
        station.switch.route_frame_at(VHF, &raw, Some(reception()), Instant::now());
        raw
    };
    let relay = (ham("W1AW"), Direction::Outbound);
    let raw = hears(ham("KZ2X"), Some(relay), b"for one");
    let sent = station.on_the_air().await;
    let hdlc = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    assert_eq!(sent.mode, Some(hdlc));
    let (ack, _) = FrameInfo::parse(&sent).unwrap();
    assert_eq!(ack.frame_type(), FrameType::Ack);
    assert_eq!(ack.ack_crc(), relay::acknowledgment(&raw));
    hears(ham("KZ2X-9"), None, b"for nobody");
    hears(urf::arngll::HamAddr::BROADCAST, None, b"for all");
    assert!(station.vhf.is_empty(), "neither is acknowledged");

    let arngll::wire::ListenEvent::Received(packet) = arngll_event(&mut kz2x).await else {
        panic!("not a packet");
    };
    let expected = arngll::wire::Received {
        port: vhf_port(),
        at: packet.at,
        source: Address::parse("N7LEM").unwrap(),
        destination: to_station("KZ2X"),
        relayed: Some(arngll::wire::Relayed {
            relay: Address::parse("W1AW").unwrap(),
            direction: Some(arngll::wire::Direction::FromRelay),
        }),
        payload: Bytes::from_static(b"for one"),
        reception: Some(reception()),
        protocol: None,
    };
    assert_eq!(packet, expected);
    for events in [&mut kz2x, &mut nj7p] {
        let arngll::wire::ListenEvent::Received(packet) = arngll_event(events).await else {
            panic!("not a packet");
        };
        assert_eq!(packet.destination, arngll::wire::Destination::AllStations);
        assert_eq!(packet.payload, Bytes::from_static(b"for all"));
    }
    let nothing = tokio::time::timeout(Duration::from_millis(20), uhf.next()).await;
    assert!(nothing.is_err(), "heard on another port");
}

#[tokio::test]
async fn a_packet_to_a_group_reaches_each_endpoint_on_its_port_that_asked_for_the_group() {
    let station = station();
    let (client, other) = (station.registered().await, station.registered().await);
    let (mdns, nodes) = (Group::Ipv4([0, 0, 251]), Group::Ipv6([0, 0, 0, 0, 0, 0, 1]));
    let mut both = station.bind_arngll_in(&client, "KZ2X", "vhf", &[mdns, nodes]).await.unwrap();
    let mut one = station.bind_arngll_in(&other, "NJ7P", "vhf", &[nodes]).await.unwrap();
    let mut none = station.bind_arngll(&other, "W1AW", "vhf").await.unwrap();
    let mut uhf = station.bind_arngll_in(&client, "KZ2X", "uhf", &[nodes]).await.unwrap();
    for (to, payload) in [(mdns, b"to mdns"), (nodes, b"to node")] {
        let raw = FrameInfo::data(to.into(), ham("N7LEM"), None).to_vec(payload);
        station.switch.route_frame_at(VHF, &raw, Some(reception()), Instant::now());
    }
    assert!(station.vhf.is_empty(), "neither is acknowledged");

    let heard = async |events: &mut Events<v1::arngll::ListenEvent>| {
        let arngll::wire::ListenEvent::Received(packet) = arngll_event(events).await else {
            panic!("not a packet");
        };
        (packet.destination, packet.payload)
    };
    let to =
        |group, payload| (arngll::wire::Destination::Group(group), Bytes::from_static(payload));
    assert_eq!(heard(&mut both).await, to(mdns, b"to mdns"));
    assert_eq!(heard(&mut both).await, to(nodes, b"to node"));
    assert_eq!(heard(&mut one).await, to(nodes, b"to node"));
    for events in [&mut both, &mut one, &mut none, &mut uhf] {
        let nothing = tokio::time::timeout(Duration::from_millis(20), events.next()).await;
        assert!(nothing.is_err(), "it asked for no other group, and not on that port");
    }
}

#[tokio::test]
async fn a_packet_is_sent_to_a_group_once_and_asks_nothing() {
    let station = station();
    let client = station.registered().await;
    let group = Group::Ipv4([0, 0, 251]);
    let sent =
        station.sends_arngll(&client, message(arngll::wire::Destination::Group(group))).await;
    assert_eq!(sent.unwrap(), Sent::Arngll(v1::arngll::Sent { acknowledged: false, tries: 1 }));
    let on_the_air = station.on_the_air().await;
    let (info, payload) = FrameInfo::parse(&on_the_air).unwrap();
    assert_eq!((info.dst().to_string(), payload), ("FBFB".to_owned(), &b"hello"[..]));
    assert_eq!(relay::Ack::to_await(&info, &on_the_air), None);
}

#[tokio::test]
async fn a_client_that_gives_up_on_an_acknowledgment_stops_the_sending() {
    let mut station = station();
    let mut acks = std::mem::replace(&mut station.acks, mpsc::unbounded_channel().1);
    let client = station.registered().await;
    let asked = station.sends_arngll(&client, message(to_station("N7LEM")));
    tokio::select! {
        _ = asked => panic!("nothing acknowledged it"),
        Some((_, fire)) = acks.recv() => assert!(fire.is_closed()),
    }
    assert!(station.switch.acks().is_empty());
    assert_eq!(station.vhf.try_iter().count(), 1);
}

fn heard_on(station: &Station, to: urf::arngll::HamAddr, payload: &[u8]) {
    let info = FrameInfo::data(to, ham("N7LEM"), None);
    let raw = info.with_ack_requested(false).to_vec(payload);
    station.switch.route_frame_at(VHF, &raw, Some(reception()), Instant::now());
}

async fn received(events: &mut Events<v1::arngll::ListenEvent>) -> (Vec<u8>, Option<u32>) {
    let arngll::wire::ListenEvent::Received(packet) = arngll_event(events).await else {
        panic!("not a packet");
    };
    (packet.payload.to_vec(), packet.protocol.map(Protocol::get))
}

async fn nothing_for(events: &mut Events<v1::arngll::ListenEvent>) {
    let next = tokio::time::timeout(Duration::from_millis(50), events.next()).await;
    assert!(next.is_err(), "{next:?}");
}

#[tokio::test]
async fn a_frame_for_a_station_goes_to_the_endpoint_that_lists_its_protocol() {
    let station = station();
    let client = station.registered().await;
    let mut ip = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    let mut rest = station.bind_arngll(&client, "KZ2X", "vhf").await.unwrap();
    heard_on(&station, ham("KZ2X"), &[0x04, b'i', b'p']);
    assert_eq!(received(&mut ip).await, (b"ip".to_vec(), Some(4)));
    nothing_for(&mut rest).await;
}

#[tokio::test]
async fn a_frame_under_a_protocol_nobody_lists_goes_to_the_endpoint_that_lists_none() {
    let station = station();
    let client = station.registered().await;
    let mut ip = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    let mut rest = station.bind_arngll(&client, "KZ2X", "vhf").await.unwrap();
    heard_on(&station, ham("KZ2X"), &[0x05, b'v', b'6']);
    assert_eq!(received(&mut rest).await, (vec![0x05, b'v', b'6'], None));
    nothing_for(&mut ip).await;
}

#[tokio::test]
async fn a_frame_to_all_stations_goes_to_every_endpoint_that_lists_its_protocol_and_every_one_that_lists_none()
 {
    let station = station();
    let client = station.registered().await;
    let mut four = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    let mut five = station.bind_arngll_listing(&client, ("NJ7P", "vhf"), &[], &[5]).await.unwrap();
    let mut rest = station.bind_arngll(&client, "KZ2X", "vhf").await.unwrap();
    heard_on(&station, urf::arngll::HamAddr::BROADCAST, &[0x04, b'i', b'p']);
    assert_eq!(received(&mut four).await, (b"ip".to_vec(), Some(4)));
    assert_eq!(received(&mut rest).await, (vec![0x04, b'i', b'p'], None));
    nothing_for(&mut five).await;
}

#[tokio::test]
async fn a_frame_to_a_group_goes_to_the_endpoints_that_named_it_and_list_its_protocol() {
    let station = station();
    let client = station.registered().await;
    let group = Group::Ipv4([0, 0, 9]);
    let to = arngll::wire::Destination::Group(group).ham_addr();
    let mut named =
        station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[group], &[4]).await.unwrap();
    let mut unnamed =
        station.bind_arngll_listing(&client, ("NJ7P", "vhf"), &[], &[4]).await.unwrap();
    let mut rest = station.bind_arngll_in(&client, "KZ2X", "vhf", &[group]).await.unwrap();
    heard_on(&station, to, &[0x04, b'i', b'p']);
    assert_eq!(received(&mut named).await, (b"ip".to_vec(), Some(4)));
    assert_eq!(received(&mut rest).await, (vec![0x04, b'i', b'p'], None));
    nothing_for(&mut unnamed).await;
}

#[tokio::test]
async fn on_a_network_of_one_protocol_every_frame_is_that_protocols() {
    let station = super::station_over(None, false, |vhf| vhf.carrying(4));
    let client = station.registered().await;
    let mut ip = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    heard_on(&station, ham("KZ2X"), b"ip");
    assert_eq!(received(&mut ip).await, (b"ip".to_vec(), Some(4)));
}

#[tokio::test]
async fn a_frame_for_a_station_whose_protocol_nobody_there_takes_is_acknowledged_and_dropped() {
    let station = station();
    let client = station.registered().await;
    let mut ip = station.bind_arngll_listing(&client, ("KZ2X", "vhf"), &[], &[4]).await.unwrap();
    let info = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), None);
    let raw = info.with_ack_requested(true).to_vec(&[0x05, b'v', b'6']);
    station.switch.route_frame_at(VHF, &raw, Some(reception()), Instant::now());
    let sent = station.on_the_air().await;
    let (ack, _) = FrameInfo::parse(&sent).unwrap();
    assert_eq!(ack.frame_type(), FrameType::Ack);
    nothing_for(&mut ip).await;
}

async fn set_groups(
    station: &Station,
    client: &Client,
    endpoint: Option<v1::arngll::Endpoint>,
    groups: &[Group],
) -> Result<v1::SetGroupsReply, Status> {
    let groups = groups.iter().map(|&group| group.into()).collect();
    let request = from(client, v1::SetGroupsRequest { endpoint, groups });
    Ok(station.service.set_groups(request).await?.into_inner())
}

#[tokio::test]
async fn an_endpoints_groups_are_replaced_while_it_listens() {
    let station = station();
    let (client, other) = (station.registered().await, station.registered().await);
    let (a, b) = (Group::Ipv4([0, 0, 1]), Group::Ipv4([0, 0, 2]));
    let name = arngll::wire::Name {
        address: Address::parse("KZ2X").unwrap(),
        port: "vhf".parse::<port::Name>().unwrap(),
        groups: vec![a],
        protocols: None,
    };
    let asked = v1::bind_request::Protocol::Arngll(arngll::wire::Bind { name }.into());
    let v1::bound::Protocol::Arngll(bound) = station.bind(&client, asked).await.unwrap() else {
        panic!("not an ARNGLL endpoint");
    };
    let request = from(&client, v1::arngll::ListenRequest { endpoint: bound.endpoint.clone() });
    let listening = v1::arngll::arngll_server::Arngll::listen(&station.service, request);
    let mut events = listening.await.unwrap().into_inner();

    let refused = set_groups(&station, &other, bound.endpoint.clone(), &[b]).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::UnknownDescriptor);
    set_groups(&station, &client, bound.endpoint, &[b]).await.unwrap();
    heard_on(&station, arngll::wire::Destination::Group(a).ham_addr(), b"to a");
    heard_on(&station, arngll::wire::Destination::Group(b).ham_addr(), b"to b");
    assert_eq!(received(&mut events).await, (b"to b".to_vec(), None));
}
