// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::process::env_path;
use testkit::write_file;
use urf::packet::Calls;
use urf::types::station;
use urf::wire::netrom::Called;

mod support;
use support::{Ax25d, Caller, Listener, Lsockemud, NEAR_X121};

const TWO_REQUESTS_OF_30_SECONDS: Duration = Duration::from_secs(75);

const TOLD: &str = "\
ttylink daemon (Version 0.0.10-rc5) ready.
Talk server not responding after 30 seconds, aborting.
Talk server not responding after 30 seconds, aborting.
Cannot talk to sysop, reason: ";

fn ringing(near: &Lsockemud, section: &str) -> Ax25d {
    let sysop = write_file(&near.dir, "ttylinkd.conf", &format!("sysop={}\n", support::user()));
    let ttylinkd = env_path("AX25TOOLS_PREFIX").join("sbin/ttylinkd");
    let conf = format!(
        "{section}\ndefault * * * * * * - {} {} ttylinkd -f {}\n",
        support::user(),
        support::preloaded(near, &ttylinkd),
        sysop.display()
    );
    Ax25d::start(near, &conf)
}

async fn told_nobody_answers<P: Calls>(caller: Caller<P>) {
    let heard = caller.closed_within(TWO_REQUESTS_OF_30_SECONDS).await;
    let (told, reason) = heard.split_at(TOLD.len().min(heard.len()));
    assert_eq!(String::from_utf8_lossy(told), TOLD);
    assert_eq!(reason.last(), Some(&b'\n'));
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn ttylinkd_answers_an_ax25_caller_and_gives_up_after_a_minute_with_no_talk_daemon() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let ax25d = ringing(&near, "[vhf]");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        told_nobody_answers(Caller::call_until_answered(&far, "KZ2Y-5", "KZ2X-1").await).await;
    });
    ax25d.stop();
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn ttylinkd_answers_a_netrom_caller_and_gives_up_after_a_minute_with_no_talk_daemon() {
    let near = Lsockemud::node();
    let far = support::far_node(&near);
    let ax25d = ringing(&near, "<netrom>");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let _near_node = Listener::netrom(&near.packetd.sessions.url(), "KZ2X", None).await;
        let _far_node = Listener::netrom(&far.sessions.url(), "KZ2Y", None).await;
        support::learned(&far, "KZ2X-2").await;
        support::learned(&near.packetd, "KZ2Y").await;
        let called = Called::Node(station::Id::try_from("KZ2X-2").unwrap());
        told_nobody_answers(Caller::netrom(&far, "KZ2Y-5", called).await).await;
    });
    ax25d.stop();
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn ttylinkd_answers_a_rose_caller_and_gives_up_after_a_minute_with_no_talk_daemon() {
    let near = Lsockemud::rose_without_association();
    let far = support::far_rose_node(&near);
    let ax25d = ringing(&near, "{* VIA rose}");
    near.lsockemud.says("every callsign at 3100123456 held at packetd", support::PATIENCE);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        told_nobody_answers(Caller::rose(&far, "KZ2Y-5", NEAR_X121, "KZ2X-7").await).await;
    });
    ax25d.stop();
}
