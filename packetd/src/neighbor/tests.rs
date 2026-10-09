// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex};

use super::*;
use crate::session::{Loss, Request, Reset};
use protocol::station;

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
    let mut links: Links<()> = Links::new(Owner::Netrom);
    let (attachment, session) = session::attach();
    links.adopt(via(), session, || ());
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert_eq!(links.queued(via()), 1);
    assert!(!links.flush(via()), "the link is there");
    assert_eq!(links.queued(via()), 0, "adopted links are up already");
    assert!(matches!(
        attachment.requests().try_recv(),
        Ok(Request::Data { pid: protocol::ax25::Pid::NetRom, data, .. }) if &data[..] == b"one"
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
    links.adopt(via(), session, || 7);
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
    let mut links: Links<()> = Links::new(Owner::Rose);
    let (attachment, session) = session::attach();
    let (reader, writer) = session.split();
    links.links.insert(
        via(),
        Link {
            reader,
            writer,
            up: false,
            queued: VecDeque::new(),
            own: (),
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
    let mut links: Links<()> = Links::new(Owner::Netrom);
    let log = logged(|| assert!(!links.open(via(), &switch, || ())));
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
    assert!(links.open(via(), &switch, || 7));
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(!links.flush(via()), "placed, not gone");
    assert_eq!(links.queued(via()), 1, "nothing goes before the link is up");

    let (attachment, session) = session::attach();
    links.adopt(via(), session, || 9);
    assert!(links.is_up(via()));
    assert_eq!(links.own(via()), Some(&7));
    assert!(!links.flush(via()));
    assert!(matches!(
        attachment.requests().try_recv(),
        Ok(Request::Data { pid: protocol::ax25::Pid::X25Plp, data, .. }) if &data[..] == b"one"
    ));
}

#[test]
fn polling_passes_over_data_resets_and_losses() {
    let mut links: Links<()> = Links::new(Owner::Netrom);
    let (attachment, session) = session::attach();
    links.adopt(via(), session, || ());
    for received in [
        Received::Data {
            pid: protocol::ax25::Pid::NetRom,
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
    let mut links: Links<()> = Links::new(Owner::Rose);
    let (_attachment, session) = session::attach();
    links.adopt(via(), session, || ());
    assert!(links.queue(via(), Bytes::from_static(b"one")));
    assert!(links.queue(via(), Bytes::from_static(b"two")));
    let log = logged(|| assert!(links.forget(via())));
    assert_eq!(
        log,
        " INFO link to neighbor gone owner=\"rose\" neighbor=N7LEM port=1 queued=2\n"
    );
}
