// SPDX-License-Identifier: ISC

use std::time::Duration;

use proptest::collection::vec;
use proptest::prelude::*;
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::time::Instant;

use super::*;
use crate::circuit::transport::pump_resized;
use crate::circuit::{Circuit, Close, Pumped, Received, pair};

const DELAY: Duration = Duration::from_millis(250);

fn gathering(limit: usize) -> Gathering {
    Gathering { limit: NonZeroUsize::new(limit).unwrap(), delay: DELAY }
}

struct Program {
    output: DuplexStream,
    caller: Circuit,
    started: Instant,
    _pumped: Pumped,
}

impl Program {
    fn started(gathering: Gathering) -> Self {
        let (ours, caller) = pair(4);
        let (near, output) = tokio::io::duplex(1024);
        let pumped = pump_resized(ours, near, Some(gathering), |_| {});
        Self { output, caller, started: Instant::now(), _pumped: pumped }
    }

    async fn sent(&mut self) -> (Duration, Received) {
        let received = self.caller.recv().await.unwrap();
        (self.started.elapsed(), received)
    }
}

fn data(bytes: &[u8]) -> Received {
    Received::Data(Bytes::copy_from_slice(bytes))
}

#[tokio::test(start_paused = true)]
async fn lines_written_within_the_delay_are_one_send_when_it_has_passed() {
    let mut program = Program::started(gathering(256));
    for line in ["one\r\n", "two\r\n", "three\r\n"] {
        program.output.write_all(line.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(program.sent().await, (DELAY, data(b"one\r\ntwo\r\nthree\r\n")));
}

#[tokio::test(start_paused = true)]
async fn output_over_the_limit_is_sent_at_once_in_full_packets_and_the_rest_after_the_delay() {
    let written: Vec<u8> = (0..600_u32).map(|n| n.to_le_bytes()[0]).collect();
    let mut program = Program::started(gathering(256));
    program.output.write_all(&written).await.unwrap();
    assert_eq!(program.sent().await, (Duration::ZERO, data(&written[..256])));
    assert_eq!(program.sent().await, (Duration::ZERO, data(&written[256..512])));
    assert_eq!(program.sent().await, (DELAY, data(&written[512..])));
}

#[tokio::test(start_paused = true)]
async fn output_that_reaches_the_limit_is_sent_without_waiting_for_the_delay() {
    let mut program = Program::started(gathering(8));
    program.output.write_all(b"1234").await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    program.output.write_all(b"5678").await.unwrap();
    assert_eq!(program.sent().await, (Duration::from_millis(10), data(b"12345678")));
}

#[tokio::test(start_paused = true)]
async fn what_is_held_when_the_program_closes_its_output_is_sent_at_once() {
    let mut program = Program::started(gathering(256));
    program.output.write_all(b"73").await.unwrap();
    program.output.shutdown().await.unwrap();
    assert_eq!(program.sent().await, (Duration::ZERO, data(b"73")));
    assert_eq!(program.sent().await, (Duration::ZERO, Received::Closed(Close::normal())));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn what_is_gathered_is_every_byte_in_order_in_packets_of_the_limit(
        reads in vec(vec(any::<u8>(), 1..600), 0..8),
        limit in 1_usize..300,
    ) {
        let mut held = Held::new(Some(gathering(limit)));
        let mut sent = Vec::new();
        for read in &reads {
            held.push(read);
            while let Some(packet) = held.ready() {
                prop_assert_eq!(packet.len(), limit);
                sent.extend_from_slice(&packet);
            }
        }
        let rest = held.rest().unwrap_or_default();
        prop_assert!(rest.len() < limit);
        sent.extend_from_slice(&rest);
        prop_assert_eq!(sent, reads.concat());
    }
}
