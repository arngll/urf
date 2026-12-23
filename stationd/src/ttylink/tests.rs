// SPDX-License-Identifier: ISC

use std::num::NonZeroUsize;
use std::time::Duration;

use bytes::Bytes;
use urf::circuit::{Circuit, pair};
use urf::config::services::{Address, Ports};
use urf::config::ttylink::{Operator, TtyLink};
use urf::transport::Protocol;
use urf::tty::{Charset, LineEnding, Mode};
use urf::types::circuit::Received;
use urf::types::station;
use urf::types::time::Clock;

use super::{Call, Port};
use crate::session::Terminal;

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn port(slots: usize) -> Port {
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
    let config = urf::tty::Config {
        echo: None,
        line_ending: LineEnding::Cr,
        mode: Mode::Cooked,
        charset: Charset::Ascii,
    };
    Terminal { config, hold: Duration::from_millis(20) }
}

struct End {
    circuit: Circuit,
    heard: Vec<u8>,
}

impl End {
    async fn hears(&mut self, expected: &[u8]) {
        let waited = tokio::time::timeout(Duration::from_secs(5), async {
            while self.heard.len() < expected.len() {
                match self.circuit.recv().await {
                    Ok(Received::Data(data)) => self.heard.extend_from_slice(&data),
                    Ok(Received::Closed(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
        assert!(waited.is_ok(), "heard only {:?}", String::from_utf8_lossy(&self.heard));
        let heard: Vec<u8> = self.heard.drain(..expected.len().min(self.heard.len())).collect();
        assert_eq!(String::from_utf8_lossy(&heard), String::from_utf8_lossy(expected));
    }

    async fn is_hung_up(&mut self) {
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match self.circuit.recv().await {
                    Ok(Received::Data(data)) => self.heard.extend_from_slice(&data),
                    Ok(Received::Closed(_)) | Err(_) => return,
                    Ok(_) => {}
                }
            }
        })
        .await;
        assert!(closed.is_ok(), "still connected");
        assert_eq!(String::from_utf8_lossy(&self.heard), "");
    }

    async fn types(&self, text: &str) {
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
async fn a_caller_hanging_up_tells_the_operator_and_frees_the_slot() {
    let port = port(1);
    let mut operator = operator(&port).await;
    let call = answered(&port, &mut operator, "N0CALL").await;
    call.circuit.disconnect();
    operator.hears(b"*** N0CALL disconnected\r\n").await;
    let _next = answered(&port, &mut operator, "W1AW").await;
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
