// SPDX-License-Identifier: ISC

use std::time::Duration;

use interop::packetd as support;
use support::ax25_listen;
use support::digipeat::{end_station, ipmodemd, relay_station};
use support::{Packetd, bins, free_ports, listening, log_dir, say_and_hang_up, tail};

#[test]
fn a_call_packetd_digipeats_between_two_packetd_reaches_the_far_end() {
    let dir = log_dir();
    let bins = bins();
    let [a_udp, d_udp, b_udp] = free_ports::<3>();
    // The station in the middle has a channel per neighbor, and each
    // of its ports repeats to the other.
    let (_a_radio, a_modem) = ipmodemd(&bins, &dir, "a", a_udp, &[("2m", "RELAY", d_udp)]);
    let (_d_radio, d_modem) =
        ipmodemd(&bins, &dir, "digi", d_udp, &[("2m", "N7LEM", a_udp), ("70cm", "VK2DOT", b_udp)]);
    let (_b_radio, b_modem) = ipmodemd(&bins, &dir, "b", b_udp, &[("70cm", "RELAY", d_udp)]);
    let a = Packetd::start(&bins, &dir, "a", &end_station(&a_modem, "N7LEM", "2m"));
    let _digi = Packetd::start(
        &bins,
        &dir,
        "digi",
        &relay_station(&d_modem, "VK3XX", "RELAY", ["2m", "70cm"]),
    );
    let b = Packetd::start(&bins, &dir, "b", &end_station(&b_modem, "VK2DOT", "70cm"));

    // The far end greets whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&b.client.url(), ax25_listen("VK2DOT")));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT behind the relay"));

    let (_, stdout, stderr) = bins.place_call(
        &[
            "--from",
            "N7LEM",
            "--server",
            &a.client.url(),
            "--idle",
            "30",
            "p1",
            "VK2DOT",
            "via",
            "RELAY",
        ],
        &[],
    );
    let logs = || {
        format!(
            "A:\n{}\ndigi:\n{}\nB:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("digi.log")),
            tail(&dir.join("b.log"))
        )
    };
    assert!(
        stderr.contains("connected to VK2DOT"),
        "the digipeated call did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("VK2DOT behind the relay"),
        "the greeting did not come back through the relay:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}
