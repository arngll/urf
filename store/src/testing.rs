// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use jiff::Timestamp;

use urf::station;

pub const STATIONS: usize = 50;
pub const WRITERS: usize = 2;

const ROUNDS: &str = "URF_STORE_ROUNDS";
const ROUNDS_UNLESS_SET: usize = 200;
const WRITER: &str = "URF_STORE_WRITER";
const GO: &str = "go";

pub struct Writer {
    pub dir: PathBuf,
    pub number: usize,
}

impl Writer {
    pub fn started() -> Option<Self> {
        let writer = std::env::var(WRITER).ok()?;
        let (dir, number) = writer.rsplit_once(':').expect("a directory and a number");
        let dir = PathBuf::from(dir);
        let go = dir.join(GO);
        while !go.exists() {
            std::thread::sleep(Duration::from_millis(1));
        }
        Some(Self { dir, number: number.parse().expect("the writer's number") })
    }
}

pub fn rounds() -> usize {
    match std::env::var(ROUNDS) {
        Ok(rounds) => rounds.parse().expect("a number of rounds"),
        Err(_) => ROUNDS_UNLESS_SET,
    }
}

pub fn run_writers(test: &str, dir: &Path) {
    let writers: Vec<_> = (0..WRITERS)
        .map(|number| {
            Command::new(std::env::current_exe().expect("the test's program"))
                .args([test, "--exact", "--nocapture", "--test-threads", "1"])
                .env(WRITER, format!("{}:{number}", dir.display()))
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("a writer")
        })
        .collect();
    std::fs::write(dir.join(GO), "").expect("the file that the writers wait for");
    for writer in writers {
        let output = writer.wait_with_output().expect("the writer's output");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

pub fn station(n: usize) -> station::Callsign {
    let suffix = ["A", "B", "C", "D", "E"][n / 10];
    format!("W{}{suffix}", n % 10).parse::<station::Callsign>().expect("a callsign")
}

pub fn at(round: usize) -> Timestamp {
    let seconds = i64::try_from(round).expect("a round");
    Timestamp::from_second(1_700_000_000 + seconds).expect("a time")
}
