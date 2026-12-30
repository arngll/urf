// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use urf_protocol::ax25::Pid;

use super::*;
use crate::listener::{Address, Arrivals, Kind, Ports, Takes};
use crate::session::Clear;
use urf::rose::codec::packet::Cause;
use urf::station::testing::id;

/// Wait for the next thing a session is told, off the runtime:
/// `None` once it has been told everything it will be.
fn told(reader: &mut session::Reader) -> Option<Received> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime to wait on")
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), reader.recv()).await })
        .expect("the loopback said nothing")
}

/// Listeners that answer at NJ7P-1, and the calls offered there.
fn answering_at_nj7p_1() -> (Listeners, Arrivals) {
    let listeners = Listeners::new();
    let (_listener, calls) =
        listeners.open(Kind::Ax25, Address::Station(id("NJ7P-1")), Ports::Every);
    (listeners, calls)
}

fn ringing(calls: &Arrivals) -> Held<urf::ax25::wire::Setting> {
    let Incoming::Held { held, .. } = calls.try_take().expect("the call is offered") else {
        panic!("a loopback call is held");
    };
    held
}

/// The two ends of a call from NJ7P to NJ7P-1, each told it is
/// connected: the caller's, then the callee's.
type Ends = ((session::Reader, session::Writer), (session::Reader, session::Writer));

fn connected() -> Ends {
    let (listeners, calls) = answering_at_nj7p_1();
    let mut caller = serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let mut callee = accepted(ringing(&calls)).expect("the call is still there").split();
    assert_eq!(told(&mut caller.0), Some(Received::Connected(Established::Loopback)));
    assert_eq!(told(&mut callee.0), Some(Received::Connected(Established::Loopback)));
    (caller, callee)
}

fn accepted(held: Held<urf::ax25::wire::Setting>) -> Result<session::Session, Closed> {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime to wait on")
        .block_on(held.accept(urf::packet::wire::Settings::default()))
}

fn gives_up(held: &mut Held<urf::ax25::wire::Setting>) -> Closed {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime to wait on")
        .block_on(held.abandoned())
}

#[test]
fn a_caller_is_told_nothing_until_the_call_is_accepted_and_what_it_wrote_goes_first() {
    let (listeners, calls) = answering_at_nj7p_1();
    let (mut caller, to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let held = ringing(&calls);
    to_callee.send(Pid::NoLayer3, Bytes::from_static(b"early")).unwrap();
    assert_eq!(caller.try_recv(), Ok(None));
    let (mut callee, _to_caller) = accepted(held).expect("the call is still there").split();
    assert_eq!(told(&mut caller), Some(Received::Connected(Established::Loopback)));
    assert_eq!(told(&mut callee), Some(Received::Connected(Established::Loopback)));
    let early = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"early") };
    assert_eq!(told(&mut callee), Some(early));
}

#[test]
fn a_packet_under_another_pid_reaches_the_far_end_only_if_it_carries_every_pid() {
    let every_pid = || Settings::new(vec![ax25::wire::Setting::EveryPid(true)]).unwrap();
    let under = |pid, data: &'static [u8]| (Pid::from(pid), Bytes::from_static(data));
    for (answer, arrive) in [(every_pid(), true), (Settings::default(), false)] {
        let (listeners, calls) = answering_at_nj7p_1();
        let (_caller, to_callee) =
            serve(&listeners, (id("NJ7P"), id("NJ7P-1")), every_pid()).split();
        let accepted = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime to wait on")
            .block_on(ringing(&calls).accept(answer));
        let (mut callee, _to_caller) = accepted.expect("the call is still there").split();
        assert_eq!(told(&mut callee), Some(Received::Connected(Established::Loopback)));
        for (pid, data) in [under(0xCC, b"ip"), under(0xF0, b"hello")] {
            to_callee.send(pid, data).unwrap();
        }
        let data = |(pid, data)| Some(Received::Data { pid, data });
        if arrive {
            assert_eq!(told(&mut callee), data(under(0xCC, b"ip")));
        }
        assert_eq!(told(&mut callee), data(under(0xF0, b"hello")));
    }
}

#[test]
fn what_a_stream_writes_arrives_in_pieces_of_its_paclen_and_is_counted_as_one_write() {
    use ax25::wire::Setting::{Paclen, Stream};
    let (listeners, calls) = answering_at_nj7p_1();
    let settings = Settings::new(vec![Stream(true), Paclen(Bounded::new(4).unwrap())]).unwrap();
    let (caller, to_callee) = serve(&listeners, (id("NJ7P"), id("NJ7P-1")), settings).split();
    let (mut callee, to_caller) = accepted(ringing(&calls)).expect("the call is there").split();
    assert_eq!(told(&mut callee), Some(Received::Connected(Established::Loopback)));
    to_callee.send(Pid::NoLayer3, Bytes::from_static(b"0123456789")).unwrap();
    to_callee.try_ask(Request::Flush).unwrap();
    to_callee.send(Pid::NoLayer3, Bytes::from_static(b"ab")).unwrap();
    let data = |data| Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(data) };
    for piece in [&b"0123"[..], b"4567", b"89", b"ab"] {
        assert_eq!(told(&mut callee), Some(data(piece)));
    }
    to_caller.disconnect().unwrap();
    assert_eq!(told(&mut callee), Some(Received::Closed(Closed::Local)));
    let figures = caller.figures();
    assert_eq!((figures.taken, figures.effective_packet_size), (2, Bounded::new(4)));
}

#[test]
fn a_call_refused_is_never_connected_and_carries_the_cause_given() {
    let (listeners, calls) = answering_at_nj7p_1();
    let (mut caller, _to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    drop(ringing(&calls));
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Normal)));

    let (mut caller, _to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    ringing(&calls).refuse(Some(Clear { cause: Cause::NumberBusy, diagnostic: 7 }));
    let cleared =
        Closed::Cleared { cause: Cause::NumberBusy, diagnostic: 7, failed_at: None, local: false };
    assert_eq!(told(&mut caller), Some(Received::Closed(cleared)));
}

#[test]
fn a_caller_that_hangs_up_or_goes_abandons_the_call_it_rings() {
    let (listeners, calls) = answering_at_nj7p_1();
    let (mut caller, to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let held = ringing(&calls);
    to_callee.disconnect().unwrap();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Local)));
    assert_eq!(accepted(held).err(), Some(Closed::Normal));

    drop(serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()));
    assert_eq!(gives_up(&mut ringing(&calls)), Closed::Normal);
}

#[test]
fn a_call_that_no_thread_can_carry_ends_for_want_of_room_at_both_ends_and_for_the_listener() {
    let (ours, caller) = session::attach();
    let (theirs, called) = session::attach();
    let (mut held, ringing) =
        Ringing::<urf::ax25::wire::Setting>::new(ours, "NJ7P-1", Closed::Busy, Settings::default());
    ringing.not_started(&std::io::Error::from(std::io::ErrorKind::WouldBlock), Some(theirs));
    let (mut caller, _to_callee) = caller.split();
    let (mut called, _to_caller) = called.split();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::NoRoom)));
    assert_eq!(told(&mut called), Some(Received::Closed(Closed::NoRoom)));
    assert_eq!(gives_up(&mut held), Closed::NoRoom);
}

#[test]
fn a_call_cleared_with_a_cause_tells_the_far_end_the_cause() {
    let (listeners, calls) = answering_at_nj7p_1();
    let (_caller, to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let mut held = ringing(&calls);
    to_callee.clear(Clear { cause: Cause::RemoteProcedure, diagnostic: 3 }).unwrap();
    let cleared = Closed::Cleared {
        cause: Cause::RemoteProcedure,
        diagnostic: 3,
        failed_at: None,
        local: false,
    };
    assert_eq!(gives_up(&mut held), cleared);

    let ((_caller, to_callee), (mut callee, _to_caller)) = connected();
    to_callee.clear(Clear { cause: Cause::RemoteProcedure, diagnostic: 3 }).unwrap();
    assert_eq!(told(&mut callee), Some(Received::Closed(cleared)));
}

#[test]
fn what_each_end_writes_reaches_the_other() {
    let ((mut caller, to_callee), (mut callee, to_caller)) = connected();

    to_callee.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    assert_eq!(
        told(&mut callee),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hello") })
    );

    to_caller.send(Pid::NoLayer3, Bytes::from_static(b"hello yourself")).unwrap();
    assert_eq!(
        told(&mut caller),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hello yourself") })
    );
}

fn qualifies(writer: &session::Writer, data: &'static [u8]) {
    let room = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime to wait on")
        .block_on(writer.room());
    room.unwrap().ask(Request::Qualified(Bytes::from_static(data))).unwrap();
}

#[test]
fn qualified_data_stays_qualified_whether_written_before_the_call_is_accepted_or_after() {
    let (listeners, calls) = answering_at_nj7p_1();
    let (_caller, to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let held = ringing(&calls);
    qualifies(&to_callee, b"early");
    let (mut callee, _to_caller) = accepted(held).expect("the call is still there").split();
    qualifies(&to_callee, b"late");
    assert_eq!(told(&mut callee), Some(Received::Connected(Established::Loopback)));
    assert_eq!(told(&mut callee), Some(Received::Qualified(Bytes::from_static(b"early"))));
    assert_eq!(told(&mut callee), Some(Received::Qualified(Bytes::from_static(b"late"))));
}

fn interrupt_data(octets: &'static [u8]) -> urf::rose::codec::packet::InterruptData {
    urf::rose::codec::packet::InterruptData::new(Bytes::from_static(octets)).unwrap()
}

fn interrupts(
    writer: &session::Writer,
    octets: &'static [u8],
) -> Result<(), urf::rose::wire::InterruptRefused> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime to wait on");
    let room = runtime.block_on(writer.room());
    let (interrupting, answer) = session::Interrupting::new(interrupt_data(octets));
    room.unwrap().ask(Request::Interrupt(interrupting)).unwrap();
    runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), answer).await })
        .expect("answered in time")
        .expect("answered")
}

#[test]
fn an_interrupt_is_refused_before_the_call_is_accepted_and_reaches_the_far_end_after() {
    let (listeners, calls) = answering_at_nj7p_1();
    let (_caller, to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let held = ringing(&calls);
    let refused = Err(urf::rose::wire::InterruptRefused::NotReady);
    assert_eq!(interrupts(&to_callee, b"\x01"), refused);
    let (mut callee, _to_caller) = accepted(held).expect("the call is still there").split();
    assert_eq!(told(&mut callee), Some(Received::Connected(Established::Loopback)));
    assert_eq!(interrupts(&to_callee, b"\x02"), Ok(()));
    assert_eq!(told(&mut callee), Some(Received::Interrupt(interrupt_data(b"\x02"))));
}

#[test]
fn a_reset_asked_at_one_end_reaches_the_other_in_order() {
    use urf::rose::codec::packet::ResetCause;
    let (cause, diagnostic) = (ResetCause::DteOriginated, 7);
    let data = |octets| Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(octets) };
    let (listeners, calls) = answering_at_nj7p_1();
    let (_caller, to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let held = ringing(&calls);
    let writes = |octets| to_callee.send(Pid::NoLayer3, Bytes::from_static(octets)).unwrap();
    let resets = || to_callee.try_ask(Request::reset(cause, diagnostic)).unwrap();
    writes(b"one");
    resets();
    writes(b"two");
    let (mut callee, _to_caller) = accepted(held).expect("the call is still there").split();
    resets();
    writes(b"three");
    let reset = Received::Reset(session::Reset::Remote);
    let up = Received::Connected(Established::Loopback);
    for expected in [up, data(b"one"), reset.clone(), data(b"two"), reset, data(b"three")] {
        assert_eq!(told(&mut callee), Some(expected));
    }
}

#[test]
fn a_reset_is_answered_and_the_far_end_of_a_rose_call_is_told_its_cause() {
    use urf::rose::codec::packet::ResetCause;
    let end = || {
        let (attachment, session) = session::attach();
        (End::new::<rose::wire::Setting>(attachment, &[]), session)
    };
    let ((mut a, _caller), (mut b, _callee)) = (end(), end());
    let (cause, diagnostic) = (ResetCause::DteOriginated, 7);
    let (resetting, mut answer) = session::Resetting::new(cause, diagnostic);
    assert_eq!(a.passes(&mut b, Request::Reset(resetting)), None);
    assert_eq!(answer.try_recv(), Ok(Ok(())));
    let reset = Received::Reset(session::Reset::Rose { cause, diagnostic });
    assert_eq!(b.unread, [Received::Connected(Established::Loopback), reset]);
}

#[test]
fn one_end_hanging_up_takes_the_other_down() {
    let ((mut caller, to_callee), (mut callee, _to_caller)) = connected();

    to_callee.disconnect().unwrap();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Local)));
    assert_eq!(told(&mut callee), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn an_end_that_asked_to_disconnect_is_told_whether_the_other_left_something_it_wrote() {
    use crate::api::rings::Ended;
    use urf::packet::calls::{Ax25, Cause as EndCause};
    let end = || {
        let (attachment, session) = session::attach();
        (End::new::<ax25::wire::Setting>(attachment, &[]), session)
    };
    for (taken, why) in
        [(false, ax25::wire::Ended::Disconnected), (true, ax25::wire::Ended::Shutdown)]
    {
        let ((mut a, caller), (mut b, callee)) = (end(), end());
        caller.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();
        if taken {
            let written = a.attachment.requests().recv();
            assert_eq!(carry(written, &mut a, &mut b), None);
        }
        caller.disconnect().unwrap();
        callee.disconnect().unwrap();
        let goodbye = b.attachment.requests().recv();
        let closed = carry(goodbye, &mut b, &mut a).expect("the call has ended");
        a.finish(closed);
        let ended = Ended { why: closed, asked: true, owed: caller.figures().acknowledged < 1 };
        assert_eq!(ended.told::<Ax25>(), EndCause::Protocol(why));
    }
}

#[test]
fn an_end_that_goes_without_hanging_up_takes_the_other_down() {
    let ((mut caller, _to_callee), callee) = connected();

    drop(callee);
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn an_end_that_stops_reading_ends_the_call_when_written_to() {
    let ((mut caller, to_callee), (callee, _to_caller)) = connected();

    drop(callee);
    to_callee.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn a_call_nobody_answers_is_refused_rather_than_left_connected() {
    let (mut caller, _to_callee) =
        serve(&Listeners::new(), (id("NJ7P"), id("NJ7P-9")), Settings::default()).split();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::NoRoute)));
}

#[test]
fn a_call_to_an_address_nobody_listens_on_yet_has_timed_out() {
    let listeners = Listeners::new();
    listeners.bind(Kind::Ax25, Address::Station(id("NJ7P-9")), Ports::Every, Takes::Rest);
    let (mut caller, _to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-9")), Settings::default()).split();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Timeout)));
}

fn data(text: impl Into<Bytes>) -> Received {
    Received::Data { pid: Pid::NoLayer3, data: text.into() }
}

fn write_until_held_back(to: &session::Writer) -> u8 {
    let mut written = 0;
    let mut refused = 0;
    while refused < 20 {
        if to.try_send(Pid::NoLayer3, Bytes::copy_from_slice(&[written])).is_ok() {
            (written, refused) = (written + 1, 0);
        } else {
            refused += 1;
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    written
}

#[test]
fn an_end_that_stops_reading_holds_back_only_what_is_written_to_it() {
    let ((mut caller, to_callee), (mut callee, to_caller)) = connected();
    let written = write_until_held_back(&to_callee);
    to_caller.send(Pid::NoLayer3, Bytes::from_static(b"still here")).unwrap();
    assert_eq!(told(&mut caller), Some(data("still here")));
    for n in 0..written {
        assert_eq!(told(&mut callee), Some(data(vec![n])));
    }
}

#[test]
fn an_end_that_aborts_takes_the_other_down_however_little_it_reads() {
    let ((mut caller, to_callee), (mut callee, _to_caller)) = connected();
    write_until_held_back(&to_callee);
    to_callee.abort(Some(Clear { cause: Cause::RemoteProcedure, diagnostic: 3 }));
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Local)));
    let last = std::iter::from_fn(|| told(&mut callee)).last();
    let cleared = Closed::Cleared {
        cause: Cause::RemoteProcedure,
        diagnostic: 3,
        failed_at: None,
        local: false,
    };
    assert_eq!(last, Some(Received::Closed(cleared)));
}

#[test]
fn an_end_that_hangs_up_takes_the_other_down_however_little_it_reads() {
    let ((mut caller, to_callee), (mut callee, _to_caller)) = connected();
    let written = write_until_held_back(&to_callee);
    to_callee.disconnect().unwrap();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Local)));
    for n in 0..written {
        assert_eq!(told(&mut callee), Some(data(vec![n])));
    }
    assert_eq!(told(&mut callee), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn a_caller_that_aborts_abandons_the_call_it_rings_whatever_it_has_written() {
    let (listeners, calls) = answering_at_nj7p_1();
    let (mut caller, to_callee) =
        serve(&listeners, (id("NJ7P"), id("NJ7P-1")), Settings::default()).split();
    let mut held = ringing(&calls);
    write_until_held_back(&to_callee);
    to_callee.abort(None);
    assert_eq!(gives_up(&mut held), Closed::Normal);
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Local)));
}

#[test]
fn what_an_end_wrote_before_it_went_reaches_the_other() {
    let ((mut caller, to_callee), (callee, to_caller)) = connected();
    drop(callee);
    std::thread::sleep(Duration::from_millis(50));
    to_caller.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    drop(to_caller);
    assert_eq!(told(&mut caller), Some(data("goodbye")));
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Normal)));
    drop(to_callee);
}

fn answered(
    writer: &session::Writer,
    ask: Ask<ax25::wire::Setting>,
) -> Option<ax25::wire::Setting> {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime to wait on")
        .block_on(writer.tune(ask))
}

#[test]
fn the_loopback_has_an_idle_time_and_a_paclen_and_no_other_option() {
    let ((_caller, to_callee), _callee) = connected();
    let paclen = |n| ax25::wire::Setting::Paclen(Bounded::new(n).unwrap());
    let idle = ax25::wire::Setting::Idle(Some(Duration::from_secs(60)));
    for (asked, in_effect) in [
        (paclen(64), Some(paclen(64))),
        (paclen(65_535), Some(paclen(LARGEST_PACKET))),
        (idle.clone(), Some(idle)),
        (ax25::wire::Setting::T1(ax25::T1::new(Duration::from_secs(3)).unwrap()), None),
    ] {
        let name = asked.name();
        assert_eq!(answered(&to_callee, Ask::Set(asked)), in_effect);
        assert_eq!(answered(&to_callee, Ask::Get(name)), in_effect);
    }
}

#[test]
fn a_loopback_idle_for_as_long_as_an_end_allows_ends_and_tells_that_end_it_was_idle() {
    let (listeners, calls) = answering_at_nj7p_1();
    let idle = ax25::wire::Setting::Idle(Some(Duration::from_millis(50)));
    let asked = Settings::new(vec![idle]).unwrap();
    let mut caller = serve(&listeners, (id("NJ7P"), id("NJ7P-1")), asked).split();
    let mut callee = accepted(ringing(&calls)).expect("the call is still there").split();
    assert_eq!(told(&mut caller.0), Some(Received::Connected(Established::Loopback)));
    assert_eq!(told(&mut callee.0), Some(Received::Connected(Established::Loopback)));
    assert_eq!(told(&mut caller.0), Some(Received::Closed(Closed::Idle)));
    assert_eq!(told(&mut callee.0), Some(Received::Closed(Closed::Normal)));
}

fn until(what: &str, holds: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !holds() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_loopback_has_no_frames_and_says_what_the_other_end_has_yet_to_read() {
    let ((caller, to_callee), (mut callee, _to_caller)) = connected();
    until("the callee is connected", || caller.figures() == session::Figures::default());
    for _ in 0..session::UP_CAPACITY + 1 {
        to_callee.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    }
    let taken = u64::try_from(session::UP_CAPACITY + 1).unwrap();
    until("one waits for the callee to read", || {
        let figures = caller.figures();
        (figures.taken, figures.sending.unsent) == (taken, 1)
    });
    assert_eq!(caller.figures().frames, session::Frames::default(), "the callee has said nothing");
    let heard = callee.figures().frames;
    assert!(heard.heard.is_some());
    assert_eq!(heard, session::Frames { heard: heard.heard, ..session::Frames::default() });

    assert_eq!(told(&mut callee), Some(data("x")));
    until("nothing waits", || caller.figures().sending == session::Sending::default());
}
