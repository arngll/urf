// SPDX-License-Identifier: ISC

use std::time::Duration;

mod support;
use support::{Ether, Packetd, Station, bins, log_dir, station, tail, watch};
use urf::wire::monitor::{Frame, Observed};

fn repeated_by_the_digipeater(seen: &Observed) -> bool {
    let Frame::Ax25(seen) = &seen.frame else {
        return false;
    };
    let frame = &seen.frame;
    (frame.src, frame.dst) == (station("VK2DOT"), station("CQ"))
        && frame.info.as_ref() == b"hello all"
        && frame.via.iter().any(|hop| hop.repeated)
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_digipeater_that_is_only_packetd_and_packetctl_repeats_for_its_alias() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let _digipeater = Packetd::start(
        &bins,
        &dir,
        "digipeater",
        &Station::new("N7LEM-1", &ether.at).port("2m", "2m").digipeat("2m", "RELAY"),
    );
    let sender =
        Packetd::start(&bins, &dir, "sender", &Station::new("VK2DOT", &ether.at).port("2m", "2m"));
    let observer =
        Packetd::start(&bins, &dir, "observer", &Station::new("W1AW", &ether.at).port("2m", "2m"));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&observer.sessions.url()));

    let (ok, stdout, stderr) = bins.place_call(&[
        "CQ",
        "--from",
        "VK2DOT",
        "--port",
        "2m",
        "--via",
        "RELAY",
        "--msg",
        "hello all",
        "--sessions",
        &sender.sessions.url(),
    ]);
    assert!(ok, "the UI frame was not sent:\nstdout: {stdout}\nstderr: {stderr}");

    let heard = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(seen) = frames.recv().await {
                if repeated_by_the_digipeater(&seen) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    });
    assert!(
        heard,
        "the observer never heard the frame repeated:\ndigipeater:\n{}\nsender:\n{}",
        tail(&dir.join("digipeater.log")),
        tail(&dir.join("sender.log"))
    );
}
