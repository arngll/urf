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
    closings: Closings,
    now: Instant,
}

impl Table {
    fn of(served: impl IntoIterator<Item = (u8, Served)>) -> Self {
        Self {
            served: served.into_iter().collect(),
            closings: Closings::default(),
            now: Instant::now(),
        }
    }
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
    fn closings(&mut self) -> &mut Closings {
        &mut self.closings
    }
    fn now(&self) -> Instant {
        self.now
    }
    fn room(&mut self, _: u8, _: bool) {}
    fn session_gone(&mut self, _: u8) {}
    fn not_told(&self, _: u8) {}
}

#[tokio::test]
async fn a_closed_circuit_tells_its_session_why_and_serves_it_no_more() {
    let (attachment, mut session) = crate::session::attach();
    let mut table = Table::of([(7, Served::new(attachment))]);
    table.session_closed(7, session::Closed::LinkFailure);
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::LinkFailure)));
    assert_eq!(table.served_all().count(), 0);
    table.session_closed(7, session::Closed::Normal);
}

#[tokio::test]
async fn a_session_that_let_go_is_said_to_be_gone() {
    let (attachment, session) = crate::session::attach();
    let mut served = Served::new(attachment);
    drop(session);
    assert_eq!(served.deliver(Bytes::from_static(b"nobody")), Handed::Gone);
    assert_eq!(served.tell(Received::Connected(session::Established::Loopback)), Handed::Gone);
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
    let mut table = Table::of([(7, served)]);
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

#[tokio::test]
async fn a_session_that_reads_nothing_is_closed_at_the_deadline_and_what_was_kept_goes() {
    let (attachment, session) = crate::session::attach();
    let mut served = Served::new(attachment);
    let sent = fill(&mut served);
    let mut table = Table::of([(7, served)]);
    let closed_at = table.now;
    table.session_closed(7, session::Closed::Busy);

    table.now = closed_at + DRAIN_DEADLINE - Duration::from_millis(1);
    table.deliver_pending();
    assert_eq!(table.closings.0.len(), 1, "still waiting for the session");

    table.now = closed_at + DRAIN_DEADLINE;
    table.deliver_pending();
    assert_eq!(table.closings.0.len(), 0);
    let (mut reader, _writer) = session.split();
    let read: Vec<Received> = std::iter::from_fn(|| reader.try_recv().ok().flatten()).collect();
    let mut wanted: Vec<Received> =
        sent.into_iter().map(|data| Received::Data { pid: Pid::NoLayer3, data }).collect();
    wanted.push(Received::Closed(session::Closed::Busy));
    assert_eq!(read, wanted);
}

#[tokio::test]
async fn a_session_that_lets_go_while_its_close_waits_is_closed_no_more() {
    let (attachment, session) = crate::session::attach();
    let mut served = Served::new(attachment);
    let _ = fill(&mut served);
    let mut table = Table::of([(7, served)]);
    table.session_closed(7, session::Closed::Busy);
    drop(session);
    table.deliver_pending();
    assert_eq!(table.closings.0.len(), 0);
}

#[tokio::test]
async fn a_close_still_waiting_when_the_thread_stops_is_told() {
    let (attachment, mut session) = crate::session::attach();
    let mut served = Served::new(attachment);
    let _ = fill(&mut served);
    let mut table = Table::of([(7, served)]);
    table.session_closed(7, session::Closed::Busy);
    table.closings.close_all();
    let told: Vec<Received> = std::iter::from_fn(|| session.try_recv()).collect();
    assert_eq!(told.last(), Some(&Received::Closed(session::Closed::Busy)));
}

#[test]
fn a_held_call_let_go_unanswered_is_refused_once() {
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    let held = holding.hold(1, "one");
    drop(held);
    assert!(matches!(holding.next(), Some(Answer::Refuse(1, "one", None))));
    assert!(holding.next().is_none());
}

#[test]
fn a_held_call_refused_with_a_cause_is_refused_once_with_it() {
    let clear = session::Clear { cause: 0x01, diagnostic: 7 };
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    holding.hold(1, "one").refuse(Some(clear));
    assert!(
        matches!(holding.next(), Some(Answer::Refuse(1, "one", Some(given))) if given == clear)
    );
    assert!(holding.next().is_none());
}

#[tokio::test]
async fn a_call_accepted_too_late_says_why_it_was_over() {
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    let held = holding.hold(1, "one");
    holding.abandon(1, session::Closed::Timeout);
    let late = tokio::spawn(held.accept(urf::wire::Settings::default()));
    while holding.next().is_none() && !late.is_finished() {
        tokio::task::yield_now().await;
    }
    assert_eq!(late.await.unwrap().err(), Some(session::Closed::Timeout));
}

#[test]
fn a_held_call_answered_is_accepted_and_the_reply_reaches_the_answerer() {
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    let mut answered = holding.hold(1, "one").answer();
    let Some(Answer::Accept(1, "one", reply, _)) = holding.next() else {
        panic!("the answer is an accept of call 1");
    };
    let (_attachment, session) = crate::session::attach();
    reply.send(Some(session));
    assert!(matches!(answered.try_recv(), Ok(Some(_))));
    assert!(holding.next().is_none(), "an answered call is not refused as well");
}

#[test]
fn an_answer_to_a_call_no_longer_held_is_none_and_not_given() {
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    let first = holding.hold(1, "first");
    assert_eq!(holding.release(1), Some("first"));
    let _second = holding.hold(1, "second");
    let mut answered = first.answer();
    assert!(holding.next().is_none());
    assert!(matches!(answered.try_recv(), Ok(None)));
    assert_eq!(holding.release(1), Some("second"));
}

#[test]
fn a_refusal_from_a_call_held_before_is_not_given() {
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    let first = holding.hold(1, "first");
    holding.release(1);
    let _second = holding.hold(1, "second");
    drop(first);
    assert!(holding.next().is_none());
}

#[tokio::test]
async fn whoever_holds_a_call_is_told_when_its_caller_gives_up() {
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    let mut held = holding.hold(1, "one");
    assert_eq!(holding.abandon(1, session::Closed::Normal), Some("one"));
    assert_eq!(held.abandoned().await, session::Closed::Normal);
    drop(held);
    assert!(holding.next().is_none(), "a call its caller ended is not refused as well");
}

#[tokio::test]
async fn a_call_held_when_its_protocol_stops_is_told_so() {
    let mut holding: Holding<u8, &str, ()> = Holding::default();
    let mut held = holding.hold(1, "one");
    drop(holding);
    assert_eq!(held.abandoned().await, session::Closed::DaemonShutdown);
}

struct Countdown {
    left: u8,
    picked: std::cell::RefCell<Vec<Duration>>,
}

impl Thread for Countdown {
    type Tap = ();
    type Command = ();
    type Key = u8;

    fn deadline(&self) -> Option<Instant> {
        None
    }

    fn pick(&self, timeout: Duration) -> Picked<(), (), u8> {
        self.picked.borrow_mut().push(timeout);
        Picked::Nothing
    }

    fn step(&mut self, picked: Picked<(), (), u8>, _now: Instant) -> bool {
        assert!(matches!(picked, Picked::Nothing));
        self.left -= 1;
        self.left > 0
    }
}

#[test]
fn a_thread_is_stepped_with_what_it_picked_until_it_stops() {
    let mut thread = Countdown { left: 3, picked: std::cell::RefCell::default() };
    run(&mut thread);
    assert_eq!(thread.left, 0);
    assert_eq!(*thread.picked.borrow(), [POLL, POLL, POLL]);
}
