// SPDX-License-Identifier: ISC

use std::time::Duration;

use station_api::v1;
use stationd_session::ttylink::attach;
use tonic::Code;

use super::super::tests::{End, id, port, write_until_full};
use super::*;
use urf::circuit;
use urf::circuit::pair;
use urf::dial::Address;
use urf::station;
use urf::transport::Protocol;

struct Station {
    address: Address,
    _dir: tempfile::TempDir,
}

impl Station {
    fn with_slots(slots: usize) -> Self {
        Self::serving(port(slots))
    }

    fn serving(port: Port) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ttylink.sock");
        std::fs::write(&path, "left by an earlier run").unwrap();
        serve(&path, port).unwrap();
        Self { address: Address::Unix(path), _dir: dir }
    }

    async fn attached(&self, party: Party) -> End {
        let (ours, theirs) = pair(32);
        let attached = attach(&self.address, party, theirs).await.unwrap();
        tokio::spawn(attached.carry());
        End { circuit: ours, heard: Vec::new() }
    }

    async fn operator(&self) -> End {
        self.attached(Party::Operator("KZ2X".parse::<station::Callsign>().unwrap())).await
    }

    async fn caller(&self, caller: &str, local_echo: bool) -> End {
        let party = Party::Caller { id: id(caller), protocol: Protocol::Telnet, local_echo };
        self.attached(party).await
    }
}

#[tokio::test]
async fn a_caller_over_the_socket_with_no_operator_hears_the_away_text_and_is_hung_up_on() {
    let station = Station::with_slots(1);
    let mut call = station.caller("W1AW", false).await;
    call.hears(b"The operator is away.  Leave mail for KZ2X at N7LEM.\r\n").await;
    call.is_hung_up().await;
}

#[tokio::test]
async fn a_caller_over_the_socket_with_every_slot_taken_hears_the_busy_text() {
    let station = Station::with_slots(1);
    let _operator = station.operator().await;
    let mut first = station.caller("W1AW", false).await;
    first.hears(b"Welcome to TTY-Link at KZ2X\r\n").await;
    let mut second = station.caller("N0CALL", false).await;
    second.hears(b"The operator is busy.  Leave mail for KZ2X at N7LEM.\r\n").await;
    second.is_hung_up().await;
}

#[tokio::test]
async fn two_parties_on_the_socket_hear_each_others_lines_and_their_own_echo() {
    let station = Station::with_slots(1);
    let mut operator = station.operator().await;
    let mut call = station.caller("W1AW", false).await;
    call.hears(b"Welcome to TTY-Link at KZ2X\r\n").await;
    operator.hears(b"\x07*** TTY-Link call from W1AW by Telnet at 2026-10-16 18:05Z\r\n").await;
    call.types("hello\r").await;
    call.hears(b"hello\r\n").await;
    operator.hears(b"hello\r\n").await;
    operator.types("hi\r").await;
    operator.hears(b"hi\r\n").await;
    call.hears(b"hi\r\n").await;
    call.circuit.disconnect();
    operator.hears(b"*** W1AW disconnected\r\n").await;
    let mut next = station.caller("N0CALL", false).await;
    next.hears(b"Welcome to TTY-Link at KZ2X\r\n").await;
    operator.hears(b"\x07*** TTY-Link call from N0CALL by Telnet at 2026-10-16 18:05Z\r\n").await;
    operator.circuit.disconnect();
    next.hears(b"*** The operator has left.\r\n").await;
    next.is_hung_up().await;
}

#[tokio::test]
async fn a_caller_whose_own_end_echoes_is_echoed_only_after_it_says_it_no_longer_does() {
    let station = Station::with_slots(1);
    let mut operator = station.operator().await;
    let mut call = station.caller("W1AW", true).await;
    call.hears(b"Welcome to TTY-Link at KZ2X\r\n").await;
    operator.hears(b"\x07*** TTY-Link call from W1AW by Telnet at 2026-10-16 18:05Z\r\n").await;
    call.types("one\r").await;
    operator.hears(b"one\r\n").await;
    call.circuit.sender().set_terminal(circuit::Terminal::LocalEcho(false)).await.unwrap();
    call.types("two\r").await;
    operator.hears(b"two\r\n").await;
    call.hears(b"two\r\n").await;
}

#[tokio::test]
async fn an_operator_past_the_slots_is_told_so_and_hung_up_on() {
    let station = Station::with_slots(1);
    let _first = station.operator().await;
    let mut second = station.operator().await;
    second.hears(b"*** Every slot is open already.\r\n").await;
    second.is_hung_up().await;
}

#[tokio::test(start_paused = true)]
async fn a_caller_hanging_up_behind_much_unread_typing_frees_the_slot() {
    let port = port(1);
    let station = Station::serving(port.clone());
    let (_unread, theirs) = pair(32);
    let operator = port.open(theirs).await.unwrap();
    let to_operator = operator.attached.writer.clone();
    tokio::spawn(operator.operate());
    let mut call = station.caller("W1AW", true).await;
    call.hears(b"Welcome to TTY-Link at KZ2X\r\n").await;
    write_until_full(&to_operator).await;
    for _ in 0..200 {
        call.types("hello\r").await;
    }
    call.circuit.disconnect();
    tokio::time::sleep(Duration::from_secs(150)).await;
    let mut next = station.caller("N0CALL", true).await;
    next.hears(b"Welcome to TTY-Link at KZ2X\r\n").await;
}

#[tokio::test]
async fn whoever_does_not_first_say_who_they_are_is_refused() {
    let station = Station::with_slots(1);
    let mut client =
        v1::tty_link_client::TtyLinkClient::new(urf::dial::dial_lazy(&station.address));
    for said in [None, Some(v1::attach_request::Said::Data(b"hello\r".to_vec()))] {
        let first = futures_util::stream::iter([v1::AttachRequest { said }]);
        let refused = client.attach(first).await.err().unwrap();
        assert_eq!(
            (refused.code(), refused.message()),
            (Code::InvalidArgument, "party: is absent")
        );
    }
    let party = Some(v1::attach_request::Said::Party(v1::Party { party: None }));
    let first = futures_util::stream::iter([v1::AttachRequest { said: party }]);
    let refused = client.attach(first).await.err().unwrap();
    assert_eq!((refused.code(), refused.message()), (Code::InvalidArgument, "party: is absent"));
}
