// SPDX-License-Identifier: MIT

use super::*;

/// A data message, as the link passes it up.
fn data(info: &'static [u8]) -> Received {
    Received::Data {
        pid: Pid::NoLayer3,
        data: Bytes::from_static(info),
    }
}

/// Give the session `UP_CAPACITY` messages it does not read.
fn fill(attachment: &Attachment) {
    for _ in 0..UP_CAPACITY {
        attachment
            .room()
            .unwrap()
            .expect("room for another")
            .send(data(b"x"));
    }
}

#[test]
fn a_session_with_room_takes_what_the_link_passes_up() {
    let (attachment, mut session) = attach();
    attachment
        .room()
        .unwrap()
        .expect("a new session has room")
        .send(Received::Connected);
    assert_eq!(session.try_recv(), Some(Received::Connected));
}

#[test]
fn a_session_that_stops_reading_runs_out_of_room() {
    let (attachment, _session) = attach();
    fill(&attachment);
    // The link thread will now leave data in the receive window,
    // which is what makes the peer see RNR.
    assert!(attachment.room().unwrap().is_none());
}

#[test]
fn a_full_channel_is_not_reported_as_delivered() {
    let (attachment, mut session) = attach();
    fill(&attachment);
    assert!(
        attachment.room().unwrap().is_none(),
        "a message the session cannot take is not delivered, and the link must know"
    );
    for _ in 0..UP_CAPACITY {
        assert_eq!(session.try_recv(), Some(data(b"x")));
    }
    assert_eq!(session.try_recv(), None);
}

#[test]
fn closed_reaches_a_session_that_has_stopped_reading_without_waiting() {
    let (attachment, mut session) = attach();
    fill(&attachment);
    assert!(attachment.room().unwrap().is_none());

    // The link is going down and the session has not read a thing.
    // Closed is the last thing the link says, and the link thread
    // has timers to run: it may not wait for the session.
    let telling = std::thread::spawn(move || attachment.send_closed(Closed::Normal));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        telling.is_finished(),
        "the link thread must not be held by a session that is not reading"
    );

    // Nor is Closed lost: it is there after the data, when the
    // session does read.
    for _ in 0..UP_CAPACITY {
        assert_eq!(session.try_recv(), Some(data(b"x")));
    }
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
    assert_eq!(session.try_recv(), None);
}

#[test]
fn a_departed_session_is_reported_so_the_link_can_end() {
    let (attachment, session) = attach();
    drop(session);
    assert!(attachment.room().is_err());
}

#[test]
fn a_departed_link_is_reported_to_the_writer() {
    let (attachment, session) = attach();
    drop(attachment);
    assert_eq!(session.disconnect(), Err(Gone));
    assert_eq!(
        session.send(Pid::NoLayer3, Bytes::from_static(b"x")),
        Err(Gone)
    );
}
