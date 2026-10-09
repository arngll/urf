// SPDX-License-Identifier: ISC

use super::*;
use crate::session::Request;
use protocol::station;

fn via() -> Via<port::Id> {
    Via {
        id: station::Id::try_from("N7LEM").unwrap(),
        port: port::Id::num(1),
    }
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
