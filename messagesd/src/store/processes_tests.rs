// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use bstr::BString;
use messagesd_client::fwd_history::Outcome;
use urf::station;
use urf_mail::message;
use urf_store::testing::{STATIONS, WRITERS, Writer, at, rounds, run_writers, station};

use super::Stores;

const PARTNERS: usize = 10;
const TEST: &str = "store::processes_tests::two_processes_writing_one_set_of_stores_lose_nothing";

fn opened(dir: &Path) -> Stores {
    Stores::open(dir, &urf::station::testing::id("N7LEM")).unwrap()
}

fn partner(n: usize) -> station::Id {
    format!("K{n}HD").parse().unwrap()
}

fn write_rounds(dir: &Path, writer: usize) {
    let stores = opened(dir);
    for round in 0..rounds() {
        let call = station(round % STATIONS);
        let delivered = Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 1 };
        stores.hadr.record_fwd("WW", &partner(round % PARTNERS), delivered, at(round)).unwrap();
        let new = urf_mail::message::testing::new_message(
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
    if let Some(Writer { dir, number }) = Writer::started() {
        write_rounds(&dir, number);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    run_writers(TEST, dir.path());

    let stores = opened(dir.path());
    let destinations = stores.hadr.destinations().unwrap();
    assert_eq!(destinations.len(), 1);
    assert_eq!(destinations[0].dst, "WW");
    let tries = u32::try_from(WRITERS * rounds() / PARTNERS).unwrap();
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

    let total = WRITERS * rounds();
    assert_eq!(stores.messages.message_count().unwrap(), total);
    let ids: Vec<u32> = stores.messages.all_headers().unwrap().iter().map(|h| h.id.0).collect();
    assert_eq!(ids, (1..=u32::try_from(total).unwrap()).collect::<Vec<_>>());
    assert_eq!(stores.messages.next_id().unwrap(), message::Id(u32::try_from(total).unwrap() + 1));
    let headers = stores.messages.all_headers().unwrap();
    let mut subjects: Vec<BString> =
        headers.iter().map(|h| h.subject.as_bstr().to_owned()).collect();
    subjects.sort();
    let mut expected: Vec<BString> = (0..WRITERS)
        .flat_map(|writer| (0..rounds()).map(move |round| format!("{writer} {round}").into()))
        .collect();
    expected.sort();
    assert_eq!(subjects, expected);
}
