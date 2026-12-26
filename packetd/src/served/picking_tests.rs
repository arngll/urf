// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::rose::codec::packet::Cause;
use urf_protocol::ax25::Pid;

use super::*;

fn request() -> Asked {
    Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"x") }.into()
}

#[test]
fn the_session_that_spoke_is_the_one_named_and_what_it_said_comes_too() {
    let (_tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
    let (_cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
    let (one_tx, one) = crossbeam_channel::unbounded();
    let (two_tx, two) = crossbeam_channel::unbounded();
    let (three_tx, three) = crossbeam_channel::unbounded();
    let requests = std::vec![("one", one), ("two", two), ("three", three)];

    let wait = Duration::from_millis(50);
    assert!(matches!(pick(&tap, &commands, &[], &requests, wait), Picked::Nothing));

    two_tx.send(request()).unwrap();
    assert!(
        matches!(
            pick(&tap, &commands, &[], &requests, wait),
            Picked::Session("two", Ok(Request::Data { .. }))
        ),
        "the second session, not the first, and taken"
    );
    assert!(requests[1].1.is_empty(), "taken, not left to be read again");

    three_tx.send(Request::Disconnect(None).into()).unwrap();
    assert!(matches!(
        pick(&tap, &commands, &[], &requests, wait),
        Picked::Session("three", Ok(Request::Disconnect(None)))
    ));

    drop(one_tx);
    assert!(
        matches!(
            pick(&tap, &commands, &[], &requests, wait),
            Picked::Session("one", Err(session::Gone))
        ),
        "a session that let go is said to have"
    );
}

#[test]
fn the_tap_and_the_commands_are_told_apart_with_no_sessions() {
    let (tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
    let (cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
    let none: std::vec::Vec<(u8, Receiver<Asked>)> = std::vec::Vec::new();
    let wait = Duration::from_millis(50);

    tap_tx.send(1).unwrap();
    assert!(matches!(pick(&tap, &commands, &[], &none, wait), Picked::Tap(1)));

    cmd_tx.send(2).unwrap();
    assert!(matches!(pick(&tap, &commands, &[], &none, wait), Picked::Command(2)));

    // A channel gone is picked as gone every time until the caller
    // drops it from the set, as the loops do by stopping; so each
    // is seen gone on its own here.
    drop(tap_tx);
    assert!(matches!(pick(&tap, &commands, &[], &none, wait), Picked::TapGone));
    drop(cmd_tx);
    assert!(matches!(
        pick(&tap, &commands, &[], &none, wait),
        Picked::TapGone | Picked::CommandsGone
    ));
}

#[test]
fn the_commands_gone_is_said_while_the_tap_is_still_there() {
    let (_tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
    let (cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
    let none: std::vec::Vec<(u8, Receiver<Asked>)> = std::vec::Vec::new();
    drop(cmd_tx);
    assert!(matches!(
        pick(&tap, &commands, &[], &none, Duration::from_millis(50)),
        Picked::CommandsGone
    ));
}

#[test]
fn an_abort_wakes_the_thread_though_the_requests_of_its_session_are_not_admitted() {
    let (_tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
    let (_cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
    let (_one_tx, one) = crossbeam_channel::unbounded();
    let (two_tx, two) = crossbeam_channel::unbounded();
    let (three_tx, three) = crossbeam_channel::unbounded();
    let aborts = [("one", one), ("two", two)];
    let requests = [("three", three)];
    let wait = Duration::from_millis(50);

    let clear = Clear { cause: Cause::RemoteProcedure, diagnostic: 3 };
    two_tx.send(Some(clear)).unwrap();
    let picked = pick(&tap, &commands, &aborts, &requests, wait);
    assert!(matches!(picked, Picked::Aborted("two", Some(why)) if why == clear), "{picked:?}");

    three_tx.send(request()).unwrap();
    let picked = pick(&tap, &commands, &aborts, &requests, wait);
    assert!(matches!(picked, Picked::Session("three", Ok(Request::Data { .. }))), "{picked:?}");
}
