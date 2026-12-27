// SPDX-License-Identifier: ISC

use super::*;

impl Attachment {
    pub(crate) fn asked(&self) -> Result<Request, crossbeam_channel::TryRecvError> {
        self.down.try_recv().map(Request::from)
    }

    pub(crate) fn all_asked(&self) -> Vec<Request> {
        self.down.try_iter().map(Request::from).collect()
    }

    pub(crate) fn say(&self, received: Received) {
        drop(self.room().expect("a session").expect("room for another").send(received));
    }
}

impl Writer {
    /// Ask the link to put `data` on the wire.
    ///
    /// Blocks while the link is not ready for it -- that wait is the
    /// backpressure a writer should feel, and swallowing it would mean
    /// accepting data the radio cannot send.  Call it off the async
    /// runtime.
    pub(crate) fn send(&self, pid: Pid, data: Bytes) -> Result<(), Gone> {
        let mut waiting = data;
        loop {
            match self.try_send(pid, waiting) {
                Ok(()) => return Ok(()),
                Err(NotTaken::Full(data)) => waiting = data,
                Err(NotTaken::Gone) => return Err(Gone),
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

impl Session {
    pub(crate) fn figures(&self) -> Figures {
        self.reader.figures()
    }

    /// Take whatever the link has already said, without waiting.
    pub(crate) fn try_recv(&mut self) -> Option<Received> {
        self.read_now()
    }

    /// Ask the link to put `data` on the wire.
    ///
    /// Blocks while the link is not ready for it, which is the
    /// backpressure a writer should feel.  Call it off the async
    /// runtime.
    pub(crate) fn send(&self, pid: Pid, data: Bytes) -> Result<(), Gone> {
        self.writer.send(pid, data)
    }

    pub(crate) fn try_ask(&self, request: Request) -> Result<(), NotTaken<Request>> {
        self.writer.try_ask(request)
    }

    /// Ask the link to come down.
    pub(crate) fn disconnect(&self) -> Result<(), Gone> {
        self.writer.disconnect()
    }
}

impl Writer {
    pub(crate) fn clear(&self, clear: Clear) -> Result<(), Gone> {
        self.down.send(Request::Disconnect(Some(clear)).into()).map_err(|_| Gone)
    }
}

/// A data message, as the link passes it up.
fn data(info: &'static [u8]) -> Received {
    Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(info) }
}

/// Give the session `UP_CAPACITY` messages it does not read.
fn fill(attachment: &Attachment) {
    for _ in 0..UP_CAPACITY {
        attachment.room().unwrap().expect("room for another").send(data(b"x"));
    }
}

#[test]
fn a_session_with_room_takes_what_the_link_passes_up() {
    let (attachment, mut session) = attach();
    attachment
        .room()
        .unwrap()
        .expect("a new session has room")
        .send(Received::Connected(Established::Loopback));
    assert_eq!(session.try_recv(), Some(Received::Connected(Established::Loopback)));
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
    let told = std::time::Duration::from_secs(5);
    testkit::polled(told, || telling.is_finished().then_some(()))
        .expect("the link thread must not be held by a session that is not reading");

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
    assert_eq!(session.send(Pid::NoLayer3, Bytes::from_static(b"x")), Err(Gone));
}

impl From<(Reader, Writer)> for Session {
    fn from((reader, writer): (Reader, Writer)) -> Self {
        Self { reader, writer, rides: false }
    }
}

#[test]
fn a_session_is_given_at_once_all_it_had_not_read_and_then_why_its_link_ended() {
    let (attachment, mut session) = attach();
    fill(&attachment);
    attachment.finish(vec![Received::Reset(Reset::Remote), data(b"kept")], Closed::Timeout);
    for _ in 0..UP_CAPACITY {
        assert_eq!(session.try_recv(), Some(data(b"x")));
    }
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    assert_eq!(session.try_recv(), Some(data(b"kept")));
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Timeout)));
    assert_eq!(session.try_recv(), None);
}

#[tokio::test]
async fn a_session_knows_its_link_has_ended_before_it_has_read_that_it_has() {
    let (attachment, mut session) = attach();
    fill(&attachment);
    attachment.send_closed(Closed::Normal);
    session.ended().await;
    assert_eq!(session.recv().await, Some(data(b"x")));
}

#[test]
fn the_figures_say_why_a_link_ended_and_give_no_timers_while_its_session_has_data_to_read() {
    let (attachment, mut session) = attach();
    let ended = Figures { resets: 3, closed: Some(Closed::Timeout), ..Figures::default() };
    let call = NetromCall { t1: Some(Instant::now()), tries: 5, ..NetromCall::default() };
    let figures = Figures { call: Some(Call::Netrom(call)), closed: None, ..ended };
    attachment.report_figures(figures);
    fill(&attachment);
    assert_eq!(session.figures(), figures);
    attachment.finish(vec![data(b"kept")], Closed::Timeout);
    assert_eq!(session.figures(), ended);
    assert_eq!(session.try_recv(), Some(data(b"x")));
}

#[tokio::test]
async fn a_writer_waits_for_room_until_the_link_has_taken_something() {
    use futures_util::FutureExt;
    let (attachment, session) = attach();
    let (_reader, writer) = session.split();
    let asks = || Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"x") };
    for _ in 0..DOWN_CAPACITY {
        writer.room().now_or_never().expect("room").unwrap().ask(asks()).unwrap();
    }
    assert!(writer.room().now_or_never().is_none());
    assert_eq!(attachment.asked(), Ok(asks()));
    writer.room().now_or_never().expect("room for one more").unwrap().ask(asks()).unwrap();

    let waiting = writer.room();
    drop(attachment);
    let room = waiting.now_or_never().expect("a link that has gone is not waited for");
    assert_eq!(room.map(|_| ()), Err(Gone));
}

#[test]
fn a_write_sent_at_once_does_not_take_the_room_another_was_given() {
    use futures_util::FutureExt;
    let (_attachment, session) = attach();
    let (_reader, writer) = session.split();
    let write = Bytes::from_static(b"x");
    let room = writer.room().now_or_never().expect("room").unwrap();
    for _ in 1..DOWN_CAPACITY {
        assert_eq!(writer.try_send(Pid::NoLayer3, write.clone()), Ok(()));
    }
    assert_eq!(writer.try_send(Pid::NoLayer3, write.clone()), Err(NotTaken::Full(write.clone())));
    assert_eq!(room.ask(Request::Data { pid: Pid::NoLayer3, data: write }), Ok(()));
}

#[test]
fn a_request_put_back_comes_before_what_was_asked_later_and_keeps_its_slot() {
    use futures_util::FutureExt;
    let (attachment, session) = attach();
    let (_reader, writer) = session.split();
    let write = |info: &'static [u8]| (Pid::NoLayer3, Bytes::from_static(info));
    let asked = |info| {
        let (pid, data) = write(info);
        Request::Data { pid, data }
    };
    for (pid, data) in [write(b"a"), write(b"b"), write(b"c")] {
        writer.try_send(pid, data).unwrap();
    }
    let mut waiting = attachment.take_waiting();
    assert_eq!(waiting.len(), 3);
    assert_eq!(Request::from(waiting.remove(0)), asked(b"a"));
    attachment.put_back(waiting);
    for _ in 0..DOWN_CAPACITY - 2 {
        let (pid, data) = write(b"d");
        writer.try_send(pid, data).unwrap();
    }
    assert!(writer.room().now_or_never().is_none());
    let next = || attachment.requests().try_recv().map(Request::from);
    assert_eq!([next(), next(), next()], [Ok(asked(b"b")), Ok(asked(b"c")), Ok(asked(b"d"))]);
}

#[test]
fn an_abort_does_not_wait_behind_what_the_session_wrote() {
    let (attachment, session) = attach();
    let (_reader, writer) = session.split();
    for _ in 0..DOWN_CAPACITY {
        writer.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    }
    let clear = Clear { cause: Cause::RemoteProcedure, diagnostic: 3 };
    writer.abort(Some(clear));
    assert_eq!(attachment.aborts().try_recv(), Ok(Some(clear)));
    let written = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"x") };
    assert!(attachment.all_asked().iter().all(|asked| *asked == written), "it is asked once");
}

#[test]
fn a_link_with_no_room_for_a_write_is_asked_to_come_down_at_once_and_after_the_writes() {
    let (attachment, session) = attach();
    let (_reader, writer) = session.split();
    let write = Bytes::from_static(b"x");
    for _ in 0..DOWN_CAPACITY {
        writer.try_send(Pid::NoLayer3, write.clone()).unwrap();
    }
    assert_eq!(writer.try_send(Pid::NoLayer3, write.clone()), Err(NotTaken::Full(write.clone())));
    let asking = std::thread::spawn(move || writer.disconnect());
    testkit::polled(std::time::Duration::from_secs(5), || asking.is_finished().then_some(()))
        .expect("asking for a disconnect waits for no room");
    assert_eq!(asking.join().unwrap(), Ok(()));

    let mut expected: Vec<Request> = (0..DOWN_CAPACITY)
        .map(|_| Request::Data { pid: Pid::NoLayer3, data: write.clone() })
        .collect();
    expected.push(Request::Disconnect(None));
    assert_eq!(attachment.all_asked(), expected);
}

#[test]
fn a_session_that_hangs_up_on_a_link_with_no_room_still_has_its_cause_heard() {
    let (attachment, session) = attach();
    for _ in 0..DOWN_CAPACITY {
        session.writer.try_send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    }
    let clear = Clear { cause: Cause::RemoteProcedure, diagnostic: 3 };
    session.hang_up(Some(clear));
    assert_eq!(attachment.all_asked().last(), Some(&Request::Disconnect(Some(clear))));
}

#[test]
fn a_session_is_known_to_be_leaving_before_what_it_wrote_is_read() {
    let (attachment, session) = attach();
    let (_reader, writer) = session.split();
    writer.try_send(Pid::NoLayer3, Bytes::from_static(b"unread")).unwrap();
    assert!(!attachment.leaving());
    writer.disconnect().unwrap();
    assert!(attachment.leaving());

    let (attachment, session) = attach();
    session.hang_up(None);
    assert!(attachment.leaving());

    let (attachment, session) = attach();
    drop(session);
    assert!(attachment.leaving());
}
