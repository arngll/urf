// SPDX-License-Identifier: ISC

use std::path::Path;

use jiff::Timestamp;
use tokio::sync::oneshot::error::TryRecvError;

use super::{Refused, TOLD, Table};
use crate::store::Stores;
use urf::station;
use urf::transport::{Address, Protocol};
use userd_client::sessions::{Lines, Number, Opening, Placed, Session, Terminal};

fn in_memory() -> Stores {
    Stores::open(Path::new(":memory:")).unwrap()
}

fn table_over(stores: &Stores) -> Table {
    Table::spawn(stores.numbers.clone())
}

fn opening(caller: &str, pid: u32) -> Opening {
    Opening {
        number: None,
        caller: caller.parse::<station::Id>().unwrap(),
        protocol: Protocol::Telnet,
        service: "NODE".to_owned(),
        pid: Some(pid),
        since: Timestamp::constant(1_760_000_000, 0),
        remote: None,
        port: None,
        terminal: Terminal::Holder,
    }
}

fn number(number: u64) -> Number {
    Number::new(number).unwrap()
}

fn call(to: &str) -> Placed {
    Placed {
        protocol: Protocol::Netrom,
        called: Address::Station(to.parse::<station::Id>().unwrap()),
        port: None,
    }
}

async fn listed(table: &Table) -> Vec<(u64, String, Option<u32>)> {
    let sessions = table.list().await.unwrap();
    sessions.into_iter().map(|s| (s.number.get(), s.caller.to_string(), s.pid)).collect()
}

async fn only(table: &Table) -> Session {
    let mut sessions = table.list().await.unwrap();
    assert_eq!(sessions.len(), 1);
    sessions.remove(0)
}

#[tokio::test]
async fn a_session_is_listed_while_its_seat_is_held() {
    let table = table_over(&in_memory());
    let first = table.enter(opening("KZ2X", 100)).await.unwrap();
    let second = table.enter(opening("N7LEM-7", 200)).await.unwrap();
    assert_eq!(
        listed(&table).await,
        [(1, "KZ2X".to_owned(), Some(100)), (2, "N7LEM-7".to_owned(), Some(200))]
    );
    drop(first);
    assert_eq!(listed(&table).await, [(2, "N7LEM-7".to_owned(), Some(200))]);
    drop(second);
    assert_eq!(listed(&table).await, []);
}

#[tokio::test]
async fn a_session_that_is_hung_up_is_gone_and_its_seat_hears_no_more() {
    let table = table_over(&in_memory());
    let mut seat = table.enter(opening("KZ2X", 100)).await.unwrap();
    table.hang_up(seat.number()).await.unwrap();
    assert_eq!(listed(&table).await, []);
    assert_eq!(seat.told().await, None);
    assert_eq!(table.hang_up(seat.number()).await, Err(Refused::NoSession(number(1))));
}

#[tokio::test]
async fn a_session_takes_the_number_it_asks_for_and_later_ones_are_numbered_past_it() {
    let table = table_over(&in_memory());
    let asked = Opening { number: Some(number(7)), ..opening("KZ2X", 100) };
    let old = table.enter(asked.clone()).await.unwrap();
    assert_eq!(old.number(), number(7));
    assert_eq!(table.enter(asked.clone()).await.err(), Some(Refused::Taken(number(7))));
    let next = table.enter(opening("N7LEM", 200)).await.unwrap();
    assert_eq!(next.number(), number(8));

    table.hang_up(number(7)).await.unwrap();
    let again = table.enter(asked).await.unwrap();
    drop(old);
    assert_eq!(
        listed(&table).await,
        [(7, "KZ2X".to_owned(), Some(100)), (8, "N7LEM".to_owned(), Some(200))],
        "the old seat takes nothing with it"
    );
    drop(again);
}

async fn new_number(table: &Table) -> Result<u64, Refused> {
    table.enter(opening("KZ2X", 100)).await.map(|seat| seat.number().get())
}

async fn returned(table: &Table, had: u64) -> Result<u64, Refused> {
    let asked = Opening { number: Some(number(had)), ..opening("KZ2X", 100) };
    table.enter(asked).await.map(|seat| seat.number().get())
}

#[tokio::test]
async fn a_number_given_after_a_restart_is_above_those_before_it_by_a_block_at_most() {
    let stores = in_memory();
    let before = table_over(&stores);
    assert_eq!(new_number(&before).await, Ok(1));
    assert_eq!(new_number(&before).await, Ok(2));
    let after = table_over(&stores);
    assert_eq!(new_number(&after).await, Ok(65));
    assert_eq!(new_number(&after).await, Ok(66));
}

#[tokio::test]
async fn no_number_is_repeated_when_a_restart_follows_more_sessions_than_a_block_has() {
    let stores = in_memory();
    let before = table_over(&stores);
    for expected in 1..=65 {
        assert_eq!(new_number(&before).await, Ok(expected));
    }
    assert_eq!(new_number(&table_over(&stores)).await, Ok(129));
}

#[tokio::test]
async fn the_numbers_go_on_from_the_file_that_the_store_is_kept_in() {
    let dir = tempfile::tempdir().unwrap();
    let before = table_over(&Stores::open(dir.path()).unwrap());
    assert_eq!(new_number(&before).await, Ok(1));
    let after = table_over(&Stores::open(dir.path()).unwrap());
    assert_eq!(new_number(&after).await, Ok(65));
}

#[tokio::test]
async fn a_holder_that_returns_after_a_restart_has_its_number_before_and_after_a_newcomer() {
    let stores = in_memory();
    let before = table_over(&stores);
    assert_eq!(new_number(&before).await, Ok(1));
    assert_eq!(new_number(&before).await, Ok(2));
    let after = table_over(&stores);
    assert_eq!(returned(&after, 2).await, Ok(2));
    assert_eq!(new_number(&after).await, Ok(65));
    assert_eq!(returned(&after, 1).await, Ok(1));
    assert_eq!(new_number(&after).await, Ok(66));
}

#[tokio::test]
async fn a_number_asked_for_past_the_bound_is_recorded_too() {
    let stores = in_memory();
    let before = table_over(&stores);
    assert_eq!(returned(&before, 200).await, Ok(200));
    let after = table_over(&stores);
    assert_eq!(new_number(&after).await, Ok(201));
}

#[tokio::test]
async fn a_number_that_cannot_be_recorded_is_not_given_and_one_recorded_before_still_is() {
    let dir = tempfile::tempdir().unwrap();
    let stores = Stores::open(dir.path()).unwrap();
    assert_eq!(new_number(&table_over(&stores)).await, Ok(1));
    let database = rusqlite::Connection::open(dir.path().join("profiles_node.db")).unwrap();
    database
        .execute_batch(
            "CREATE TRIGGER full BEFORE UPDATE ON session_numbers \
             BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
        )
        .unwrap();

    let table = table_over(&stores);
    let refused = Err(Refused::NotRecorded("database: the disk is full".to_owned()));
    assert_eq!(new_number(&table).await, refused);
    assert_eq!(returned(&table, 65).await, refused);
    assert_eq!(returned(&table, 1).await, Ok(1));
    assert_eq!(listed(&table).await, []);

    database.execute_batch("DROP TRIGGER full").unwrap();
    assert_eq!(new_number(&table).await, Ok(65));
}

#[tokio::test]
async fn what_a_session_is_doing_and_its_process_are_listed_with_it() {
    let table = table_over(&in_memory());
    let seat = table.enter(Opening { pid: None, ..opening("KZ2X", 0) }).await.unwrap();
    let before = only(&table).await;
    assert_eq!((before.doing, before.pid), (None, None));
    table.doing(seat.number(), "BBS".to_owned(), Lines::Shown).await.unwrap();
    table.started(seat.number(), 4242).await.unwrap();
    let after = only(&table).await;
    assert_eq!((after.doing.as_deref(), after.pid), (Some("BBS"), Some(4242)));
}

#[tokio::test]
async fn a_placed_call_is_listed_until_that_call_ends_and_a_stale_ending_clears_nothing() {
    let table = table_over(&in_memory());
    let seat = table.enter(opening("KZ2X", 100)).await.unwrap();
    let first = table.placed(seat.number(), call("N7LEM")).await.unwrap();
    assert_eq!(only(&table).await.placed, Some(call("N7LEM")));
    let second = table.placed(seat.number(), call("VK2DOT")).await.unwrap();
    table.call_ended(seat.number(), first).await.unwrap();
    assert_eq!(only(&table).await.placed, Some(call("VK2DOT")), "the first call ending");
    table.call_ended(seat.number(), second).await.unwrap();
    assert_eq!(only(&table).await.placed, None);
    drop(seat);
    assert_eq!(
        table.placed(number(1), call("N7LEM")).await,
        Err(Refused::NoSession(number(1))),
        "no session to record it on"
    );
}

#[tokio::test]
async fn a_session_is_told_something_or_the_reason_it_is_not_is_given() {
    let table = table_over(&in_memory());
    let tell = async |to, text: &str| table.tell(number(to), text.to_owned()).await;
    let mut told = table.enter(opening("KZ2X", 100)).await.unwrap();
    let _mute =
        table.enter(Opening { terminal: Terminal::Absent, ..opening("N7LEM", 200) }).await.unwrap();
    assert_eq!(tell(1, "\n*** hello\n").await, Ok(()));
    assert_eq!(told.told().await.as_deref(), Some("\n*** hello\n"));
    assert_eq!(tell(2, "hello").await, Err(Refused::NoTerminal));
    assert_eq!(tell(4, "hello").await, Err(Refused::NoSession(number(4))));
    for _ in 0..TOLD {
        assert_eq!(tell(1, "hello").await, Ok(()));
    }
    assert_eq!(tell(1, "hello").await, Err(Refused::Behind));
    drop(told);
    assert_eq!(tell(1, "hello").await, Err(Refused::NoSession(number(1))));
}

#[tokio::test]
async fn a_session_that_forwards_mail_or_transfers_a_file_is_not_told_until_it_has_done() {
    let table = table_over(&in_memory());
    let mut told = table.enter(opening("KZ2X", 100)).await.unwrap();
    table.doing(number(1), "FBB".to_owned(), Lines::Refused).await.unwrap();
    assert_eq!(table.tell(number(1), "hello".to_owned()).await, Err(Refused::Transferring));
    assert_eq!(table.tell_all("down in 1m\n".to_owned()).await, Ok(0));
    table.doing(number(1), "BBS".to_owned(), Lines::Shown).await.unwrap();
    assert_eq!(table.tell(number(1), "\n*** hello\n".to_owned()).await, Ok(()));
    assert_eq!(told.told().await.as_deref(), Some("\n*** hello\n"));
}

fn served_by_its_program(caller: &str) -> Opening {
    Opening { terminal: Terminal::Program, ..opening(caller, 100) }
}

#[tokio::test]
async fn what_a_session_is_told_before_its_program_listens_waits_for_the_program() {
    let table = table_over(&in_memory());
    let seat = table.enter(served_by_its_program("KZ2X")).await.unwrap();
    for _ in 0..TOLD {
        assert_eq!(table.tell(seat.number(), "early".to_owned()).await, Ok(()));
    }
    assert_eq!(table.tell(seat.number(), "late".to_owned()).await, Err(Refused::Behind));
    let mut heard = table.hear(seat.number()).await.unwrap();
    for _ in 0..TOLD {
        assert_eq!(heard.recv().await.as_deref(), Some("early"));
    }
    assert_eq!(table.tell(seat.number(), "now".to_owned()).await, Ok(()));
    assert_eq!(heard.recv().await.as_deref(), Some("now"));
}

#[tokio::test]
async fn a_program_that_listens_again_takes_the_place_of_the_one_that_listened_before() {
    let table = table_over(&in_memory());
    let seat = table.enter(served_by_its_program("KZ2X")).await.unwrap();
    let mut first = table.hear(seat.number()).await.unwrap();
    let mut second = table.hear(seat.number()).await.unwrap();
    assert_eq!(first.recv().await, None);
    assert_eq!(table.tell(seat.number(), "hello".to_owned()).await, Ok(()));
    assert_eq!(second.recv().await.as_deref(), Some("hello"));
    drop(second);
    assert_eq!(table.tell(seat.number(), "hello".to_owned()).await, Err(Refused::Gone));
}

#[tokio::test]
async fn a_hang_up_ends_what_the_program_hears_and_what_the_holder_does() {
    let table = table_over(&in_memory());
    let mut seat = table.enter(served_by_its_program("KZ2X")).await.unwrap();
    let mut heard = table.hear(seat.number()).await.unwrap();
    table.hang_up(seat.number()).await.unwrap();
    assert_eq!(heard.recv().await, None);
    assert_eq!(seat.told().await, None);
}

#[tokio::test]
async fn only_a_session_whose_program_has_the_terminal_is_heard() {
    let table = table_over(&in_memory());
    let _held = table.enter(opening("KZ2X", 100)).await.unwrap();
    let mute = Opening { terminal: Terminal::Absent, ..opening("N7LEM", 200) };
    let _mute = table.enter(mute).await.unwrap();
    assert_eq!(table.hear(number(1)).await.err(), Some(Refused::HeldElsewhere));
    assert_eq!(table.hear(number(2)).await.err(), Some(Refused::NoTerminal));
    assert_eq!(table.hear(number(3)).await.err(), Some(Refused::NoSession(number(3))));
}

#[tokio::test]
async fn a_line_told_to_all_reaches_every_terminal_that_can_take_one_and_the_rest_are_skipped() {
    let table = table_over(&in_memory());
    let mut held = table.enter(opening("KZ2X", 100)).await.unwrap();
    let program = Opening { terminal: Terminal::Program, ..opening("N7LEM", 200) };
    let program = table.enter(program).await.unwrap();
    let mut hearing = table.hear(program.number()).await.unwrap();
    let mute = Opening { terminal: Terminal::Absent, ..opening("W1AW", 300) };
    let _mute = table.enter(mute).await.unwrap();
    let behind = table.enter(opening("VK2DOT", 400)).await.unwrap();
    for _ in 0..TOLD {
        table.tell(behind.number(), "not read\n".to_owned()).await.unwrap();
    }
    assert_eq!(table.tell_all("down in 1m\n".to_owned()).await, Ok(2));
    assert_eq!(held.told().await.as_deref(), Some("down in 1m\n"));
    assert_eq!(hearing.recv().await.as_deref(), Some("down in 1m\n"));
}

#[tokio::test]
async fn a_draining_table_takes_no_session_keeps_those_it_has_and_says_when_the_last_has_left() {
    let table = table_over(&in_memory());
    let first = table.enter(opening("KZ2X", 100)).await.unwrap();
    let second = table.enter(opening("N7LEM", 200)).await.unwrap();
    let mut draining = table.drain().await.unwrap();
    assert_eq!(draining.sessions, 2);
    assert_eq!(table.enter(opening("W1AW", 300)).await.err(), Some(Refused::ShuttingDown));
    table.doing(first.number(), "mail".to_owned(), Lines::Shown).await.unwrap();
    drop(first);
    assert_eq!(listed(&table).await, [(2, "N7LEM".to_owned(), Some(200))]);
    assert_eq!(draining.drained.try_recv(), Err(TryRecvError::Empty));
    table.hang_up(second.number()).await.unwrap();
    assert_eq!(draining.drained.await, Ok(()));
    assert_eq!(table.enter(opening("W1AW", 300)).await.err(), Some(Refused::ShuttingDown));
}

#[tokio::test]
async fn a_table_with_no_session_has_drained_when_it_is_asked_and_every_time_it_is_asked() {
    let table = table_over(&in_memory());
    for _ in 0..2 {
        let draining = table.drain().await.unwrap();
        assert_eq!(draining.sessions, 0);
        assert_eq!(draining.drained.await, Ok(()));
    }
}
