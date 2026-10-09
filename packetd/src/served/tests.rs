// SPDX-License-Identifier: ISC

use super::*;

/// Deliver until the session's channel will take no more; what
/// was sent, in order.
fn fill(served: &mut Served) -> Vec<Bytes> {
    let mut sent = Vec::new();
    loop {
        let data = Bytes::from(format!("{}", sent.len()));
        match served.deliver(data.clone()) {
            Handed::Sent => sent.push(data),
            Handed::NoRoom => return sent,
            Handed::Gone => panic!("the session is here"),
        }
        assert!(sent.len() < 1000, "the channel should fill");
    }
}

#[tokio::test]
async fn what_is_kept_goes_before_what_comes_after_it() {
    let (attachment, session) = crate::session::attach();
    let mut served = Served::new(attachment);
    let sent = fill(&mut served);
    assert!(served.waiting(), "the one that did not fit is kept");

    // The session reads one, so there is room again.
    let (mut reader, _writer) = session.split();
    assert!(matches!(reader.recv().await, Some(Received::Data { .. })));

    assert_eq!(
        served.deliver(Bytes::from_static(b"after")),
        Handed::NoRoom,
        "what arrives while something is kept goes behind it"
    );

    // Everything the session takes is in the order the circuit
    // delivered it: what was sent, then what was kept, then what
    // arrived after that.
    let mut wanted: Vec<Bytes> = sent[1..].to_vec();
    wanted.push(Bytes::from(format!("{}", sent.len())));
    wanted.push(Bytes::from_static(b"after"));

    let mut read = Vec::new();
    while read.len() < wanted.len() {
        served.drain();
        match reader.recv().await {
            Some(Received::Data { data, .. }) => read.push(data),
            other => panic!("the session should still be reading: {other:?}"),
        }
    }
    assert_eq!(read, wanted);
}

/// The least a thread serving sessions is: a table of them.
struct Table {
    served: std::collections::BTreeMap<u8, Served>,
}

impl Serving<u8> for Table {
    fn served_mut(&mut self, key: u8) -> Option<&mut Served> {
        self.served.get_mut(&key)
    }
    fn served_all(&self) -> impl Iterator<Item = (u8, &Served)> {
        self.served.iter().map(|(k, s)| (*k, s))
    }
    fn served_remove(&mut self, key: u8) -> Option<Served> {
        self.served.remove(&key)
    }
    fn room(&mut self, _: u8, _: bool) {}
    fn session_gone(&mut self, _: u8) {}
    fn not_told(&self, _: u8) {}
}

#[tokio::test]
async fn a_closed_circuit_tells_its_session_why_and_serves_it_no_more() {
    let (attachment, mut session) = crate::session::attach();
    let mut table = Table {
        served: [(7, Served::new(attachment))].into_iter().collect(),
    };
    table.session_closed(7, session::Closed::LinkFailure);
    assert_eq!(
        session.try_recv(),
        Some(Received::Closed(session::Closed::LinkFailure))
    );
    assert_eq!(table.served_all().count(), 0);
    table.session_closed(7, session::Closed::Normal);
}

#[tokio::test]
async fn a_session_that_let_go_is_said_to_be_gone() {
    let (attachment, session) = crate::session::attach();
    let mut served = Served::new(attachment);
    drop(session);
    assert_eq!(served.deliver(Bytes::from_static(b"nobody")), Handed::Gone);
    assert_eq!(served.tell(Received::Connected), Handed::Gone);
}

#[tokio::test]
async fn nothing_kept_is_drained_at_once() {
    let (attachment, _session) = crate::session::attach();
    let mut served = Served::new(attachment);
    assert!(!served.waiting());
    assert_eq!(served.drain(), Handed::Sent);
}

#[tokio::test]
async fn a_circuit_closed_with_data_kept_hands_it_out_before_closed() {
    let (attachment, session) = crate::session::attach();
    let mut served = Served::new(attachment);
    let sent = fill(&mut served);
    assert_eq!(served.deliver(Bytes::from_static(b"kept")), Handed::NoRoom);
    let mut table = Table {
        served: [(7, served)].into_iter().collect(),
    };
    table.session_closed(7, session::Closed::Busy);
    assert_eq!(table.served_all().count(), 0);

    let (mut reader, _writer) = session.split();
    let mut read = Vec::new();
    loop {
        table.deliver_pending();
        match reader.recv().await {
            Some(Received::Data { data, .. }) => read.push(data),
            Some(Received::Closed(why)) => {
                assert_eq!(why, session::Closed::Busy);
                break;
            }
            other => panic!("data, then closed: {other:?}"),
        }
    }
    let mut wanted = sent;
    wanted.push(Bytes::from(format!("{}", wanted.len())));
    wanted.push(Bytes::from_static(b"kept"));
    assert_eq!(read, wanted);
}
