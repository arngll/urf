// SPDX-License-Identifier: ISC

use std::num::NonZeroUsize;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use urf::circuit::testing::Scripted;
use urf::circuit::{Circuit, Received, Sender, Sent, pair};
use urf::port::Ports;
use urf::station;
use urf::time::Clock;
use urf::transport::Protocol;
use urf_config::services::Address;
use urf_config::ttylink::{Operator, TtyLink};

use super::{Call, Port};
use stationd_session::tty::{Terminal, attach};
use urf_term::TtyWriter;

pub(crate) fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

pub(crate) fn port(slots: usize) -> Port {
    let config = TtyLink {
        addresses: vec![Address::Ax25 { id: id("KZ2X-4"), ports: Ports::Every }],
        operator: Operator {
            address: "127.0.0.1:9030".parse().unwrap(),
            callsign: "KZ2X".parse::<station::Callsign>().unwrap(),
            slots: NonZeroUsize::new(slots).unwrap(),
            busy: None,
            away: None,
        },
    };
    let at = "2026-10-16T18:05:00Z".parse().unwrap();
    Port::new(&config, &id("KZ2X"), &id("N7LEM"), Clock::fixed(at))
}

fn radio() -> Terminal {
    Terminal::radio()
}

pub(crate) struct End {
    pub(crate) circuit: Circuit,
    pub(crate) heard: Vec<u8>,
}

impl End {
    pub(crate) async fn hears(&mut self, expected: &[u8]) {
        let waited = tokio::time::timeout(Duration::from_secs(5), async {
            while self.heard.len() < expected.len() {
                match self.circuit.recv().await {
                    Received::Data(data) => self.heard.extend_from_slice(&data),
                    Received::Closed(_) => break,
                    _ => {}
                }
            }
        })
        .await;
        assert!(waited.is_ok(), "heard only {:?}", String::from_utf8_lossy(&self.heard));
        let heard: Vec<u8> = self.heard.drain(..expected.len().min(self.heard.len())).collect();
        assert_eq!(String::from_utf8_lossy(&heard), String::from_utf8_lossy(expected));
    }

    pub(crate) async fn is_hung_up(&mut self) {
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match self.circuit.recv().await {
                    Received::Data(data) => self.heard.extend_from_slice(&data),
                    Received::Closed(_) => return,
                    _ => {}
                }
            }
        })
        .await;
        assert!(closed.is_ok(), "still connected");
        assert_eq!(String::from_utf8_lossy(&self.heard), "");
    }

    pub(crate) async fn types(&self, text: &str) {
        self.circuit.send(Bytes::copy_from_slice(text.as_bytes())).await.unwrap();
    }
}

pub(crate) async fn operator(port: &Port) -> End {
    let (ours, theirs) = pair(32);
    if let Some(operator) = port.open(theirs).await {
        tokio::spawn(operator.operate());
    }
    End { circuit: ours, heard: Vec::new() }
}

pub(crate) fn calls(port: &Port, caller: &str) -> End {
    let (ours, theirs) = pair(32);
    let port = port.clone();
    let call = Call { caller: id(caller), protocol: Protocol::Ax25 };
    tokio::spawn(async move { port.answer(call, radio(), theirs).await });
    End { circuit: ours, heard: Vec::new() }
}

pub(crate) async fn answered(port: &Port, operator: &mut End, caller: &str) -> End {
    let mut call = calls(port, caller);
    call.hears(b"Welcome to TTY-Link at KZ2X\r").await;
    let notice = format!("\x07*** TTY-Link call from {caller} by AX.25 at 2026-10-16 18:05Z\r\n");
    operator.hears(notice.as_bytes()).await;
    call
}

struct Conversation {
    operator: End,
    to_operator: TtyWriter,
    call: End,
    to_caller: TtyWriter,
}

async fn conversation(port: &Port) -> Conversation {
    let (ours, theirs) = pair(32);
    let opened = port.open(theirs).await.unwrap();
    let slot = opened.slot;
    let to_operator = opened.attached.writer.clone();
    tokio::spawn(opened.operate());
    let mut operator = End { circuit: ours, heard: Vec::new() };
    let call = answered(port, &mut operator, "N0CALL").await;
    let to_caller = port.slots.typed(slot).await.unwrap();
    Conversation { operator, to_operator, call, to_caller }
}

pub(crate) async fn write_until_full(writer: &TtyWriter) -> String {
    let line = format!("{}\n", "x".repeat(4096));
    let mut written = String::new();
    while tokio::time::timeout(Duration::from_secs(1), writer.write_str(&line)).await.is_ok() {
        written.push_str(&line);
    }
    written
}

async fn settle() {
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_caller_with_nobody_connected_is_told_the_operator_is_away_and_hung_up_on() {
    let port = port(1);
    let mut call = calls(&port, "N0CALL");
    call.hears(b"The operator is away.  Leave mail for KZ2X at N7LEM.\r").await;
    call.is_hung_up().await;
}

#[tokio::test]
async fn a_caller_with_every_slot_taken_is_told_the_operator_is_busy_and_hung_up_on() {
    let port = port(1);
    let mut operator = operator(&port).await;
    let _first = answered(&port, &mut operator, "N0CALL").await;
    let mut second = calls(&port, "W1AW");
    second.hears(b"The operator is busy.  Leave mail for KZ2X at N7LEM.\r").await;
    second.is_hung_up().await;
}

#[tokio::test]
async fn a_caller_and_the_operator_each_hear_the_lines_the_other_types() {
    let port = port(1);
    let mut operator = operator(&port).await;
    let mut call = answered(&port, &mut operator, "N0CALL").await;
    operator.types("hello\r").await;
    operator.hears(b"hello\r\n").await;
    call.hears(b"hello\r").await;
    call.types("hi there\r").await;
    operator.hears(b"hi there\r\n").await;
}

#[tokio::test]
async fn a_line_too_long_is_not_relayed_and_whoever_typed_it_is_told() {
    let port = port(1);
    let mut operator = operator(&port).await;
    let mut call = answered(&port, &mut operator, "N0CALL").await;
    let long = "x".repeat(5000);
    call.types(&format!("{long}\rhi there\r")).await;
    call.hears(b"*** That line is too long and was not taken.\r").await;
    operator.hears(b"hi there\r\n").await;
    operator.types(&format!("{long}\rhello\r")).await;
    operator
        .hears(format!("{long}\r\n*** That line is too long and was not taken.\r\n").as_bytes())
        .await;
    call.hears(b"hello\r").await;
}

#[tokio::test]
async fn a_caller_hanging_up_tells_the_operator_and_frees_the_slot() {
    let port = port(1);
    let mut operator = operator(&port).await;
    let call = answered(&port, &mut operator, "N0CALL").await;
    call.circuit.disconnect();
    operator.hears(b"*** N0CALL disconnected\r\n").await;
    let _next = answered(&port, &mut operator, "W1AW").await;
}

#[tokio::test]
async fn the_operator_reads_the_line_a_caller_sent_just_before_hanging_up() {
    let port = port(1);
    let mut operator = operator(&port).await;
    let (ours, theirs) = pair(32);
    ours.send(Bytes::from_static(b"73\r")).await.unwrap();
    ours.disconnect();
    let attached = attach(theirs, radio());
    attached.hung_up.cancelled().await;
    let answered = port.slots.answer(attached.writer.clone()).await.unwrap();
    let call = Call { caller: id("N0CALL"), protocol: Protocol::Ax25 };
    port.talk(call, attached, answered).await;
    let heard = "\x07*** TTY-Link call from N0CALL by AX.25 at 2026-10-16 18:05Z\r\n\
                 73\r\n\
                 *** N0CALL disconnected\r\n";
    operator.hears(heard.as_bytes()).await;
}

#[tokio::test]
async fn a_caller_reads_the_line_the_operator_sent_just_before_hanging_up() {
    let port = port(1);
    let (ours, theirs) = pair(32);
    let mut end = End { circuit: ours, heard: Vec::new() };
    let operator = port.open(theirs).await.unwrap();
    let mut call = answered(&port, &mut end, "N0CALL").await;
    end.types("73\r").await;
    end.circuit.disconnect();
    operator.attached.hung_up.cancelled().await;
    operator.operate().await;
    call.hears(b"73\r*** The operator has left.\r").await;
    call.is_hung_up().await;
}

#[tokio::test]
async fn the_operator_closing_the_channel_tells_the_caller_and_hangs_up() {
    let port = port(1);
    let mut operator = operator(&port).await;
    let mut call = answered(&port, &mut operator, "N0CALL").await;
    operator.circuit.disconnect();
    call.hears(b"*** The operator has left.\r").await;
    call.is_hung_up().await;
    let mut late = calls(&port, "W1AW");
    late.hears(b"The operator is away.  Leave mail for KZ2X at N7LEM.\r").await;
}

#[tokio::test]
async fn a_channel_past_the_slots_is_closed() {
    let port = port(1);
    let _first = operator(&port).await;
    let mut second = operator(&port).await;
    second.hears(b"*** Every slot is open already.\r\n").await;
    second.is_hung_up().await;
}

#[tokio::test(start_paused = true)]
async fn the_operator_hanging_up_frees_the_slot_while_the_caller_reads_nothing() {
    let port = port(1);
    let mut first = conversation(&port).await;
    let unread = write_until_full(&first.to_caller).await;
    first.operator.types("hello\r").await;
    settle().await;
    first.operator.circuit.disconnect();
    settle().await;
    let mut operator = operator(&port).await;
    let _next = answered(&port, &mut operator, "W1AW").await;
    let heard = format!("{unread}*** The operator has left.\n").replace('\n', "\r");
    first.call.hears(heard.as_bytes()).await;
    first.call.is_hung_up().await;
}

#[tokio::test(start_paused = true)]
async fn a_caller_hanging_up_frees_the_slot_while_the_operator_reads_nothing() {
    let port = port(1);
    let mut first = conversation(&port).await;
    let unread = write_until_full(&first.to_operator).await;
    first.call.types("hello\r").await;
    settle().await;
    first.call.circuit.disconnect();
    settle().await;
    let mut next = calls(&port, "W1AW");
    next.hears(b"Welcome to TTY-Link at KZ2X\r").await;
    let heard = format!(
        "{unread}*** N0CALL disconnected\n\
         \x07*** TTY-Link call from W1AW by AX.25 at 2026-10-16 18:05Z\n"
    );
    first.operator.hears(heard.replace('\n', "\r\n").as_bytes()).await;
}

#[tokio::test(start_paused = true)]
async fn the_operator_leaving_with_lines_unread_ends_the_call_and_frees_the_slot() {
    let port = port(1);
    let mut first = conversation(&port).await;
    write_until_full(&first.to_operator).await;
    first.call.types("hello\r").await;
    settle().await;
    first.operator.circuit.disconnect();
    first.call.hears(b"*** The operator has left.\r").await;
    first.call.is_hung_up().await;
    let mut operator = operator(&port).await;
    let _next = answered(&port, &mut operator, "W1AW").await;
}

#[tokio::test(start_paused = true)]
async fn an_operator_who_reads_again_is_told_of_a_call_that_came_and_went_meanwhile() {
    let port = port(1);
    let mut first = conversation(&port).await;
    let unread = write_until_full(&first.to_operator).await;
    first.call.circuit.disconnect();
    settle().await;
    let mut missed = calls(&port, "W1AW");
    missed.hears(b"Welcome to TTY-Link at KZ2X\r").await;
    missed.circuit.disconnect();
    settle().await;
    let mut next = calls(&port, "K1ABC");
    next.hears(b"Welcome to TTY-Link at KZ2X\r").await;
    let heard = format!(
        "{unread}*** N0CALL disconnected\n\
         \x07*** TTY-Link call from W1AW by AX.25 at 2026-10-16 18:05Z\n\
         *** W1AW disconnected\n\
         \x07*** TTY-Link call from K1ABC by AX.25 at 2026-10-16 18:05Z\n"
    );
    first.operator.hears(heard.replace('\n', "\r\n").as_bytes()).await;
}

const DOWN: &str = "\n*** N7LEM: the station is shutting down in 1m\n";

#[tokio::test]
async fn both_ends_of_every_conversation_are_told_a_line_and_a_free_slot_is_not() {
    let port = port(3);
    let mut one = operator(&port).await;
    let mut first = answered(&port, &mut one, "N0CALL").await;
    let mut two = operator(&port).await;
    let mut second = answered(&port, &mut two, "W1AW").await;
    let mut free = operator(&port).await;
    assert_eq!(port.tell(DOWN).await, 2);
    for call in [&mut first, &mut second] {
        call.hears(b"\r*** N7LEM: the station is shutting down in 1m\r").await;
    }
    for operator in [&mut one, &mut two] {
        operator.hears(b"\r\n*** N7LEM: the station is shutting down in 1m\r\n").await;
    }
    free.circuit.disconnect();
    free.is_hung_up().await;
}

#[tokio::test(start_paused = true)]
async fn a_caller_who_reads_nothing_does_not_keep_the_operator_from_being_told() {
    let port = port(1);
    let mut talk = conversation(&port).await;
    let unread = write_until_full(&talk.to_caller).await;
    assert_eq!(port.tell(DOWN).await, 1);
    talk.operator.hears(DOWN.replace('\n', "\r\n").as_bytes()).await;
    talk.call.hears(format!("{unread}{DOWN}").replace('\n', "\r").as_bytes()).await;
}

#[tokio::test]
async fn a_port_that_takes_no_more_calls_says_when_its_last_conversation_is_over() {
    let port = port(2);
    let mut operator = operator(&port).await;
    let mut call = answered(&port, &mut operator, "N0CALL").await;
    assert_eq!(port.take_no_more().await, 1);
    let mut late = calls(&port, "W1AW");
    late.hears(b"The station is shutting down.\r").await;
    late.is_hung_up().await;
    let over = port.last_is_over();
    tokio::pin!(over);
    assert!(futures_util::poll!(&mut over).is_pending());
    operator.types("73\r").await;
    call.hears(b"73\r").await;
    call.circuit.disconnect();
    tokio::time::timeout(Duration::from_secs(5), over).await.expect("the conversation is over");
}

fn over_a_queue() -> (Circuit, mpsc::Receiver<Sent>, mpsc::Sender<Received>) {
    let (sent, to_send) = mpsc::channel(8);
    let (typed, script) = mpsc::channel(4);
    let sender = Sender::new(sent, CancellationToken::new());
    (Circuit::new(sender, Box::new(Scripted(script))), to_send, typed)
}

async fn sent_and_flushed(to_send: &mut mpsc::Receiver<Sent>, expected: &str) {
    let mut next = async || {
        let next = tokio::time::timeout(Duration::from_secs(5), to_send.recv()).await;
        next.expect("something is sent")
    };
    let data = next().await;
    assert!(matches!(&data, Some(Sent::Data(data)) if data == expected), "{data:?}");
    let flush = next().await;
    assert!(matches!(flush, Some(Sent::Flush(_))), "{flush:?}");
}

#[tokio::test]
async fn each_line_said_to_a_caller_is_flushed_and_nobody_waits_for_the_flush() {
    let port = port(1);
    let operator = operator(&port).await;
    let (circuit, mut to_caller, _typed) = over_a_queue();
    let call = Call { caller: id("N0CALL"), protocol: Protocol::Ax25 };
    let answering = port.clone();
    tokio::spawn(async move { answering.answer(call, radio(), circuit).await });
    sent_and_flushed(&mut to_caller, "Welcome to TTY-Link at KZ2X\r").await;
    for line in ["hello", "still there?"] {
        operator.types(&format!("{line}\r")).await;
        sent_and_flushed(&mut to_caller, &format!("{line}\r")).await;
    }
    assert_eq!(port.tell("The station is closing.\n").await, 1);
    sent_and_flushed(&mut to_caller, "The station is closing.\r").await;
}
