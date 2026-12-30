// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use stationd_session::session::internet_terminal;
use stationd_session::tty;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use urf::circuit::testing::Scripted;
use urf::circuit::{self, IdleLimit, Outbound, Outgoing, Received, Sent};
use urf_mail::message;

use super::*;
use crate::session::IdleTime;
use crate::session::mock_io::MockIo;
use crate::test_util::{OnePacketEvery, state_limited_to, test_state, within_an_hour};

type Lines = Arc<Mutex<Vec<BString>>>;
type Shown = Arc<Mutex<Vec<(String, u64)>>>;

struct Greeter {
    stack: CommandStack,
    says: Vec<Response>,
    hears: Option<String>,
    typed: Lines,
    shown: Shown,
    began: Instant,
}

impl Greeter {
    fn new() -> Self {
        Self::saying(Vec::new())
    }

    fn saying(says: Vec<Response>) -> Self {
        Self {
            stack: CommandStack::new(Vec::new()),
            says,
            hears: None,
            typed: Lines::default(),
            shown: Shown::default(),
            began: Instant::now(),
        }
    }
}

#[async_trait]
impl LineUi for Greeter {
    type Collect = std::convert::Infallible;

    fn stack(&self) -> &CommandStack {
        &self.stack
    }

    async fn greeting(&mut self, _state: &State) -> Option<String> {
        Some("Hello\n".to_owned())
    }

    fn prompt(&self, _state: &State) -> String {
        "> ".to_owned()
    }

    async fn process_line(&mut self, line: &BStr, _state: &mut State) -> Vec<Response> {
        self.typed.lock().unwrap().push(line.to_owned());
        std::mem::take(&mut self.says)
    }

    async fn shown(&mut self, name: &message::Name, _state: &State) {
        self.shown.lock().unwrap().push((name.to_string(), self.began.elapsed().as_secs()));
    }

    fn to_collect(&mut self) -> Option<Self::Collect> {
        None
    }

    fn begin(&self, collect: &Self::Collect) -> Vec<Response> {
        match *collect {}
    }

    async fn collected(
        &mut self,
        collect: &mut Self::Collect,
        _line: &BStr,
        _state: &mut State,
    ) -> Collected {
        match *collect {}
    }

    async fn aside(&mut self, _state: &State) -> Aside {
        match &self.hears {
            Some(frame) => Aside::Say(frame.clone()),
            None => std::future::pending().await,
        }
    }
}

async fn seconds_until_timeout(outbound: Option<Arc<dyn Outbound>>) -> u64 {
    let mut io = MockIo::new();
    let _user = io.feed();
    let mut state = test_state().carried_by(outbound);
    state.idle_limit = IdleLimit::After(Duration::from_secs(300));
    let began = Instant::now();
    assert_eq!(LineMode::new(Greeter::new()).run(io.tty(), &mut state).await, None);
    assert_eq!(io.take_output().await, ["Hello\n", "> ", "Timeout\n"]);
    began.elapsed().as_secs()
}

#[tokio::test(start_paused = true)]
async fn a_session_is_idle_for_its_limit_after_the_last_of_its_output_is_acknowledged() {
    let slow =
        OnePacketEvery { interval: Duration::from_secs(60), packets: 10, began: Instant::now() };
    assert_eq!(seconds_until_timeout(Some(Arc::new(slow))).await, 900);
}

#[tokio::test(start_paused = true)]
async fn output_that_does_not_move_does_not_keep_a_session_from_going_idle() {
    let stuck = OnePacketEvery {
        interval: Duration::from_secs(86_400),
        packets: 10,
        began: Instant::now(),
    };
    assert_eq!(seconds_until_timeout(Some(Arc::new(stuck))).await, 300);
}

#[tokio::test(start_paused = true)]
async fn a_session_with_no_circuit_of_its_own_goes_idle_at_its_limit() {
    assert_eq!(seconds_until_timeout(None).await, 300);
}

#[tokio::test(start_paused = true)]
async fn a_session_ends_at_the_limit_of_its_station() {
    let mut io = MockIo::new();
    let _user = io.feed();
    let mut state = state_limited_to(IdleLimit::After(Duration::from_secs(1800)));
    let began = Instant::now();
    assert_eq!(LineMode::new(Greeter::new()).run(io.tty(), &mut state).await, None);
    assert_eq!(io.take_output().await, ["Hello\n", "> ", "Timeout\n"]);
    assert_eq!(began.elapsed().as_secs(), 1800);
}

async fn stays_until_its_caller_leaves_a_day_later(mut state: State) {
    let mut io = MockIo::new();
    let user = io.feed();
    let began = Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(86_400)).await;
        drop(user);
    });
    assert_eq!(LineMode::new(Greeter::new()).run(io.tty(), &mut state).await, None);
    assert_eq!(io.take_output().await, ["Hello\n", "> "]);
    assert_eq!(began.elapsed().as_secs(), 86_400);
}

#[tokio::test(start_paused = true)]
async fn a_session_at_a_station_with_no_limit_stays_until_its_caller_leaves() {
    stays_until_its_caller_leaves_a_day_later(state_limited_to(IdleLimit::Never)).await;
}

#[tokio::test(start_paused = true)]
async fn a_session_whose_limit_was_turned_off_stays_until_its_caller_leaves() {
    let mut state = test_state();
    state.apply_idletime(IdleTime::Never);
    stays_until_its_caller_leaves_a_day_later(state).await;
}

#[tokio::test]
async fn a_line_too_long_is_not_taken_and_the_next_one_is() {
    let long = "x".repeat(5000);
    let mut io = MockIo::with_input(vec![long.as_str(), "next"]);
    let greeter = Greeter::saying(vec![Response::Output("taken\n".into())]);
    assert_eq!(LineMode::new(greeter).run(io.tty(), &mut test_state()).await, None);
    assert_eq!(
        io.take_output().await,
        ["Hello\n", "> ", "*** That line is too long and was not taken.\n", "taken\n", "> "]
    );
}

#[tokio::test]
async fn ctrl_c_at_the_prompt_stays_in_the_line_it_was_typed_in() {
    let mut io = MockIo::with_input(vec!["NODES\x03 *"]);
    let greeter = Greeter::new();
    let typed = Arc::clone(&greeter.typed);
    assert_eq!(LineMode::new(greeter).run(io.tty(), &mut test_state()).await, None);
    assert_eq!(*typed.lock().unwrap(), ["NODES\x03 *"]);
}

#[tokio::test(start_paused = true)]
async fn a_line_too_long_is_activity() {
    let mut io = MockIo::new();
    let user = io.feed();
    let mut state = test_state();
    state.idle_limit = IdleLimit::After(Duration::from_secs(300));
    let began = Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(200)).await;
        user.send(Bytes::from("x".repeat(5000) + "\r")).await.unwrap();
        std::future::pending::<()>().await;
    });
    assert_eq!(LineMode::new(Greeter::new()).run(io.tty(), &mut state).await, None);
    assert_eq!(began.elapsed().as_secs(), 500);
}

async fn time_to_end(greeter: Greeter, io: &mut MockIo) -> Duration {
    let mut state = test_state();
    state.idle_limit = IdleLimit::After(Duration::from_secs(300));
    let mut mode = LineMode::new(greeter);
    let began = Instant::now();
    assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
    began.elapsed()
}

#[tokio::test(start_paused = true)]
async fn a_caller_who_takes_none_of_the_frames_listen_prints_goes_idle_at_the_limit() {
    let mut io = MockIo::taking_nothing();
    let _user = io.feed();
    let listening = Greeter { hears: Some("N7LEM>VK2DOT\n".to_owned()), ..Greeter::new() };
    assert_eq!(time_to_end(listening, &mut io).await.as_secs(), 300);
}

#[tokio::test(start_paused = true)]
async fn a_relayed_session_is_idle_from_the_last_write_its_terminal_made_room_for() {
    const WRITES: u64 = 43;
    const HELD_BY_THE_TERMINAL: u64 = 33;
    let mut io = MockIo::taking_a_write_every(Duration::from_secs(10));
    io.push_input("LIST");
    let _user = io.feed();
    let lines = (0..40).map(|_| Response::Output("line\n".into())).collect();
    let ended = time_to_end(Greeter::saying(lines), &mut io).await;
    assert_eq!(ended.as_secs(), (WRITES - HELD_BY_THE_TERMINAL) * 10 + 300);
}

struct ResetAfter {
    time: Duration,
    began: Instant,
}

#[async_trait]
impl Outbound for ResetAfter {
    async fn outgoing(&self) -> Result<Outgoing, circuit::Error> {
        let reset = self.began.elapsed() >= self.time;
        Ok(Outgoing {
            sent: 8,
            accepted: 8,
            unsent: 0,
            unacknowledged: u32::from(!reset),
            resets: u64::from(reset),
        })
    }
}

struct Gone;

#[async_trait]
impl Outbound for Gone {
    async fn outgoing(&self) -> Result<Outgoing, circuit::Error> {
        Err(circuit::Error::Disconnected)
    }
}

async fn read_two(outbound: Option<Arc<dyn Outbound>>) -> (Vec<(String, u64)>, Vec<String>) {
    let message = |number: u32| {
        let name = message::testing::name(format!("WX/{number}"));
        Response::Message(name, format!("message {number}\n").into())
    };
    let greeter = Greeter::saying(vec![message(1), message(2)]);
    let shown = greeter.shown.clone();
    let mut io = MockIo::new();
    io.push_input("R 1 2");
    let _user = io.feed();
    let mut state = test_state().carried_by(outbound);
    state.idle_limit = IdleLimit::After(Duration::from_secs(300));
    assert_eq!(LineMode::new(greeter).run(io.tty(), &mut state).await, None);
    let shown = shown.lock().unwrap().clone();
    (shown, io.take_output().await)
}

#[tokio::test(start_paused = true)]
async fn a_message_is_shown_once_the_far_end_has_acknowledged_it() {
    let slow =
        OnePacketEvery { interval: Duration::from_secs(60), packets: 2, began: Instant::now() };
    let (shown, output) = read_two(Some(Arc::new(slow))).await;
    assert_eq!(shown, [("/WX/1".to_owned(), 120), ("/WX/2".to_owned(), 120)]);
    assert_eq!(output, ["Hello\n", "> ", "message 1\n", "message 2\n", "> ", "Timeout\n"]);
}

#[tokio::test(start_paused = true)]
async fn a_message_that_does_not_reach_the_far_end_is_not_shown() {
    let stuck =
        OnePacketEvery { interval: Duration::from_secs(86_400), packets: 2, began: Instant::now() };
    let (shown, output) = read_two(Some(Arc::new(stuck))).await;
    assert_eq!(shown, []);
    assert_eq!(output, ["Hello\n", "> ", "message 1\n", "Timeout\n"]);
}

#[tokio::test(start_paused = true)]
async fn a_message_is_not_shown_when_a_reset_discarded_it_and_the_one_after_the_reset_is() {
    let reset = ResetAfter { time: Duration::from_secs(60), began: Instant::now() };
    let (shown, output) = read_two(Some(Arc::new(reset))).await;
    assert_eq!(shown, [("/WX/2".to_owned(), 60)]);
    assert_eq!(output, ["Hello\n", "> ", "message 1\n", "message 2\n", "> ", "Timeout\n"]);
}

#[tokio::test(start_paused = true)]
async fn a_message_is_not_shown_when_its_circuit_has_gone() {
    let (shown, output) = read_two(Some(Arc::new(Gone))).await;
    assert_eq!(shown, []);
    assert_eq!(output, ["Hello\n", "> ", "message 1\n", "message 2\n", "> ", "Timeout\n"]);
}

#[tokio::test(start_paused = true)]
async fn a_message_sent_through_a_relay_is_shown_once_it_is_flushed() {
    let (shown, output) = read_two(None).await;
    assert_eq!(shown, [("/WX/1".to_owned(), 0), ("/WX/2".to_owned(), 0)]);
    assert_eq!(output, ["Hello\n", "> ", "message 1\n", "message 2\n", "> ", "Timeout\n"]);
}

struct Caller {
    circuit: circuit::Circuit,
}

impl Caller {
    async fn hears(&mut self, expected: &str) {
        let mut heard = Vec::new();
        while heard.len() < expected.len() {
            match self.circuit.recv().await {
                Received::Data(data) => heard.extend_from_slice(&data),
                other => panic!("{other:?} after {heard:?}"),
            }
        }
        assert_eq!(String::from_utf8(heard).unwrap(), expected);
    }

    async fn reads_a_message(&mut self) {
        self.hears("Hello\r\n> ").await;
        self.circuit.send(Bytes::from_static(b"R 1\r")).await.unwrap();
    }
}

async fn relayed(caller: impl AsyncFnOnce(Caller)) -> Vec<(String, u64)> {
    let name = message::testing::name("WX/1");
    let greeter = Greeter::saying(vec![Response::Message(name, "message 1\n".into())]);
    let shown = greeter.shown.clone();
    let (near, far) = circuit::pair(32);
    let attached = tty::attach(near, internet_terminal(true));
    let mut tty = Tty::new(attached.reader, attached.writer);
    let mut state = test_state();
    let mut mode = LineMode::new(greeter);
    let (left, ()) = tokio::join!(mode.run(&mut tty, &mut state), caller(Caller { circuit: far }));
    assert_eq!(left, None);
    shown.lock().unwrap().clone()
}

#[tokio::test(start_paused = true)]
async fn a_message_the_callers_connection_has_taken_is_shown() {
    let shown = relayed(async |mut caller| {
        caller.reads_a_message().await;
        caller.hears("message 1\r\n> ").await;
    });
    assert_eq!(shown.await, [("/WX/1".to_owned(), 0)]);
}

#[tokio::test(start_paused = true)]
async fn a_message_still_queued_when_the_callers_connection_breaks_is_not_shown() {
    let shown = relayed(async |mut caller| {
        caller.reads_a_message().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    assert_eq!(shown.await, []);
}

async fn next_sent(to_send: &mut mpsc::Receiver<Sent>) -> String {
    match to_send.recv().await {
        Some(Sent::Data(data)) => String::from_utf8(data.to_vec()).unwrap(),
        Some(Sent::Flush(written)) => {
            let _ = written.send(());
            "(flush)".to_owned()
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_listing_the_circuit_takes_slowly_is_flushed_only_behind_the_prompt_that_follows_it() {
    let (sent, mut to_send) = mpsc::channel(1);
    let (typed, script) = mpsc::channel(4);
    let sender = circuit::Sender::new(sent, CancellationToken::new());
    let near = circuit::Circuit::new(sender, Box::new(Scripted(script)));
    let attached = tty::attach(near, tty::Terminal::radio());
    let mut tty = Tty::new(attached.reader, attached.writer);
    let lines = (0..40).map(|_| Response::Output("line\n".into())).collect();
    let mut mode = LineMode::new(Greeter::saying(lines));
    let mut state = test_state();
    let reads = async {
        for expected in ["Hello\r", "> ", "(flush)"] {
            assert_eq!(next_sent(&mut to_send).await, expected);
        }
        typed.send(Received::Data(Bytes::from_static(b"LIST\r"))).await.unwrap();
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(next_sent(&mut to_send).await, "line\r");
        }
        for expected in ["> ", "(flush)"] {
            assert_eq!(next_sent(&mut to_send).await, expected);
        }
    };
    tokio::select! {
        left = mode.run(&mut tty, &mut state) => panic!("{left:?}"),
        read = tokio::time::timeout(Duration::from_secs(250), reads) => read.unwrap(),
    }
}
