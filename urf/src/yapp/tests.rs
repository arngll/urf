// SPDX-License-Identifier: ISC

use super::packet::{Modified, Name};
use super::*;

const SI: &[u8] = b"\x05\x01";
const RI: &[u8] = b"\x05\x02\x05A.ZIP";
const RR: &[u8] = b"\x06\x01";
const RF: &[u8] = b"\x06\x02";
const RT: &[u8] = b"\x06\x06";
const HD: &[u8] = b"\x01\x08A.ZIP\x005\x00";
const HD_WITH_DATE: &[u8] = b"\x01\x11A.ZIP\x005\x001AC26B2F\x00";
const EF: &[u8] = b"\x03\x01";
const AF: &[u8] = b"\x06\x03";
const ET: &[u8] = b"\x04\x01";
const AT: &[u8] = b"\x06\x04";
const CA: &[u8] = b"\x06\x05";

const SECOND: Duration = Duration::from_secs(1);
const SILENT: &[u8] = b"\x18\x21nothing arrived for three minutes";

fn a_zip(modified: Option<Modified>) -> Header {
    Header { name: Name::new(b"A.ZIP").unwrap(), size: 5, modified }
}

fn in_1993() -> Modified {
    Modified { date: 0x1AC2, time: 0x6B2F }
}

fn block(octets: &'static [u8]) -> Block {
    Block::new(Bytes::from_static(octets)).unwrap()
}

fn sends(octets: &'static [u8]) -> Action {
    Action::Send { octets: Bytes::from_static(octets) }
}

fn reads(from: u64) -> Action {
    Action::Read { from, most: BlockLength::MOST }
}

fn finishes(ended: Ended) -> Action {
    Action::Finish { ended }
}

fn canceled(why: Canceled) -> Action {
    finishes(Ended::Canceled { why, confirmed: true })
}

struct Station {
    transfer: Transfer,
    now: Instant,
}

impl Station {
    fn sending() -> Self {
        let now = Instant::now();
        let (transfer, actions) = Transfer::send(a_zip(Some(in_1993())), now);
        assert_eq!(actions, [sends(SI)]);
        Self { transfer, now }
    }

    fn receiving() -> Self {
        let now = Instant::now();
        Self { transfer: Transfer::receive(now), now }
    }

    fn hears(&mut self, octets: &[u8]) -> Vec<Action> {
        self.transfer.received(octets, self.now)
    }

    fn file(&mut self, event: FileEvent) -> Vec<Action> {
        self.transfer.file(event, self.now)
    }

    fn after(&mut self, waited: Duration) -> Vec<Action> {
        self.now += waited;
        self.transfer.expired(self.now)
    }

    fn sent_its_header() -> Self {
        let mut station = Self::sending();
        assert_eq!(station.hears(RR), [sends(HD_WITH_DATE)]);
        station
    }

    fn sending_blocks() -> Self {
        let mut station = Self::sent_its_header();
        assert_eq!(station.hears(RF), [reads(0)]);
        station
    }

    fn sent_the_end_of_its_file() -> Self {
        let mut station = Self::sending_blocks();
        assert_eq!(station.file(FileEvent::EndOfFile), [sends(EF)]);
        station
    }

    fn sent_the_end_of_the_transfer() -> Self {
        let mut station = Self::sent_the_end_of_its_file();
        assert_eq!(station.hears(AF), [sends(ET)]);
        station
    }

    fn awaiting_a_header() -> Self {
        let mut station = Self::receiving();
        assert_eq!(station.hears(SI), [sends(RR)]);
        station
    }

    fn receiving_blocks() -> Self {
        let mut station = Self::awaiting_a_header();
        assert_eq!(station.hears(HD), [Action::Open { file: a_zip(None) }]);
        assert_eq!(station.file(FileEvent::Opened), [sends(RF)]);
        station
    }

    fn receiving_checked_blocks() -> Self {
        let mut station = Self::awaiting_a_header();
        assert_eq!(station.hears(HD_WITH_DATE), [Action::Open { file: a_zip(Some(in_1993())) }]);
        assert_eq!(station.file(FileEvent::Opened), [sends(RT)]);
        station
    }
}

#[test]
fn a_file_is_sent_block_by_block_and_its_end_is_acknowledged() {
    let mut station = Station::sending();
    assert_eq!(station.hears(RR), [sends(HD_WITH_DATE)]);
    assert_eq!(station.hears(RF), [reads(0)]);
    let first = station.file(FileEvent::Block { block: block(b"abc") });
    assert_eq!(first, [sends(b"\x02\x03abc"), reads(3)]);
    let second = station.file(FileEvent::Block { block: block(b"de") });
    assert_eq!(second, [sends(b"\x02\x02de"), reads(5)]);
    assert_eq!(station.file(FileEvent::EndOfFile), [sends(EF)]);
    assert_eq!(station.hears(AF), [sends(ET)]);
    assert_eq!(station.hears(AT), [finishes(Ended::Complete)]);
    assert_eq!(station.transfer.deadline(), None);
}

#[test]
fn a_receiver_that_needs_no_header_is_sent_the_blocks_at_once() {
    assert_eq!(Station::sending().hears(RF), [reads(0)]);
}

#[test]
fn a_receiver_that_asks_for_checksums_gets_them() {
    let mut station = Station::sent_its_header();
    assert_eq!(station.hears(RT), [reads(0)]);
    let sent = station.file(FileEvent::Block { block: block(b"abc") });
    assert_eq!(sent, [sends(b"\x02\x03abc\x26"), reads(3)]);
}

#[test]
fn a_receiver_that_resumes_is_sent_the_file_from_where_it_asks() {
    let mut station = Station::sent_its_header();
    assert_eq!(station.hears(b"\x15\x04R\x003\x00"), [reads(3)]);
    let sent = station.file(FileEvent::Block { block: block(b"de") });
    assert_eq!(sent, [sends(b"\x02\x02de"), reads(5)]);
}

#[test]
fn a_receiver_that_resumes_with_checksums_gets_them() {
    let mut station = Station::sent_its_header();
    assert_eq!(station.hears(b"\x15\x06R\x003\x00C\x00"), [reads(3)]);
    let sent = station.file(FileEvent::Block { block: block(b"de") });
    assert_eq!(sent, [sends(b"\x02\x02de\xc9"), reads(5)]);
}

#[test]
fn a_receiver_that_resumes_past_the_end_is_canceled() {
    let mut station = Station::sent_its_header();
    let cancel = sends(b"\x18\x3athe file has 5 octets, and the far end asked for it from 6");
    assert_eq!(station.hears(b"\x15\x04R\x006\x00"), [cancel]);
}

#[test]
fn a_receiver_that_is_not_ready_ends_the_transfer() {
    let refused = || [finishes(Ended::FarEndNotReady { why: Text::new("no room") })];
    assert_eq!(Station::sending().hears(b"\x15\x07no room"), refused());
    assert_eq!(Station::sent_its_header().hears(b"\x15\x07no room"), refused());
}

#[test]
fn a_receiver_that_asks_for_the_file_is_told_again_that_it_is_coming() {
    assert_eq!(Station::sending().hears(RI), [sends(SI)]);
}

#[test]
fn the_receiver_is_asked_again_every_half_minute_for_three_minutes() {
    let mut station = Station::sending();
    assert_eq!(station.after(29 * SECOND), []);
    assert_eq!(station.after(SECOND), [sends(SI)]);
    for _ in 0..4 {
        assert_eq!(station.after(30 * SECOND), [sends(SI)]);
    }
    assert_eq!(station.after(30 * SECOND), [sends(SILENT)]);
}

#[test]
fn a_sender_hears_nothing_but_text_and_a_cancel_while_it_sends_blocks() {
    let mut station = Station::sending_blocks();
    assert_eq!(station.hears(b"\x10\x05hello"), [Action::Show { text: Text::new("hello") }]);
    assert_eq!(station.hears(AF), [sends(b"\x18\x26AF came where YAPP has no place for it")]);
}

#[test]
fn a_sender_expects_no_answer_while_it_sends_blocks() {
    let mut station = Station::sending_blocks();
    assert_eq!(station.transfer.deadline(), None);
    assert_eq!(station.after(3600 * SECOND), []);
    assert_eq!(station.file(FileEvent::EndOfFile), [sends(EF)]);
    assert_eq!(station.after(179 * SECOND), []);
    assert_eq!(station.after(SECOND), [sends(SILENT)]);
}

#[test]
fn an_answer_is_awaited_from_when_the_last_octets_left() {
    let mut station = Station::sent_the_end_of_its_file();
    station.now += 170 * SECOND;
    station.transfer.still_sending(station.now);
    assert_eq!(station.after(179 * SECOND), []);
    assert_eq!(station.after(SECOND), [sends(SILENT)]);
}

#[test]
fn a_file_that_was_acknowledged_is_sent_whatever_comes_after_it() {
    let complete = [finishes(Ended::Complete)];
    assert_eq!(Station::sent_the_end_of_the_transfer().after(180 * SECOND), complete);
    assert_eq!(Station::sent_the_end_of_the_transfer().hears(RR), complete);

    let mut station = Station::sent_the_end_of_the_transfer();
    assert_eq!(station.hears(b"N7LEM>"), complete);
    assert_eq!(station.transfer.rest(), "N7LEM>");
}

#[test]
fn a_file_that_cannot_be_read_cancels_the_transfer() {
    let mut station = Station::sending_blocks();
    let failed = FileEvent::Failed { why: "input/output error".to_owned() };
    assert_eq!(station.file(failed), [sends(b"\x18\x12input/output error")]);
}

#[test]
fn a_file_is_received_and_each_step_is_acknowledged() {
    let mut station = Station::receiving();
    assert_eq!(station.hears(SI), [sends(RR)]);
    assert_eq!(station.hears(HD), [Action::Open { file: a_zip(None) }]);
    assert_eq!(station.file(FileEvent::Opened), [sends(RF)]);
    assert_eq!(station.hears(b"\x02\x03abc"), [Action::Write { block: block(b"abc") }]);
    assert_eq!(station.hears(b"\x02\x02de"), [Action::Write { block: block(b"de") }]);
    assert_eq!(station.hears(EF), [Action::Close]);
    assert_eq!(station.file(FileEvent::Closed), [sends(AF)]);
    assert_eq!(station.hears(ET), [sends(AT), finishes(Ended::Complete)]);
}

#[test]
fn a_sender_that_gives_a_date_is_asked_for_checksums() {
    let mut station = Station::receiving_checked_blocks();
    let written = [Action::Write { block: block(b"abc") }];
    assert_eq!(station.hears(b"\x02\x03abc\x26"), written);
    assert_eq!(station.hears(EF), [Action::Close]);
}

#[test]
fn a_wrong_checksum_cancels_and_the_file_is_removed() {
    let mut station = Station::receiving_checked_blocks();
    let cancel = sends(b"\x18\x20the checksum of a block is wrong");
    assert_eq!(station.hears(b"\x02\x03abc\x27"), [Action::Remove, cancel]);
    assert_eq!(station.hears(b"\x02\x02de\xc9"), []);
    assert_eq!(station.hears(CA), [canceled(Canceled::Unreadable(Unreadable::Checksum))]);
}

#[test]
fn packets_are_read_however_the_octets_were_divided() {
    let mut station = Station::receiving_blocks();
    assert_eq!(station.hears(b"\x02"), []);
    assert_eq!(station.hears(b"\x03ab"), []);
    let written = |octets| Action::Write { block: block(octets) };
    assert_eq!(
        station.hears(b"c\x02\x02de\x03\x01"),
        [written(b"abc"), written(b"de"), Action::Close]
    );
}

#[test]
fn a_second_file_may_follow_the_first() {
    let mut station = Station::receiving_checked_blocks();
    assert_eq!(station.hears(EF), [Action::Close]);
    assert_eq!(station.file(FileEvent::Closed), [sends(AF)]);
    assert_eq!(station.hears(HD), [Action::Open { file: a_zip(None) }]);
    assert_eq!(station.file(FileEvent::Opened), [sends(RF)]);
    assert_eq!(station.hears(b"\x02\x01a"), [Action::Write { block: block(b"a") }]);
}

#[test]
fn a_file_that_cannot_be_created_is_answered_not_ready() {
    let mut station = Station::awaiting_a_header();
    assert_eq!(station.hears(HD), [Action::Open { file: a_zip(None) }]);
    let why = Text::new("A.ZIP exists");
    assert_eq!(
        station.file(FileEvent::Refused { why: why.clone() }),
        [sends(b"\x15\x0cA.ZIP exists"), finishes(Ended::NotReady { why })]
    );
}

#[test]
fn a_file_that_cannot_be_written_cancels_and_is_removed() {
    let mut station = Station::receiving_blocks();
    let failed = FileEvent::Failed { why: "no space left".to_owned() };
    assert_eq!(station.file(failed), [Action::Remove, sends(b"\x18\x0dno space left")]);
}

#[test]
fn a_sender_that_is_not_ready_ends_the_transfer() {
    let ended = Ended::FarEndNotReady { why: Text::new("no file") };
    assert_eq!(Station::receiving().hears(b"\x15\x07no file"), [finishes(ended)]);
}

#[test]
fn a_sender_that_asks_twice_is_answered_once() {
    let mut station = Station::awaiting_a_header();
    assert_eq!(station.hears(SI), []);
    assert_eq!(station.hears(HD), [Action::Open { file: a_zip(None) }]);
}

#[test]
fn a_sender_with_no_file_ends_the_transfer() {
    let mut station = Station::awaiting_a_header();
    assert_eq!(station.hears(ET), [sends(AT), finishes(Ended::Complete)]);
}

#[test]
fn a_receiver_cancels_what_it_has_no_place_for() {
    assert_eq!(
        Station::receiving().hears(HD),
        [sends(b"\x18\x26HD came where YAPP has no place for it")]
    );
    assert_eq!(
        Station::receiving().hears(b"N"),
        [sends(b"\x18\x21\x30x4E is not part of a YAPP packet")]
    );
}

#[test]
fn a_receiver_cancels_after_three_minutes_of_silence_in_every_state() {
    for mut station in
        [Station::receiving(), Station::awaiting_a_header(), Station::receiving_blocks()]
    {
        let unfinished = matches!(station.transfer.state, State::Receiving(Receiving::Data));
        let removed = if unfinished { vec![Action::Remove] } else { Vec::new() };
        assert_eq!(station.after(179 * SECOND), []);
        assert_eq!(station.after(SECOND), [removed, vec![sends(SILENT)]].concat());
        assert_eq!(station.hears(CA), [canceled(Canceled::Silence)]);
    }
}

#[test]
fn a_cancel_from_the_far_end_is_acknowledged_in_every_state() {
    let ended = || finishes(Ended::FarEndCanceled { why: Text::new("enough") });
    for mut station in [
        Station::sending(),
        Station::sent_its_header(),
        Station::sending_blocks(),
        Station::sent_the_end_of_its_file(),
        Station::sent_the_end_of_the_transfer(),
        Station::receiving(),
        Station::awaiting_a_header(),
    ] {
        assert_eq!(station.hears(b"\x18\x06enough"), [sends(CA), ended()]);
    }
    let unfinished = Station::receiving_blocks().hears(b"\x18\x06enough");
    assert_eq!(unfinished, [sends(CA), Action::Remove, ended()]);
}

#[test]
fn the_operator_cancels_and_the_far_end_confirms_it() {
    let mut station = Station::receiving_blocks();
    let cancel = sends(b"\x18\x17stopped by the operator");
    assert_eq!(station.transfer.cancel(station.now), [Action::Remove, cancel]);
    assert_eq!(station.transfer.cancel(station.now), []);
    assert_eq!(station.hears(b"\x02\x03abc"), []);
    assert_eq!(station.hears(CA), [canceled(Canceled::Operator)]);
}

#[test]
fn octets_in_no_packet_are_passed_over_until_a_cancel_is_confirmed() {
    let mut station = Station::sending_blocks();
    station.transfer.cancel(station.now);
    assert_eq!(station.hears(b"N7LEM>\x06\x05ok\r"), [canceled(Canceled::Operator)]);
    assert_eq!(station.transfer.rest(), "ok\r");
}

#[test]
fn two_stations_that_cancel_at_once_confirm_each_other() {
    let mut station = Station::sending_blocks();
    station.transfer.cancel(station.now);
    assert_eq!(station.hears(b"\x18\x00"), [sends(CA)]);
    assert_eq!(station.hears(CA), [canceled(Canceled::Operator)]);
}

#[test]
fn a_cancel_that_is_not_confirmed_ends_the_transfer_after_three_minutes() {
    let mut station = Station::sending_blocks();
    station.transfer.cancel(station.now);
    assert_eq!(station.after(179 * SECOND), []);
    let ended = Ended::Canceled { why: Canceled::Operator, confirmed: false };
    assert_eq!(station.after(SECOND), [finishes(ended)]);
}

#[test]
fn a_file_opened_after_the_cancel_is_removed() {
    let mut station = Station::awaiting_a_header();
    station.hears(HD);
    station.transfer.cancel(station.now);
    assert_eq!(station.file(FileEvent::Opened), [Action::Remove]);
}

#[test]
fn what_follows_the_transfer_is_left_for_the_conversation() {
    let mut station = Station::awaiting_a_header();
    station.hears(b"\x04\x01N7LEM>");
    assert_eq!(station.transfer.rest(), "N7LEM>");
}

#[test]
fn a_file_that_was_not_received_whole_is_removed_when_the_call_ends() {
    assert_eq!(Station::receiving_blocks().transfer.abandon(), [Action::Remove]);
    assert_eq!(Station::awaiting_a_header().transfer.abandon(), []);
    assert_eq!(Station::sending_blocks().transfer.abandon(), []);
}
