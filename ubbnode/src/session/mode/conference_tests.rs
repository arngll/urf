// SPDX-License-Identifier: ISC

use std::time::Duration;

use bstr::BString;
use chatd_client::conference::{Attributes, Down, Event, Kind, Member, Node, Seat, Topic};
use chatd_client::test_util::Asked;

use crate::session::mock_io::Written;

const ANOTHER: Seat = Seat(chatd_client::test_util::FAKE_SEAT.0 + 1);

pub(crate) fn here(callsign: &str, name: &str) -> Member {
    Member {
        callsign: callsign.into(),
        node: Node::Seat(ANOTHER),
        attributes: Attributes { name: name.into(), ..Attributes::default() },
    }
}

pub(crate) fn me(callsign: &str, name: &str) -> Member {
    Member { node: Node::Seat(chatd_client::test_util::FAKE_SEAT), ..here(callsign, name) }
}

pub(crate) fn down(event: Event) -> Down {
    Down { at: jiff::Timestamp::now(), origin: Node::Here, sequence: 1, event }
}

pub(crate) fn said(topic: &Topic, from: Member, text: impl AsRef<[u8]>, to: Option<&str>) -> Event {
    Event::Said {
        topic: topic.clone(),
        from,
        kind: Kind::Line,
        text: text.as_ref().into(),
        to: to.map(BString::from),
    }
}

pub(crate) async fn asked(fake: &mut chatd_client::test_util::FakeConferences) -> Asked {
    tokio::time::timeout(Duration::from_secs(5), fake.asked.recv())
        .await
        .expect("the mode says something within five seconds")
        .expect("the mode is attached")
}

pub(crate) async fn shown(written: &Written, needle: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let all: String = written
            .lock()
            .unwrap()
            .iter()
            .map(|w| String::from_utf8_lossy(w).into_owned())
            .collect();
        if all.contains(needle) {
            return all;
        }
        assert!(tokio::time::Instant::now() < deadline, "no {needle:?} in {all:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
