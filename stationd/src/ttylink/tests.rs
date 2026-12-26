// SPDX-License-Identifier: ISC

use std::num::NonZeroUsize;
use std::time::Duration;

use bytes::Bytes;
use urf::circuit::{Circuit, Received, pair};
use urf::port::Ports;
use urf::station;
use urf::time::Clock;
use urf::transport::Protocol;
use urf_config::services::Address;
use urf_config::ttylink::{Operator, TtyLink};

use super::{Call, Port};
use stationd_session::tty::{Terminal, attach};

pub(super) fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

pub(super) fn port(slots: usize) -> Port {
    let config = TtyLink {
        addresses: vec![Address::Ax25 { id: id("KZ2X-4"), ports: Ports::Every }],
        operator: Operator {
            address: "127.0.0.1:9030".parse().unwrap(),
            callsign: station::Callsign::new("KZ2X").unwrap(),
            slots: NonZeroUsize::new(slots).unwrap(),
            busy: None,
            away: None,
        },
    };
    let at = "2026-10-16T18:05:00Z".parse().unwrap();
    Port::new(&config, &id("KZ2X"), &id("N7LEM"), Clock::fixed(at))
}

fn radio() -> Terminal {
    Terminal::radio(Duration::from_millis(20))
}

pub(super) struct End {
    pub(super) circuit: Circuit,
    pub(super) heard: Vec<u8>,
}

impl End {
    pub(super) async fn hears(&mut self, expected: &[u8]) {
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

    pub(super) async fn is_hung_up(&mut self) {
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

    pub(super) async fn types(&self, text: &str) {
        self.circuit.send(Bytes::copy_from_slice(text.as_bytes())).await.unwrap();
    }
}

async fn operator(port: &Port) -> End {
    let (ours, theirs) = pair(32);
    if let Some(operator) = port.open(theirs).await {
        tokio::spawn(operator.operate());
    }
    End { circuit: ours, heard: Vec::new() }
}

fn calls(port: &Port, caller: &str) -> End {
    let (ours, theirs) = pair(32);
    let port = port.clone();
    let call = Call { caller: id(caller), protocol: Protocol::Ax25 };
    tokio::spawn(async move { port.answer(call, radio(), theirs).await });
    End { circuit: ours, heard: Vec::new() }
}

async fn answered(port: &Port, operator: &mut End, caller: &str) -> End {
    let mut call = calls(port, caller);
    call.hears(b"Welcome to TTY-Link at KZ2X\r").await;
    let notice = format!("\x07*** TTY-Link call from {caller} by AX.25 at 2026-10-16 18:05Z\r\n");
    operator.hears(notice.as_bytes()).await;
    call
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
    let echoed = "x".repeat(4097);
    operator
        .hears(format!("{echoed}\r\n*** That line is too long and was not taken.\r\n").as_bytes())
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
