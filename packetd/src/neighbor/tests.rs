// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;
use crate::session::{Loss, Request, Reset};
use protocol::paclen::Tally;
use urf::station;
use urf::station::testing::id;

fn via() -> Via<port::Num> {
    Via { id: id("N7LEM"), port: port::num(1) }
}

fn us() -> station::Id {
    id("NJ7P")
}

fn switch_with_room_for(
    max_links: usize,
) -> (switch::Handle, crossbeam_channel::Receiver<switch::Command>) {
    switch_over(|mac| mac, max_links)
}

fn switch_over(
    set: impl FnOnce(port::Mac) -> port::Mac,
    max_links: usize,
) -> (switch::Handle, crossbeam_channel::Receiver<switch::Command>) {
    let (port_tx, _) = crossbeam_channel::unbounded();
    let mac = Arc::new(set(port::Mac::for_tests("vhf", us(), port_tx)));
    let ports = BTreeMap::from([(via().port, mac)]);
    let (switch, mgmt_rx) = switch::Handle::with_max_links(Arc::new(ports), max_links);
    switch.start_ports();
    (switch, mgmt_rx)
}

fn open(links: &mut Links<u8>, via: Via<port::Num>, switch: &switch::Handle) -> bool {
    links.open(via, switch, None)
}

fn adopt(links: &mut Links<u8>, via: Via<port::Num>, session: session::Session) {
    let key = LinkKey { port: via.port, remote: via.id, local: us() };
    links.adopt(key, session);
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn logged(f: impl FnOnce()) -> String {
    logged_at(tracing::Level::INFO, f)
}

pub(crate) fn logged_at(level: tracing::Level, f: impl FnOnce()) -> String {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(move || writer.clone())
        .without_time()
        .with_target(false)
        .finish();
    tracing::subscriber::with_default(subscriber, f);
    let text = log.0.lock().unwrap().clone();
    String::from_utf8(text).unwrap()
}

#[tokio::test]
async fn what_is_queued_goes_down_the_link_once_it_is_up() {
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert_eq!(links.queued(via()), 1);
    assert!(!links.flush(via()), "the link is there");
    assert_eq!(links.queued(via()), 0, "adopted links are up already");
    assert!(matches!(
        attachment.asked(),
        Ok(Request::Data { pid: urf_protocol::ax25::Pid::NetRom, data, .. }) if &data[..] == b"one"
    ));

    // A link gone is found gone by the flush.
    assert!(links.queue(via(), Bytes::from_static(b"two")));
    drop(attachment);
    assert!(links.flush(via()), "gone");
    assert!(links.forget(via()));
    assert!(!links.forget(via()), "forgotten once");
    assert!(!links.queue(via(), Bytes::from_static(b"three")), "no link");
}

#[tokio::test]
async fn polling_hears_a_link_come_up_and_go() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert_eq!(links.own(via()), Some(&0));
    assert_eq!(links.poll(), Polled::default(), "nothing said yet");
    attachment
        .room()
        .expect("the link is there")
        .expect("room")
        .send(Received::Connected(session::Established::Loopback));
    assert_eq!(links.poll(), Polled { up: vec![via()], ..Polled::default() });
    drop(attachment);
    assert_eq!(links.poll(), Polled { lost: vec![via()], ..Polled::default() });
}

#[test]
fn a_link_is_up_once_it_says_so_and_until_it_is_forgotten() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (attachment, session) = session::attach();
    links.links.insert(via(), Link::new(us(), session, false));
    assert!(!links.is_up(via()), "placed, and not yet up");
    attachment
        .room()
        .expect("the link is there")
        .expect("room")
        .send(Received::Connected(session::Established::Loopback));
    let _ = links.poll();
    assert!(links.is_up(via()));
    links.forget(via());
    assert!(!links.is_up(via()), "no link");
}

#[test]
fn a_link_not_yet_up_is_listed_with_no_parameters_in_force() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (_attachment, session) = session::attach();
    links.links.insert(via(), Link::new(us(), session, false));
    let expected = NeighborLink {
        key: LinkKey { port: port::num(1), remote: id("N7LEM"), local: id("NJ7P") },
        pid: Pid::X25Plp,
        effective: None,
        sending: Sending::default(),
        call: None,
    };
    assert_eq!(links.listed(), [expected]);
}

#[test]
fn a_link_is_listed_with_the_timers_its_thread_reports() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    let now = Instant::now();
    let running = session::Call::Ax25(session::Ax25Call {
        t1: Some(now + Duration::from_secs(4)),
        t2: None,
        t3: Some(now + Duration::from_secs(180)),
        idle: None,
        tries: 2,
    });
    attachment
        .report_figures(session::Figures { call: Some(running), ..session::Figures::default() });
    let calls: Vec<Option<session::Call>> = links.listed().iter().map(|link| link.call).collect();
    assert_eq!(calls, [Some(running)]);
}

#[test]
fn a_link_the_switch_has_no_room_for_is_not_placed_and_the_log_says_why() {
    let (switch, _mgmt) = switch_with_room_for(0);
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let log = logged(|| assert!(!open(&mut links, via(), &switch)));
    assert_eq!(
        log,
        " WARN cannot place a link owner=\"netrom\" neighbor=N7LEM port=1 why=AtCapacity\n"
    );
    assert!(!links.queue(via(), Bytes::from_static(b"one")), "no link");
    assert!(!links.flush(via()), "no link to find gone");
}

#[test]
fn a_link_the_neighbor_places_while_ours_is_placed_is_ours_up_with_what_was_queued() {
    let (switch, _mgmt) = switch_with_room_for(1);
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    assert!(open(&mut links, via(), &switch));
    *links.own_mut(via()).unwrap() = 7;
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(!links.flush(via()), "placed, not gone");
    assert_eq!(links.queued(via()), 1, "nothing goes before the link is up");

    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert!(links.is_up(via()));
    assert_eq!(links.own(via()), Some(&7));
    assert!(!links.flush(via()));
    assert!(matches!(
        attachment.asked(),
        Ok(Request::Data { pid: urf_protocol::ax25::Pid::X25Plp, data, .. }) if &data[..] == b"one"
    ));
}

#[test]
fn polling_passes_over_data_and_losses() {
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    for received in [
        Received::Data { pid: urf_protocol::ax25::Pid::NetRom, data: Bytes::from_static(b"heard") },
        Received::Lost(Loss::Decompression),
    ] {
        attachment.room().expect("the link is there").expect("room").send(received);
    }
    assert_eq!(links.poll(), Polled::default());
    assert!(links.is_up(via()));
}

#[test]
fn a_link_that_says_twice_it_was_reset_is_reset_once_and_still_up() {
    let (mut links, attachment) = carrying();
    attachment.say(Received::Reset(Reset::FrameReject));
    attachment.say(Received::Reset(Reset::Remote));
    assert_eq!(links.poll(), Polled { reset: [via()].into(), ..Polled::default() });
    assert!(links.is_up(via()));
}

#[test]
fn a_link_that_comes_up_and_is_reset_before_it_is_polled_has_only_come_up() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (attachment, session) = session::attach();
    links.links.insert(via(), Link::new(us(), session, false));
    attachment.say(Received::Connected(session::Established::Loopback));
    attachment.say(Received::Reset(Reset::Remote));
    assert_eq!(links.poll(), Polled { up: vec![via()], ..Polled::default() });
}

#[test]
fn what_a_link_carries_is_one_frame_at_the_ports_n1_until_it_reports_and_then_what_it_reports() {
    let (switch, _mgmt_rx) = switch_with_room_for(1);
    let carried = |links: &Links<u8>| links.unit_carried(via(), &switch);
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert_eq!(carried(&links), Some(256));
    let segmenting = session::Effective {
        modulus: urf_protocol::ax25::Modulus::Mod128,
        window: 4,
        n1: 256,
        paclen: 256,
        compression: false,
        largest_packet: 32_639,
        segments: true,
    };
    let up = session::Established::Ax25(segmenting);
    attachment.room().unwrap().expect("room").send(Received::Connected(up));
    assert_eq!(links.poll().up, [via()]);
    assert_eq!(carried(&links), Some(32_639));
    let started_over = session::Effective {
        n1: 178,
        paclen: 178,
        largest_packet: 178,
        segments: false,
        ..segmenting
    };
    let figures = session::Figures { link: Some(started_over), ..session::Figures::default() };
    attachment.report_figures(figures);
    assert_eq!(carried(&links), Some(178));
    let gone = Via { port: port::num(9), ..via() };
    assert_eq!(links.unit_carried(gone, &switch), None);
}

#[test]
fn what_a_link_carries_of_our_own_is_at_the_paclen_of_its_path_until_it_reports_its_own() {
    use urf::packet::link::{Framing, Mode, Modulation};
    let (switch, _mgmt_rx) = switch_with_room_for(1);
    let carried = |links: &Links<u8>| {
        (links.unit_carried(via(), &switch), links.own_unit_carried(via(), &switch))
    };
    let fx25 = Mode { modulation: Modulation::Afsk1200, framing: Framing::Fx25 };
    let through_k1abc = port::Neighbor {
        via: ax25::wire::Path::new(vec![id("K1ABC")]).unwrap(),
        ..port::Neighbor::sent_to_in(fx25)
    };
    let k1abc = port::Neighbor::sent_to_in(fx25);
    let mac = switch.mac(via().port).unwrap();
    mac.neighbors_are(BTreeMap::from([(via().id, through_k1abc), (id("K1ABC"), k1abc)]));
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert_eq!(carried(&links), (Some(256), Some(171)));

    let reports = |segments| session::Effective {
        modulus: urf_protocol::ax25::Modulus::Mod8,
        window: 4,
        n1: 256,
        paclen: 160,
        compression: false,
        largest_packet: 256,
        segments,
    };
    for (segments, expected) in
        [(false, (Some(256), Some(160))), (true, (Some(32_639), Some(20_351)))]
    {
        let figures =
            session::Figures { link: Some(reports(segments)), ..session::Figures::default() };
        attachment.report_figures(figures);
        assert_eq!(carried(&links), expected);
    }
}

#[test]
fn what_a_link_carries_of_a_stream_is_the_size_it_has_fallen_to_or_else_what_it_carries_of_ours() {
    use urf::packet::wire::Bounded;
    let (switch, _mgmt_rx) = switch_over(|mac| mac.with_paclen_range(64, 256), 1);
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    assert_eq!(links.stream_unit_carried(via(), &switch), Some(256));
    let mac = switch.mac(via().port).unwrap();
    mac.tally(Tally { frames: 4, data: 1000, lost: 1 }, 20);
    assert_eq!(links.stream_unit_carried(via(), &switch), Some(128));

    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    for (segments, size, carried) in
        [(false, 160, 160), (true, 160, 20_351), (false, 96, 96), (true, 96, 96)]
    {
        let link = session::Effective {
            modulus: urf_protocol::ax25::Modulus::Mod8,
            window: 4,
            n1: 256,
            paclen: 160,
            compression: false,
            largest_packet: 256,
            segments,
        };
        attachment.report_figures(session::Figures {
            link: Some(link),
            effective_packet_size: Bounded::new(size),
            ..session::Figures::default()
        });
        assert_eq!(links.stream_unit_carried(via(), &switch), Some(carried), "{segments} {size}");
    }
}

#[test]
fn forgetting_a_link_logs_what_was_still_queued_for_it() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (_attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(links.queue(via(), Bytes::from_static(b"two")));
    let log = logged(|| assert!(links.forget(via())));
    assert_eq!(log, " INFO link to neighbor gone owner=\"rose\" neighbor=N7LEM port=1 queued=2\n");
}

#[test]
fn a_link_to_a_port_the_switch_does_not_have_is_not_placed_and_the_log_says_why() {
    let (switch, _mgmt) = switch_with_room_for(1);
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let elsewhere = Via { port: port::num(2), ..via() };
    let log = logged(|| assert!(!open(&mut links, elsewhere, &switch)));
    assert_eq!(log, " WARN no port to reach a neighbor on owner=\"rose\" port=2\n");
    assert_eq!(links.own(elsewhere), None);
}

#[test]
fn a_link_is_placed_from_the_address_its_owner_said() {
    let (switch, mgmt) = switch_with_room_for(2);
    let node = id("NJ7P-9");
    switch.answer_on(
        via().port,
        port::Answers {
            address: Some(us()),
            layer3: [(Owner::Rose, node)].into(),
            ..port::Answers::default()
        },
    );
    for local in [us(), node] {
        assert!(open(&mut Links::new(Owner::Rose, local), via(), &switch));
    }
    let asked: Vec<switch::Command> = mgmt.try_iter().collect();
    let placed: Vec<LinkKey> = asked
        .into_iter()
        .map(|command| match command {
            switch::Command::NewLink(born) => born.key,
            other => panic!("expected a NewLink, got {other:?}"),
        })
        .collect();
    let from = |local| LinkKey::between(via().port, "N7LEM", local);
    assert_eq!(placed, [from("NJ7P"), from("NJ7P-9")]);
}

#[test]
fn a_link_there_is_none_to_ride_is_not_placed() {
    let (switch, mgmt) = switch_with_room_for(1);
    let mut links: Links<u8> = Links::new(Owner::Flexnet, us());
    assert!(!links.ride(via(), &switch));
    assert_eq!(links.own(via()), None);
    assert!(mgmt.try_recv().is_err());
}

#[test]
fn a_link_ridden_is_up_once_it_says_so() {
    let (switch, _mgmt) = switch_with_room_for(1);
    let (entry, inbox) = switch::LinkEntry::new();
    switch.insert_link(LinkKey::between(via().port, "N7LEM", "NJ7P"), entry);
    let mut links: Links<u8> = Links::new(Owner::Flexnet, us());
    assert!(links.ride(via(), &switch));
    assert!(!links.is_up(via()));
    let Ok(switch::Served::Layer3(switch::Owner::Flexnet, link)) = inbox.attach.try_recv() else {
        panic!("FlexNet's end")
    };
    link.say(Received::Connected(session::Established::Loopback));
    assert_eq!(links.poll(), Polled { up: vec![via()], ..Polled::default() });
    assert!(links.is_up(via()));
}

#[test]
fn what_is_unsent_is_what_is_queued_here_and_what_the_link_says_it_holds() {
    let (mut links, attachment) = carrying();
    assert_eq!(links.unsent(via()), 0);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    let sending = Sending { unsent: 2, ..Sending::default() };
    attachment.report_figures(session::Figures { sending, ..session::Figures::default() });
    assert_eq!(links.unsent(via()), 3);
    links.forget(via());
    assert_eq!(links.unsent(via()), 0);
}

#[test]
fn a_link_opened_twice_is_placed_once_and_keeps_what_it_had() {
    let (switch, mgmt) = switch_with_room_for(2);
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    assert!(open(&mut links, via(), &switch));
    *links.own_mut(via()).unwrap() = 7;
    assert!(open(&mut links, via(), &switch));
    assert_eq!(links.own(via()), Some(&7));
    assert_eq!(mgmt.try_iter().collect::<Vec<_>>().len(), 1);
}

#[test]
fn a_link_with_no_room_keeps_the_rest_of_its_queue_for_the_next_flush() {
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    for n in 0..=session::DOWN_CAPACITY {
        assert!(links.queue(via(), Bytes::from(vec![n as u8])));
    }
    assert!(!links.flush(via()), "full, not gone");
    assert_eq!(links.queued(via()), 1);
    assert_eq!(attachment.all_asked().len(), session::DOWN_CAPACITY);
    assert!(!links.flush(via()));
    assert_eq!(links.queued(via()), 0);
}

#[test]
fn a_turn_comes_when_the_link_has_room_and_what_was_queued_before_it_has_gone() {
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    for n in 1..=session::DOWN_CAPACITY {
        assert!(links.queue(via(), Bytes::from(vec![n as u8])));
    }
    links.turn_in_order(via());
    links.turn_in_order(via());
    assert!(links.queue(via(), Bytes::from_static(b"after")));
    assert!(!links.flush(via()));
    assert!(links.take_turn(via()).is_none(), "no room");
    assert_eq!(links.queued(via()), 2, "one turn, and the frame after it");
    assert_eq!(attachment.all_asked().len(), session::DOWN_CAPACITY);
    assert!(!links.flush(via()));
    assert_eq!(attachment.all_asked(), [], "the turn holds back what follows it");
    links.take_turn(via()).expect("a turn").send(Bytes::from_static(b"now"));
    assert!(links.take_turn(via()).is_none());
    assert!(!links.flush(via()));
    let data =
        |data: &'static [u8]| Request::Data { pid: Pid::NetRom, data: Bytes::from_static(data) };
    assert_eq!(attachment.all_asked(), [data(b"now"), data(b"after")]);
}

#[test]
fn a_first_turn_goes_ahead_of_what_waits_and_takes_the_place_of_the_one_there() {
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    links.turn_in_order(via());
    links.turn_first(via());
    assert_eq!(links.queued(via()), 2);
    links.take_turn(via()).expect("a turn").send(Bytes::from_static(b"now"));
    assert!(!links.flush(via()));
    assert_eq!(attachment.all_asked().len(), 2);
    assert_eq!(links.queued(via()), 0);
}

#[test]
fn the_links_with_something_to_take_are_those_up_with_a_queue() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let gone = Via { id: id("W1AW"), ..via() };
    let idle = Via { id: id("K7ABC"), ..via() };
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    let (dropped, session) = session::attach();
    adopt(&mut links, gone, session);
    let (_idle, session) = session::attach();
    adopt(&mut links, idle, session);
    drop(dropped);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(links.queue(gone, Bytes::from_static(b"two")));

    assert_eq!(links.waiting(), vec![via(), gone]);
    assert!(links.flush(gone));
    assert!(!links.flush(via()));
    assert!(matches!(
        attachment.asked(),
        Ok(Request::Data { data, .. }) if &data[..] == b"one"
    ));
}

#[test]
fn forgetting_a_link_aborts_it() {
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert!(links.forget(via()));
    assert_eq!(attachment.aborts().try_recv(), Ok(None));
    assert_eq!(links.own(via()), None);
}

#[test]
fn leaving_a_link_gives_up_our_end_and_does_not_abort_it() {
    let mut links: Links<u8> = Links::new(Owner::Flexnet, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    links.leave(via());
    assert!(attachment.aborts().try_recv().is_err());
    assert!(attachment.leaving());
    assert_eq!(links.own(via()), None);
}

#[test]
fn what_the_protocol_keeps_of_each_link_is_its_own_to_read_and_change() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let other = Via { id: id("W1AW"), ..via() };
    let (_one, session) = session::attach();
    adopt(&mut links, via(), session);
    *links.own_mut(via()).unwrap() = 1;
    let (_two, session) = session::attach();
    adopt(&mut links, other, session);
    *links.own_mut(other).unwrap() = 2;

    *links.own_mut(via()).unwrap() += 10;
    assert_eq!(links.own(via()), Some(&11));
    for (_, own) in links.owns_mut() {
        *own *= 2;
    }
    let mut owns: Vec<(Via<port::Num>, u8)> = links.owns().map(|(via, own)| (via, *own)).collect();
    owns.sort_by_key(|(_, own)| *own);
    assert_eq!(owns, vec![(other, 4), (via(), 22)]);

    links.clear();
    assert_eq!(links.owns().count(), 0);
    assert_eq!(links.own_mut(via()), None);
}

fn carrying() -> (Links<u8>, session::Attachment) {
    let mut links: Links<u8> = Links::new(Owner::Netrom, us());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    (links, attachment)
}

#[test]
fn a_link_is_quiet_five_minutes_after_the_last_frame_either_way() {
    let (mut links, attachment) = carrying();
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    assert_eq!(links.quiet(at(0)), vec![]);
    assert_eq!(links.quiet(at(299)), vec![]);
    links.heard(via());
    assert_eq!(links.quiet(at(300)), vec![]);
    assert_eq!(links.quiet(at(599)), vec![]);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert_eq!(links.quiet(at(600)), vec![], "it has a frame to send");
    assert!(!links.flush(via()));
    assert_eq!(links.quiet(at(601)), vec![]);
    assert_eq!(links.quiet(at(900)), vec![]);
    assert_eq!(links.quiet(at(901)), vec![via()]);
    assert_eq!(attachment.all_asked().len(), 1);
}

#[test]
fn a_link_still_coming_up_is_not_quiet() {
    let mut links: Links<u8> = Links::new(Owner::Rose, us());
    let (switch, _commands) = switch_with_room_for(1);
    assert!(open(&mut links, via(), &switch));
    let start = Instant::now();
    assert_eq!(links.quiet(start), vec![]);
    assert_eq!(links.quiet(start + Duration::from_secs(3600)), vec![]);
}

#[test]
fn a_link_let_go_is_asked_once_to_end_and_its_end_is_no_loss() {
    let (mut links, attachment) = carrying();
    *links.own_mut(via()).unwrap() = 7;
    let start = Instant::now();
    assert_eq!(links.quiet(start), vec![]);
    links.let_go(via());
    assert_eq!(attachment.all_asked(), vec![Request::Disconnect(None)]);
    assert_eq!(links.quiet(start + Duration::from_secs(3600)), vec![], "let go already");
    assert_eq!(links.own(via()), Some(&7), "kept while the link is up");

    attachment.send_closed(session::Closed::Normal);
    assert_eq!(links.poll(), Polled { ended: vec![via()], ..Polled::default() });
}

#[test]
fn a_link_let_go_that_the_neighbor_places_or_uses_again_is_lost_when_it_goes() {
    let (mut links, _let_go) = carrying();
    *links.own_mut(via()).unwrap() = 7;
    links.let_go(via());
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session);
    assert_eq!(links.own(via()), Some(&7), "the link has been up all the while");
    attachment.send_closed(session::Closed::Normal);
    assert_eq!(links.poll(), Polled { lost: vec![via()], ..Polled::default() });
}

#[test]
fn what_goes_to_a_neighbor_whose_link_was_let_go_is_held_for_a_link_placed_anew() {
    let (switch, mgmt) = switch_with_room_for(1);
    let (mut links, first) = carrying();
    *links.own_mut(via()).unwrap() = 7;
    links.let_go(via());
    assert!(open(&mut links, via(), &switch));
    assert_eq!(links.own(via()), Some(&0), "nothing is known of the new link");
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(!links.flush(via()));
    assert_eq!(links.queued(via()), 1);
    assert_eq!(first.all_asked(), vec![Request::Disconnect(None)]);
    first.send_closed(session::Closed::Normal);
    assert_eq!(links.poll(), Polled::default(), "the end of the old link is nobody's loss");

    let Ok(switch::Command::NewLink(born)) = mgmt.try_recv() else { panic!("a link placed") };
    let switch::Served::Layer3(switch::Owner::Netrom, second) = *born.served else {
        panic!("the router's end")
    };
    let up = Received::Connected(session::Established::Loopback);
    second.room().expect("the link is there").expect("room").send(up);
    assert_eq!(links.poll(), Polled { up: vec![via()], ..Polled::default() });
    assert!(!links.flush(via()));
    assert!(matches!(
        second.asked(),
        Ok(Request::Data { data, .. }) if &data[..] == b"one"
    ));
}

#[test]
fn clearing_the_links_leaves_each_what_it_was_given_to_send() {
    let (mut links, attachment) = carrying();
    assert!(links.queue(via(), Bytes::from_static(b"clear")));
    assert!(!links.flush(via()));
    links.clear();
    assert!(attachment.aborts().try_recv().is_err());
    assert!(matches!(
        attachment.asked(),
        Ok(Request::Data { data, .. }) if &data[..] == b"clear"
    ));
}
