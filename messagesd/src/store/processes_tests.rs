// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use jiff::Timestamp;
use urf::types::fwd_history::Outcome;
use urf::types::{message, station};

use super::Stores;

const ROUNDS: usize = 1000;
const STATIONS: usize = 50;
const PARTNERS: usize = 10;
const WRITERS: usize = 2;
const WRITER: &str = "URF_STORE_WRITER";
const TEST: &str = "store::processes_tests::two_processes_writing_one_set_of_stores_lose_nothing";

fn opened(dir: &Path) -> Stores {
    Stores::open(dir, &urf::types::station::testing::id("N7LEM")).unwrap()
}

fn station(n: usize) -> station::Callsign {
    let suffix = ["A", "B", "C", "D", "E"][n / 10];
    station::Callsign::new(&format!("W{}{suffix}", n % 10)).unwrap()
}

fn partner(n: usize) -> station::Id {
    station::Id::parse(&format!("K{n}HD")).unwrap()
}

fn at(round: usize) -> Timestamp {
    Timestamp::from_second(1_700_000_000 + i64::try_from(round).unwrap()).unwrap()
}

fn write_rounds(dir: &Path, writer: usize) {
    let go = dir.join("go");
    while !go.exists() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let stores = opened(dir);
    for round in 0..ROUNDS {
        let call = station(round % STATIONS);
        let delivered = Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 1 };
        stores.hadr.record_fwd("WW", &partner(round % PARTNERS), delivered, at(round)).unwrap();
        let new = urf::types::message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            call.as_str(),
            &format!("{writer} {round}"),
            at(round),
        );
        stores.messages.create_message(new, "body").unwrap();
    }
}

#[test]
fn two_processes_writing_one_set_of_stores_lose_nothing() {
    if let Ok(spec) = std::env::var(WRITER) {
        let (dir, writer) = spec.rsplit_once(':').unwrap();
        write_rounds(Path::new(dir), writer.parse().unwrap());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let writers: Vec<_> = (0..WRITERS)
        .map(|writer| {
            Command::new(std::env::current_exe().unwrap())
                .args([TEST, "--exact", "--nocapture", "--test-threads", "1"])
                .env(WRITER, format!("{}:{writer}", dir.path().display()))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    std::fs::write(dir.path().join("go"), "").unwrap();
    for writer in writers {
        let output = writer.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    let stores = opened(dir.path());
    let destinations = stores.hadr.destinations().unwrap();
    assert_eq!(destinations.len(), 1);
    assert_eq!(destinations[0].dst, "WW");
    let tries = u32::try_from(WRITERS * ROUNDS / PARTNERS).unwrap();
    let mut partners: Vec<_> = destinations[0]
        .partners
        .iter()
        .map(|stats| {
            (stats.id.to_string(), stats.success_count, stats.fail_count, stats.total_bytes)
        })
        .collect();
    partners.sort();
    let expected: Vec<_> =
        (0..PARTNERS).map(|n| (partner(n).to_string(), tries, 0, u64::from(tries))).collect();
    assert_eq!(partners, expected);

    let total = WRITERS * ROUNDS;
    assert_eq!(stores.messages.message_count().unwrap(), total);
    let ids: Vec<u32> = stores.messages.all_headers().unwrap().iter().map(|h| h.id.0).collect();
    assert_eq!(ids, (1..=u32::try_from(total).unwrap()).collect::<Vec<_>>());
    assert_eq!(stores.messages.next_id().unwrap(), message::Id(u32::try_from(total).unwrap() + 1));
    let mut subjects: Vec<String> =
        stores.messages.all_headers().unwrap().into_iter().map(|h| h.subject).collect();
    subjects.sort();
    let mut expected: Vec<String> = (0..WRITERS)
        .flat_map(|writer| (0..ROUNDS).map(move |round| format!("{writer} {round}")))
        .collect();
    expected.sort();
    assert_eq!(subjects, expected);
}
