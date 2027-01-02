// SPDX-License-Identifier: ISC

use std::path::Path;
use testkit::packetd::{Packetd, Station};
use testkit::wait::tried_async;
use tokio::process::Command;
use urf::circuit::Size;
use urf::station;

use interop::lsockemud as support;
use interop::screen::Screen;
use support::{Listener, PATIENCE};

#[test]
fn call_connects_through_lsockemud_to_a_station_on_the_ether_and_exchanges_text() {
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let conversation = runtime.block_on(support::converse(&near, &far));
    assert_eq!(conversation.echoed, "hello from call\n");
    assert!(conversation.status.success(), "{}: {}", conversation.status, conversation.stderr);
    assert_eq!(conversation.rest, "");
    assert_eq!(conversation.stderr, "");
    assert_eq!(conversation.far.caller, "KZ2X-1".parse::<station::Id>().unwrap());
    assert_eq!(conversation.far.heard, [&b"hello from call\r"[..]]);
}

fn octets(count: usize, first: usize) -> Vec<u8> {
    (first..first + count).map(|n| (n % 256) as u8).collect()
}

async fn holds(path: &Path, expected: &[u8]) {
    let whole = tried_async(PATIENCE, async || match std::fs::read(path) {
        Ok(held) if held == expected => Ok(()),
        Ok(held) => Err(format!("{} of {} octets, or others", held.len(), expected.len())),
        Err(why) => Err(why.to_string()),
    });
    whole.await.unwrap_or_else(|why| panic!("{}: {why}", path.display()));
}

#[test]
fn a_file_moves_each_way_with_yapp_between_our_call_and_that_of_ax25_apps() {
    let near = support::Lsockemud::start();
    let far = support::far_station(&near);
    let (ours, theirs) = (near.dir.join("ours"), near.dir.join("theirs"));
    std::fs::create_dir(&ours).unwrap();
    std::fs::create_dir(&theirs).unwrap();
    let (sent, received) = (octets(1000, 0), octets(700, 100));
    std::fs::write(ours.join("A.BIN"), &sent).unwrap();
    std::fs::write(theirs.join("B.BIN"), &received).unwrap();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = Listener::ax25(&far.client.url(), "KZ2Y").await;
        let joined = tokio::spawn(listener.join_two_callers());

        let mut their_call = support::call_program();
        their_call.args(["-r", "vhf", "KZ2Y"]).envs(near.environment()).current_dir(&theirs);
        let mut their_screen = Screen::of(their_call, Size { columns: 80, rows: 24 });
        their_screen.shows("*** Connected to KZ2Y").await;

        let mut our_call = Command::new(near.bins.call());
        our_call
            .args(["--from", "KZ2X-9", "--server", &near.packetd.client.url(), "vhf", "KZ2Y"])
            .current_dir(&ours);
        let mut screen = Screen::of(our_call, Size { columns: 76, rows: 12 });
        screen.shows("*** Connected to KZ2Y on vhf over AX.25.").await;

        their_screen.types("~yd\n").await;
        screen.types("~yu A.BIN\r").await;
        screen.shows("*** A.BIN was sent.").await;
        holds(&theirs.join("A.BIN"), &sent).await;

        screen.types("~yd\r").await;
        screen.shows("waiting for a file").await;
        their_screen.types("~yu B.BIN\n").await;
        screen.shows("*** B.BIN was received: 700 octets.").await;
        holds(&ours.join("B.BIN"), &received).await;

        screen.types("~.\r").await;
        screen.shows("*** The call ended: shut down.").await;
        screen.types("~.\r").await;
        assert_eq!(screen.ends().await.code(), Some(0));
        joined.await.unwrap();
    });
}
