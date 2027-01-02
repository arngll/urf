// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::Instant;

use urf::packet::link::{self, Reception};

use super::*;

const IL2P: Mode = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2p };

fn il2p() -> Link {
    Link { medium: Medium::Radio(Some(IL2P)), bit_rate: 9600, ..vhf() }
}

impl Station {
    fn hears_in(&self, mode: Mode, frame: &Frame) {
        let reception = Reception {
            mode: Some(mode),
            level: 0.5,
            noise_floor: 0.1,
            snr_db: 14.0,
            corrected: None,
        };
        self.switch.route_frame_at(VHF, &frame.encode(), Some(reception), Instant::now());
    }

    async fn sends_in(&self) -> (UnnumberedKind, Option<Mode>) {
        let deadline = tokio::time::Instant::now() + SOON;
        loop {
            if let Ok(leaving) = self.vhf.try_recv() {
                let ControlField::U { kind, .. } = Frame::parse(&leaving).unwrap().control() else {
                    panic!("sent {leaving:?}");
                };
                return (kind, leaving.mode);
            }
            assert!(tokio::time::Instant::now() < deadline, "nothing was sent");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

#[tokio::test]
async fn a_call_is_answered_and_kept_in_the_mode_its_caller_used() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears_in(IL2P, &sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller, ax25::wire::Caller { link: il2p(), ..caller("N7LEM", "KZ2X-7") });
    let Outcome::Connected(connected) = station.answer_ax25(&client, &ring.ringing).await.unwrap()
    else {
        panic!("not connected");
    };
    assert_eq!(connected.established.link, il2p());
    assert_eq!(station.sends_in().await, (UnnumberedKind::Ua, Some(IL2P)));

    station.hears(&disc("N7LEM", "KZ2X-7"));
    assert_eq!(station.sends_in().await, (UnnumberedKind::Ua, Some(IL2P)));
}

#[tokio::test]
async fn a_call_is_dialed_in_the_mode_of_the_neighbor_it_goes_to_first() {
    let station = station();
    let client = station.registered().await;
    let modes = BTreeMap::from([(id("K1ABC"), port::Neighbor::sent_to_in(IL2P))]);
    station.switch.mac(VHF).unwrap().neighbors_are(modes);
    let via = Via::new(vec![id("K1ABC")]).unwrap();
    let through = ax25::wire::Dial { destination: id("N7LEM"), via, ..to_w1aw() };
    let default = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    let _direct = station.dial_ax25(&client, "KZ2X-7", to_w1aw()).await.unwrap();
    assert_eq!(station.sends_in().await, (UnnumberedKind::Sabm, Some(default)));
    let _through = station.dial_ax25(&client, "KZ2X-7", through).await.unwrap();
    assert_eq!(station.sends_in().await, (UnnumberedKind::Sabm, Some(IL2P)));
}

#[tokio::test]
async fn a_link_to_a_neighbor_is_described_in_the_mode_it_was_set_up_in() {
    let station = station();
    let key = switch::LinkKey::between(VHF, "N7LEM", "KZ2X");
    let beneath = switch::Beneath::Neighbor(key);
    assert_eq!(station.switch.link_on(beneath), vhf());
    let _session = station
        .switch
        .dial(key, switch::Route::through(vec![]), Some(IL2P), &[], IfLinked::Ride)
        .unwrap();
    assert_eq!(station.switch.link_on(beneath), il2p());
}

#[tokio::test]
async fn each_of_two_links_to_one_neighbor_is_described_in_its_own_mode() {
    let station = station();
    let default = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    let first = switch::LinkKey::between(VHF, "N7LEM", "KZ2X");
    let second = switch::LinkKey::between(VHF, "N7LEM", "KZ2X-7");
    let _first = station
        .switch
        .dial(first, switch::Route::through(vec![]), Some(default), &[], IfLinked::Ride)
        .unwrap();
    let _second = station
        .switch
        .dial(second, switch::Route::through(vec![]), Some(IL2P), &[], IfLinked::Ride)
        .unwrap();
    assert_eq!(station.switch.link_on(switch::Beneath::Neighbor(first)), vhf());
    assert_eq!(station.switch.link_on(switch::Beneath::Neighbor(second)), il2p());
}

fn offering(modes: &[Mode]) -> link::Port {
    let default = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    let modes = std::iter::once(default).chain(modes.iter().copied()).collect();
    link::Port {
        name: "vhf".parse::<port::Name>().unwrap(),
        offers: link::Offers::Radio { default: Some(default), modes },
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: std::num::NonZeroU16::new(256).unwrap(),
        paclen: std::num::NonZeroU16::new(256).unwrap(),
        arngll_protocol: urf::arngll::Protocol::new(1),
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    }
}

#[tokio::test]
async fn endpoints_on_a_port_are_told_once_when_what_it_offers_changes() {
    let station = station();
    let client = station.registered().await;
    let everywhere = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut everywhere = station.listen(&client, &everywhere.endpoint).await.unwrap();
    let on_uhf = station.bind_ax25(&client, on(&["uhf"], ax25("KZ2X-8"))).await.unwrap();
    let mut on_uhf = station.listen(&client, &on_uhf.endpoint).await.unwrap();
    let mut arngll = station.bind_arngll(&client, "KZ2X", "vhf").await.unwrap();

    station.switch.modem_lists(VHF, vec![IL2P]);
    station.switch.modem_lists(VHF, vec![IL2P]);
    station.switch.modem_lists(VHF, vec![]);
    for now in [offering(&[IL2P]), offering(&[])] {
        assert_eq!(next::<Ax25, _>(&mut everywhere).await, ListenEvent::PortChanged(now.clone()));
        let told = packets::arngll_event(&mut arngll).await;
        assert_eq!(told, urf::arngll::wire::ListenEvent::PortChanged(now));
    }
    let nothing = tokio::time::timeout(Duration::from_millis(20), on_uhf.next()).await;
    assert!(nothing.is_err(), "told of a port it is not on");
}

#[tokio::test]
async fn what_a_port_comes_to_offer_may_be_named_by_a_call_and_by_a_packet() {
    let station = station();
    let client = station.registered().await;
    let dial = || ax25::wire::Dial { mode: Some(IL2P), ..to_w1aw() };
    let refused = station.dial_ax25(&client, "KZ2X-7", dial()).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::ModeNotOffered);
    station.switch.modem_lists(VHF, vec![IL2P]);
    let _dialed = station.dial_ax25(&client, "KZ2X-7", dial()).await.unwrap();
    assert_eq!(station.sends_in().await, (UnnumberedKind::Sabm, Some(IL2P)));

    let beacon =
        ax25::wire::Send { mode: Some(IL2P), ..packets::packet("KZ2X-9", "QST", b"hello") };
    station.sends_ui(&client, beacon).await.unwrap();
    assert_eq!(station.on_the_air().await.mode, Some(IL2P));
    let frame = urf::monitor::Frame {
        src: id("KZ2X-8"),
        dst: id("W1AW"),
        via: vec![],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: urf_protocol::ax25::PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: Bytes::from_static(b"raw"),
    };
    let _bound = station.bind_ax25(&client, ax25("KZ2X-8")).await.unwrap();
    let raw = ax25::wire::SendRaw { mode: Some(IL2P), ..packets::raw(frame) };
    station.sends_raw(&client, raw).await.unwrap();
    assert_eq!(station.on_the_air().await.mode, Some(IL2P));
}

fn to_all_in(mode: Option<urf::arngll::link::Mode>) -> urf::arngll::wire::Send {
    let to_all = urf::arngll::wire::Destination::AllStations;
    urf::arngll::wire::Send { mode, ..packets::message(to_all) }
}

#[tokio::test]
async fn an_arngll_packet_goes_in_the_mode_it_names() {
    let station = station();
    let client = station.registered().await;
    let hdlc = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Hdlc };
    station.switch.modem_lists(VHF, vec![hdlc]);
    let named = urf::arngll::link::Mode {
        modulation: Modulation::G3ruh9600,
        framing: urf::arngll::link::Framing::Hdlc,
    };
    station.sends_arngll(&client, to_all_in(Some(named))).await.unwrap();
    assert_eq!(station.on_the_air().await.mode, Some(hdlc));
}

#[tokio::test]
async fn an_arngll_packet_that_names_a_mode_the_port_does_not_offer_is_refused() {
    let station = station();
    let client = station.registered().await;
    station.switch.modem_lists(VHF, vec![IL2P]);
    let named = urf::arngll::link::Mode {
        modulation: Modulation::G3ruh9600,
        framing: urf::arngll::link::Framing::Hdlc,
    };
    let refused = station.sends_arngll(&client, to_all_in(Some(named))).await.unwrap_err();
    let why = "arngll.mode: the port does not offer it";
    assert_eq!((reason(&refused), refused.message()), (ErrorReason::ModeNotOffered, why));
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn an_arngll_packet_that_names_no_mode_goes_in_the_default_modulation_and_hdlc() {
    let il2p = crate::config::Medium::Radio(IL2P);
    let station = station_over(None, false, |vhf| vhf.with_medium(il2p));
    let client = station.registered().await;
    station.switch.modem_lists(VHF, vec![IL2P]);
    station.sends_arngll(&client, to_all_in(None)).await.unwrap();
    let hdlc = Mode { framing: Framing::Hdlc, ..IL2P };
    assert_eq!(station.on_the_air().await.mode, Some(hdlc));
}

#[tokio::test]
async fn an_arngll_packet_on_an_802_15_4_port_is_held_to_the_ports_largest_arngll_packet() {
    let ieee802154 = Mode { modulation: Modulation::Oqpsk, framing: Framing::Ieee802154 };
    let medium = crate::config::Medium::Radio(ieee802154);
    let station = station_over(None, false, |vhf| vhf.with_medium(medium));
    let client = station.registered().await;
    let of = |octets: usize| urf::arngll::wire::Send {
        payload: Bytes::from(vec![0; octets]),
        ..to_all_in(None)
    };
    station.sends_arngll(&client, of(109)).await.unwrap();
    station.sends_arngll(&client, of(256)).await.unwrap();
    let refused = station.sends_arngll(&client, of(257)).await.unwrap_err();
    let why = "arngll.payload: 257 bytes is more than the 256 of a frame on vhf";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(256), why));
}

#[tokio::test]
async fn an_il2p_port_reports_and_takes_an_arngll_packet_longer_than_il2p_carries() {
    let medium = crate::config::Medium::Radio(IL2P);
    let station =
        station_over(None, false, |vhf| vhf.with_medium(medium).with_largest_arngll_packet(1280));
    let client = station.registered().await;
    let reply = station.service.ports(from(&client, v1::PortsRequest {})).await;
    let ports = urf::station::wire::ports(reply.unwrap().into_inner()).unwrap();
    let vhf = ports.iter().find(|port| port.name == "vhf").unwrap();
    assert_eq!((vhf.largest_frame, vhf.largest_arngll_packet.get()), (256, 1280));
    let of = |octets: usize| urf::arngll::wire::Send {
        payload: Bytes::from(vec![0; octets]),
        ..to_all_in(None)
    };
    station.sends_arngll(&client, of(1280)).await.unwrap();
    let refused = station.sends_arngll(&client, of(1281)).await.unwrap_err();
    let why = "arngll.payload: 1281 bytes is more than the 1280 of a frame on vhf";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(1280), why));
}

#[tokio::test]
async fn a_packet_longer_than_the_framing_of_its_mode_carries_is_refused() {
    let station = station();
    let client = station.registered().await;
    let ieee802154 = Mode { modulation: Modulation::Oqpsk, framing: Framing::Ieee802154 };
    station.switch.modem_lists(VHF, vec![ieee802154]);
    let _bound = station.bind_ax25(&client, ax25("KZ2X-9")).await.unwrap();
    let of = |octets: usize, mode| ax25::wire::Send {
        info: Bytes::from(vec![0; octets]),
        mode,
        ..packets::packet("KZ2X-9", "QST", b"")
    };
    let refused = station.sends_ui(&client, of(109, Some(ieee802154))).await.unwrap_err();
    let why = "ax25.info: 109 bytes is more than the 108 of a frame on vhf";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(108), why));
    station.sends_ui(&client, of(108, Some(ieee802154))).await.unwrap();
    station.sends_ui(&client, of(256, None)).await.unwrap();
}

#[tokio::test]
async fn a_beacon_announcing_a_smaller_mtu_is_told_of_and_bounds_what_is_sent() {
    use protocol::arngll::beacon::{Beacon, Param, PhyMtu};
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let mtu = PhyMtu::new(200).unwrap();
    let says = Beacon { protocol: 1, params: vec![Param::PhyMtu(mtu)], nonce: None };
    let to_all = urf::arngll::HamAddr::BROADCAST;
    let from = urf::arngll::testing::ham("N7LEM");
    let beacon = protocol::arngll::FrameInfo::data(to_all, from, None)
        .as_type(protocol::arngll::FrameType::Beacon)
        .to_vec(&says.encode());
    station.switch.route_frame(VHF, &beacon);
    let paclen = std::num::NonZeroU16::new(172).unwrap();
    let smaller =
        link::Port { largest_frame: 172, largest_arngll_packet: paclen, paclen, ..offering(&[]) };
    assert_eq!(next::<Ax25, _>(&mut events).await, ListenEvent::PortChanged(smaller));
    let long = ax25::wire::Send {
        info: Bytes::from(vec![0; 173]),
        ..packets::packet("KZ2X-9", "QST", b"")
    };
    let refused = station.sends_ui(&client, long).await.unwrap_err();
    let why = "ax25.info: 173 bytes is more than the 172 of a frame on vhf";
    assert_eq!(too_long(&refused), (ErrorReason::TooLong, Some(172), why));
}
