// SPDX-License-Identifier: ISC

use std::path::Path;

use crate::port;
use crate::station;
use crate::store::mheard;
use crate::store::testing::{ROUNDS, STATIONS, WRITERS, Writer, at, run_writers, station};

const TEST: &str = "store::processes_tests::two_processes_writing_one_heard_list_lose_nothing";

fn mheard_in(dir: &Path) -> super::mheard::Handle {
    let mut config = crate::config::testing::config();
    config.storage.sqlite_data_dir = dir.to_path_buf();
    super::mheard::Handle::open_for(&config).unwrap()
}

fn write_rounds(dir: &Path) {
    let list = mheard_in(dir);
    let vhf = port::Name::parse("vhf").unwrap();
    for round in 0..ROUNDS {
        let call = station(round % STATIONS);
        let heard = mheard::Heard {
            id: station::Id::from(call),
            port: Some(vhf.clone()),
            mode: mheard::Mode::Packet,
            timestamp: at(round),
            digis: Vec::new(),
            frequency: None,
            locator: None,
        };
        list.update(&heard).unwrap();
    }
}

#[test]
fn two_processes_writing_one_heard_list_lose_nothing() {
    if let Some(writer) = Writer::started() {
        write_rounds(&writer.dir);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    run_writers(TEST, dir.path());

    let list = mheard_in(dir.path());
    let each = u32::try_from(WRITERS * ROUNDS / STATIONS).unwrap();

    let heard = list.all_entries().unwrap();
    assert_eq!(heard.len(), STATIONS);
    for entry in &heard {
        assert_eq!(entry.count, each, "{}", entry.id);
    }
}
