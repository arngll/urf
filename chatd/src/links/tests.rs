// SPDX-License-Identifier: ISC

use std::os::fd::AsFd;
use std::time::Duration;

use bytes::Bytes;
use urf::packet::double::example::{
    ax25_caller, ax25_established, handed_ax25, handed_rose, node_identity, rose_caller,
    rose_established,
};
use urf::packet::double::{Double, Recorder, connection};
use urf::rose::wire::{Caller, Party};
use urf::service::passing::{Passer, pair};
use urf::telemetry::testing::{keep_warnings, warnings_about};
use urf::time::Clock;

use super::*;
use crate::test_util::{config, served};

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);
const WITHIN: Duration = Duration::from_secs(20);
const GREETING: &str = concat!("[BPQChatServer-unode-", env!("CARGO_PKG_VERSION"), "]\r");

struct Chatd {
    double: Double,
    packetd: Recorder,
    passer: Passer,
    _directory: tempfile::TempDir,
}

async fn chatd(stanza: &str) -> Chatd {
    let directory = tempfile::tempdir().unwrap();
    let served = served(&config(directory.path(), stanza), None, &Clock::fixed(NOW)).await;
    let (passer, taken) = pair().unwrap();
    tokio::spawn(answer(served.conferences, Passed::over(taken).unwrap()));
    let (double, packetd) = Double::recording();
    packetd.identity_as(node_identity());
    packetd.circuits_as(Some(ax25_established()));
    Chatd { double, packetd, passer, _directory: directory }
}

impl Chatd {
    fn is_passed(&self, number: u64) {
        let call = connection(self.double.clone(), Some(handed_ax25(ax25_caller())));
        self.passer.pass(number, call.as_fd()).unwrap();
    }

    async fn sends(&self, expected: &[u8]) {
        soon("chatd speaks", || self.packetd.written(0).concat().starts_with(expected)).await;
    }
}

async fn soon(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WITHIN;
    while !ready() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_chat_partners_call_is_answered_and_greeted_as_a_link() {
    let chatd = chatd("chat {\n    link {\n        remote \"W1AW-5\"\n    }\n}\n").await;
    chatd.is_passed(1);
    chatd.sends(GREETING.as_bytes()).await;
    assert_eq!(chatd.packetd.answers().len(), 1);
    assert_eq!(chatd.packetd.disconnects(0), 0);
}

#[tokio::test]
async fn a_convers_partners_call_is_answered_and_its_host_is_greeted_in_turn() {
    let chatd = chatd("convers {\n    host \"n7lem\"\n    link \"W1AW-5\"\n}\n").await;
    chatd.is_passed(2);
    soon("the call is answered", || chatd.packetd.answers().len() == 1).await;
    chatd.packetd.send_on(0, Bytes::from_static(b"/\xff\x80HOST w1aw 1.0\r"));
    chatd.sends(b"/\xff\x80HOST n7lem 1.0").await;
}

#[tokio::test]
async fn a_call_from_a_station_with_no_link_is_disconnected() {
    let chatd = chatd("chat {\n    link {\n        remote \"VK2DOT\"\n    }\n}\n").await;
    chatd.is_passed(1);
    soon("the circuit is disconnected", || chatd.packetd.disconnects(0) == 1).await;
    assert_eq!(chatd.packetd.written(0), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_call_for_a_conference_that_is_not_run_is_not_answered() {
    let chatd = chatd("chat {\n    link {\n        remote \"W1AW-5\"\n    }\n}\n").await;
    chatd.is_passed(2);
    chatd.is_passed(3);
    chatd.is_passed(1);
    chatd.sends(GREETING.as_bytes()).await;
    assert_eq!(chatd.packetd.answers().len(), 1);
}

#[tokio::test]
async fn a_rose_caller_that_gives_no_ax25_address_is_disconnected() {
    keep_warnings();
    let chatd = chatd("chat {\n    link {\n        remote \"W1AW-5\"\n    }\n}\n").await;
    chatd.packetd.rose_circuits_as(Some(rose_established()));
    let remote = Party { ax25: None, ..rose_caller().remote };
    let caller = Caller { remote, ..rose_caller() };
    let call = connection(chatd.double.clone(), Some(handed_rose(caller)));
    chatd.passer.pass(1, call.as_fd()).unwrap();
    soon("the circuit is disconnected", || chatd.packetd.disconnects(0) == 1).await;
    assert_eq!(warnings_about("2403110200"), ["2403110200 called IP: no AX.25 address to link to"]);
}
