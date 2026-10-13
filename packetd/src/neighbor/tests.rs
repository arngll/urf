// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex};

use super::*;
use crate::session::{Loss, Request, Reset};
use urf::types::station;

fn via() -> Via<port::Id> {
    Via {
        id: station::Id::try_from("N7LEM").unwrap(),
        port: port::Id::num(1),
    }
}

fn us() -> station::Id {
    station::Id::try_from("NJ7P").unwrap()
}

fn switch_with_room_for(
    max_links: usize,
) -> (switch::Handle, crossbeam_channel::Receiver<switch::Command>) {
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let (port_tx, _) = crossbeam_channel::unbounded();
    let mac = Arc::new(port::Mac::for_tests("vhf", us(), port_tx));
    let ports = BTreeMap::from([(via().port, mac)]);
    let switch = switch::Handle::with_max_links(Arc::new(ports), us(), mgmt_tx, max_links);
    (switch, mgmt_rx)
}

fn open(links: &mut Links<u8>, via: Via<port::Id>, switch: &switch::Handle, own: u8) -> bool {
    links.open(via, switch, move || own)
}

fn adopt(links: &mut Links<u8>, via: Via<port::Id>, session: session::Session, own: u8) {
    links.adopt(via, session, move || own);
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

fn logged(f: impl FnOnce()) -> String {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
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
    let mut links: Links<u8> = Links::new(Owner::Netrom);
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session, 0);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert_eq!(links.queued(via()), 1);
    assert!(!links.flush(via()), "the link is there");
    assert_eq!(links.queued(via()), 0, "adopted links are up already");
    assert!(matches!(
        attachment.requests().try_recv(),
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
    let mut links: Links<u8> = Links::new(Owner::Rose);
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session, 7);
    assert_eq!(links.own(via()), Some(&7));
    assert_eq!(links.poll(), Polled::default(), "nothing said yet");
    attachment
        .room()
        .expect("the link is there")
        .expect("room")
        .send(Received::Connected);
    assert_eq!(
        links.poll(),
        Polled {
            up: vec![via()],
            lost: vec![]
        }
    );
    drop(attachment);
    assert_eq!(
        links.poll(),
        Polled {
            up: vec![],
            lost: vec![via()]
        }
    );
}

#[test]
fn a_link_is_up_once_it_says_so_and_until_it_is_forgotten() {
    let mut links: Links<u8> = Links::new(Owner::Rose);
    let (attachment, session) = session::attach();
    let (reader, writer) = session.split();
    links.links.insert(
        via(),
        Link {
            reader,
            writer,
            up: false,
            queued: VecDeque::new(),
            own: 0,
        },
    );
    assert!(!links.is_up(via()), "placed, and not yet up");
    attachment
        .room()
        .expect("the link is there")
        .expect("room")
        .send(Received::Connected);
    let _ = links.poll();
    assert!(links.is_up(via()));
    links.forget(via());
    assert!(!links.is_up(via()), "no link");
}

#[test]
fn a_link_the_switch_has_no_room_for_is_not_placed_and_the_log_says_why() {
    let (switch, _mgmt) = switch_with_room_for(0);
    let mut links: Links<u8> = Links::new(Owner::Netrom);
    let log = logged(|| assert!(!open(&mut links, via(), &switch, 0)));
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
    let mut links: Links<u8> = Links::new(Owner::Rose);
    assert!(open(&mut links, via(), &switch, 7));
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(!links.flush(via()), "placed, not gone");
    assert_eq!(links.queued(via()), 1, "nothing goes before the link is up");

    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session, 9);
    assert!(links.is_up(via()));
    assert_eq!(links.own(via()), Some(&7));
    assert!(!links.flush(via()));
    assert!(matches!(
        attachment.requests().try_recv(),
        Ok(Request::Data { pid: urf_protocol::ax25::Pid::X25Plp, data, .. }) if &data[..] == b"one"
    ));
}

#[test]
fn polling_passes_over_data_resets_and_losses() {
    let mut links: Links<u8> = Links::new(Owner::Netrom);
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session, 0);
    for received in [
        Received::Data {
            pid: urf_protocol::ax25::Pid::NetRom,
            data: Bytes::from_static(b"heard"),
        },
        Received::Reset(Reset::Remote),
        Received::Lost(Loss::Decompression),
    ] {
        attachment
            .room()
            .expect("the link is there")
            .expect("room")
            .send(received);
    }
    assert_eq!(links.poll(), Polled::default());
    assert!(links.is_up(via()));
}

#[test]
fn forgetting_a_link_logs_what_was_still_queued_for_it() {
    let mut links: Links<u8> = Links::new(Owner::Rose);
    let (_attachment, session) = session::attach();
    adopt(&mut links, via(), session, 0);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(links.queue(via(), Bytes::from_static(b"two")));
    let log = logged(|| assert!(links.forget(via())));
    assert_eq!(
        log,
        " INFO link to neighbor gone owner=\"rose\" neighbor=N7LEM port=1 queued=2\n"
    );
}

#[test]
fn a_link_to_a_port_the_switch_does_not_have_is_not_placed_and_the_log_says_why() {
    let (switch, _mgmt) = switch_with_room_for(1);
    let mut links: Links<u8> = Links::new(Owner::Rose);
    let elsewhere = Via {
        port: port::Id::num(2),
        ..via()
    };
    let log = logged(|| assert!(!open(&mut links, elsewhere, &switch, 0)));
    assert_eq!(
        log,
        " WARN no port to reach a neighbor on owner=\"rose\" port=2\n"
    );
    assert_eq!(links.own(elsewhere), None);
}

#[test]
fn a_link_opened_twice_is_placed_once_and_keeps_what_it_had() {
    let (switch, mgmt) = switch_with_room_for(2);
    let mut links: Links<u8> = Links::new(Owner::Netrom);
    assert!(open(&mut links, via(), &switch, 7));
    assert!(open(&mut links, via(), &switch, 9));
    assert_eq!(links.own(via()), Some(&7));
    assert_eq!(mgmt.try_iter().count(), 1);
}

#[test]
fn a_link_with_no_room_keeps_the_rest_of_its_queue_for_the_next_flush() {
    let mut links: Links<u8> = Links::new(Owner::Netrom);
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session, 0);
    for n in 0..=session::DOWN_CAPACITY {
        assert!(links.queue(via(), Bytes::from(vec![n as u8])));
    }
    assert!(!links.flush(via()), "full, not gone");
    assert_eq!(links.queued(via()), 1);
    assert_eq!(
        attachment.requests().try_iter().count(),
        session::DOWN_CAPACITY
    );
    assert!(!links.flush(via()));
    assert_eq!(links.queued(via()), 0);
}

#[test]
fn flushing_every_link_finds_those_gone() {
    let mut links: Links<u8> = Links::new(Owner::Rose);
    let gone = Via {
        id: station::Id::try_from("W1AW").unwrap(),
        ..via()
    };
    let idle = Via {
        id: station::Id::try_from("K7ABC").unwrap(),
        ..via()
    };
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session, 0);
    let (dropped, session) = session::attach();
    adopt(&mut links, gone, session, 0);
    let (_idle, session) = session::attach();
    adopt(&mut links, idle, session, 0);
    drop(dropped);
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(links.queue(gone, Bytes::from_static(b"two")));

    assert_eq!(links.flush_all(), vec![gone]);
    assert!(matches!(
        attachment.requests().try_recv(),
        Ok(Request::Data { data, .. }) if &data[..] == b"one"
    ));
}

#[test]
fn closing_a_link_asks_it_to_come_down_and_forgets_it() {
    let mut links: Links<u8> = Links::new(Owner::Netrom);
    let (attachment, session) = session::attach();
    adopt(&mut links, via(), session, 0);
    links.close(via());
    assert_eq!(attachment.requests().try_recv(), Ok(Request::Disconnect));
    assert_eq!(links.own(via()), None);
    links.close(via());
    assert_eq!(attachment.requests().try_recv().ok(), None);
}

#[test]
fn what_the_protocol_keeps_of_each_link_is_its_own_to_read_and_change() {
    let mut links: Links<u8> = Links::new(Owner::Rose);
    let other = Via {
        id: station::Id::try_from("W1AW").unwrap(),
        ..via()
    };
    let (_one, session) = session::attach();
    adopt(&mut links, via(), session, 1);
    let (_two, session) = session::attach();
    adopt(&mut links, other, session, 2);

    *links.own_mut(via()).unwrap() += 10;
    assert_eq!(links.own(via()), Some(&11));
    for (_, own) in links.owns_mut() {
        *own *= 2;
    }
    let mut owns: Vec<(Via<port::Id>, u8)> = links.owns().map(|(via, own)| (via, *own)).collect();
    owns.sort_by_key(|(_, own)| *own);
    assert_eq!(owns, vec![(other, 4), (via(), 22)]);

    links.clear();
    assert_eq!(links.owns().count(), 0);
    assert_eq!(links.own_mut(via()), None);
}
