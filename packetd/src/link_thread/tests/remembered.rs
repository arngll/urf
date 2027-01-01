// SPDX-License-Identifier: ISC

use protocol::ax25::{Lesson, Opening};
use urf::ax25::wire;

use super::*;
use crate::config::DEFAULT_REMEMBER_LINK;
use crate::subscribers::Told;

const VHF: port::Num = port::num(1);
const HOUR: Duration = Duration::from_secs(60 * 60);

struct Station {
    switch: switch::Handle,
    commands: crossbeam_channel::Receiver<switch::Command>,
    vhf: crossbeam_channel::Receiver<port::Leaving>,
}

struct Calling<'a> {
    station: &'a Station,
    lt: LinkThread,
    _session: session::Session,
}

fn nj7p_as(configured: impl FnOnce(port::Mac) -> port::Mac) -> Station {
    nj7p_remembering_for(DEFAULT_REMEMBER_LINK, configured)
}

fn nj7p_remembering_for(
    remembered_for: Duration,
    configured: impl FnOnce(port::Mac) -> port::Mac,
) -> Station {
    let (tx, vhf) = crossbeam_channel::unbounded();
    let mac = configured(port::Mac::station_for_tests("vhf", "NJ7P", tx));
    let ports = Arc::new(BTreeMap::from([(VHF, Arc::new(mac))]));
    let (switch, commands) = switch::Handle::new(ports, id("NJ7P"));
    let switch = switch.with_switches(&BTreeMap::new(), remembered_for);
    Station { switch, commands, vhf }
}

fn nj7p() -> Station {
    nj7p_as(|mac| mac)
}

fn nj7p_that_remembers(opening: Opening) -> Station {
    let station = nj7p();
    station.remembers(opening, Instant::now());
    station
}

impl Station {
    fn remembers(&self, opening: Opening, now: Instant) {
        self.switch.remember(VHF, id("N7LEM"), Lesson::Negotiated(opening), now);
    }

    fn calls_n7lem(&self) -> Calling<'_> {
        self.calls_n7lem_with(&[])
    }

    fn calls_n7lem_with(&self, settings: &[Setting]) -> Calling<'_> {
        let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
        let route = switch::Route::through(std::vec![]);
        let session = self
            .switch
            .dial(key, route, None, settings, switch::IfLinked::Ride)
            .expect("the call is placed");
        let lt = LinkThread::build(self.next_link(), self.switch.clone(), Instant::now());
        Calling { station: self, lt, _session: session }
    }

    fn next_link(&self) -> switch::Born {
        let new_link = |command| match command {
            switch::Command::NewLink(born) => Some(born),
            _ => None,
        };
        self.commands.try_iter().find_map(new_link).expect("a new link")
    }

    fn hears_vk2dot(&self, now: Instant) {
        let beacon = Frame::ui(id("BEACON"), id("VK2DOT"), &[], Pid::NoLayer3, b"hello");
        self.switch.route_frame_at(VHF, &beacon.encode(), None, now);
    }
}

impl Calling<'_> {
    fn sends(&self) -> Vec<Frame> {
        self.station.vhf.try_iter().map(|raw| Frame::parse(&raw).unwrap()).collect()
    }

    fn asks(&self) -> Vec<UnnumberedKind> {
        self.sends().iter().map(is_kind).collect()
    }

    fn hears(&mut self, answer: Unnumbered) {
        let frame = Frame::response_u(id("NJ7P"), id("N7LEM"), answer, Final::Final);
        self.station.switch.route_frame(VHF, &frame.encode());
        assert!(self.lt.process_one());
    }

    fn hears_nothing(&mut self) {
        self.lt.handle_event(Event::T1Expired);
    }
}

fn to_n7lem(command: Unnumbered) -> Frame {
    Frame::command_u(id("N7LEM"), id("NJ7P"), command, Poll::Poll)
}

#[test]
fn a_second_link_to_a_station_that_answered_no_xid_opens_with_a_sabme_and_asks_none() {
    let station = nj7p();
    let mut first = station.calls_n7lem();
    assert_eq!(first.asks(), [UnnumberedKind::Xid]);
    first.hears(Unnumbered::Dm);
    assert_eq!(first.asks(), [UnnumberedKind::Sabme]);
    first.hears(Unnumbered::Ua);
    first.hears_nothing();
    assert_eq!(first.asks(), [UnnumberedKind::Xid; 2]);
    first.hears_nothing();
    assert!(first.sends().is_empty());
    drop(first);

    let mut second = station.calls_n7lem();
    assert_eq!(second.sends(), [to_n7lem(Unnumbered::Sabme)]);
    second.hears(Unnumbered::Ua);
    assert!(second.lt.is_up());
    assert!(second.sends().is_empty());
}

#[test]
fn a_second_link_to_a_station_that_refused_a_sabme_opens_with_a_sabm() {
    let station = nj7p();
    let mut first = station.calls_n7lem();
    first.hears(Unnumbered::Dm);
    first.hears(Unnumbered::Dm);
    first.hears_nothing();
    assert_eq!(first.asks(), [UnnumberedKind::Xid, UnnumberedKind::Sabme, UnnumberedKind::Sabm]);
    first.hears(Unnumbered::Ua);
    drop(first);

    let mut second = station.calls_n7lem();
    assert_eq!(second.sends(), [to_n7lem(Unnumbered::Sabm)]);
    second.hears(Unnumbered::Ua);
    assert!(second.lt.is_up());
    assert!(second.sends().is_empty());
}

#[test]
fn a_peers_line_comes_before_what_is_remembered() {
    for (named, opens) in [
        (Version::Auto, UnnumberedKind::Xid),
        (Version::V22, UnnumberedKind::Xid),
        (Version::V20Plus, UnnumberedKind::Sabme),
    ] {
        let peers = BTreeMap::from([(id("N7LEM"), named)]);
        let station = nj7p_as(|mac| mac.with_peer_versions(peers));
        station.remembers(Opening::V20, Instant::now());
        assert_eq!(station.calls_n7lem().asks(), [opens], "{named:?}");
    }
}

#[test]
fn the_monitor_reads_a_frame_right_behind_the_ua_by_the_modulus_the_link_was_asked_for_at() {
    use urf::monitor::wire::Frame as Seen;
    let peers = BTreeMap::from([(id("N7LEM"), Version::V20Plus)]);
    let station = nj7p_as(|mac| mac.with_peer_versions(peers));
    let calling = station.calls_n7lem();
    assert_eq!(calling.asks(), [UnnumberedKind::Sabme]);
    let mut watching = station.switch.monitor().subscribe(crate::monitor::Filter::every_frame());

    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final).encode();
    let ready = [&ua[..ua.len() - 1], &[0x01, 0x06]].concat();
    station.switch.route_frame(VHF, &ua);
    station.switch.route_frame(VHF, &ready);
    assert!(!calling.lt.is_up(), "the link has not taken the UA yet");

    let mut seen = || {
        let Some(Told::Item(crate::monitor::Event::Frame(passed))) = watching.try_recv() else {
            panic!("no frame was seen");
        };
        let Seen::Ax25(seen) = passed.observed.frame else { panic!("not AX.25") };
        (seen.frame.control, seen.modulus_known)
    };
    let final_ua =
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) };
    assert_eq!(seen(), (final_ua, false));
    let three_taken = ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: Seq::new(3, Modulus::Mod128).unwrap(),
        poll_final: PollFinal::Final(Final::NotFinal),
    };
    assert_eq!(seen(), (three_taken, true));
}

#[test]
fn a_call_after_what_is_remembered_has_run_out_opens_with_an_xid() {
    let start = Instant::now();
    let station = nj7p();
    station.remembers(Opening::V20, start);
    station.hears_vk2dot(start + HOUR - Duration::from_secs(1));
    assert_eq!(station.calls_n7lem().asks(), [UnnumberedKind::Sabm]);
    station.hears_vk2dot(start + HOUR);
    assert_eq!(station.calls_n7lem().asks(), [UnnumberedKind::Xid]);
}

#[test]
fn a_station_that_remembers_links_for_ten_minutes_opens_by_them_at_nine_and_not_at_ten() {
    let minutes = |n: u64| Duration::from_secs(n * 60);
    let start = Instant::now();
    let station = nj7p_remembering_for(minutes(10), |mac| mac);
    station.remembers(Opening::V20, start);
    station.hears_vk2dot(start + minutes(9));
    assert_eq!(station.calls_n7lem().asks(), [UnnumberedKind::Sabm]);
    station.hears_vk2dot(start + minutes(10));
    assert_eq!(station.calls_n7lem().asks(), [UnnumberedKind::Xid]);
}

#[test]
fn a_call_that_asks_for_a_version_opens_by_it_and_not_by_what_is_remembered() {
    let station = nj7p_that_remembers(Opening::V20);
    let v22 = [Setting::Version(wire::Version::V2_2)];
    assert_eq!(station.calls_n7lem_with(&v22).asks(), [UnnumberedKind::Xid]);

    let station = nj7p_that_remembers(Opening::V20Plus);
    assert_eq!(station.calls_n7lem_with(&v22).asks(), [UnnumberedKind::Sabme]);
    let v20 = [Setting::Version(wire::Version::V2_0)];
    assert_eq!(station.calls_n7lem_with(&v20).asks(), [UnnumberedKind::Sabm]);
}

#[test]
fn a_call_put_through_at_modulo_128_goes_as_a_sabm_to_a_station_remembered_as_v20() {
    let through = |station: &Station| {
        let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
        let route = switch::Route::through(std::vec![]);
        let _session = station.switch.dial_through(key, route, Modulus::Mod128).unwrap();
        station.next_link().link_params.version
    };
    assert_eq!(through(&nj7p()), Version::V20Plus);
    assert_eq!(through(&nj7p_that_remembers(Opening::V20)), Version::V20);
}

#[test]
fn a_call_from_a_station_that_sends_a_sabme_is_remembered_as_v22_minus() {
    let (mut lt, frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let sabme = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabme, Poll::Poll);
    deliver(&mut lt, &frame_tx, &sabme);
    assert!(lt.is_up());
    let remembered = lt.switch.remembered(VHF, id("N7LEM"), Instant::now());
    assert_eq!(remembered, Some(Opening::V22Minus));
}
