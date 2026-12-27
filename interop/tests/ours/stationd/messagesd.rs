// SPDX-License-Identifier: ISC

use interop::stationd as support;
use support::*;

fn in_the_bbs(port: u16, call: &str) -> Result<testkit::Telnet, String> {
    let mut telnet = login(port, call, "N7LEM")?;
    telnet.say("bbs");
    telnet.hears(&format!("{call} BBS>"))?;
    Ok(telnet)
}

fn with_a_bbs(dir: &std::path::Path) -> testkit::process::ChildGuard {
    let config = format!(
        "{}services {{\n    telnet {{\n        address tcp \"127.0.0.1\" 0\n    }}\n    bbs {{}}\n}}\n",
        station(&dir.join("data"))
    );
    stationd_up(dir, &config, &[])
}

#[test]
fn a_message_is_read_after_the_messagesd_that_stored_it_dies_and_is_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = with_a_bbs(dir.path());
    let port = child.bound("telnet", WITHIN).port();
    let started = |nth: usize| {
        testkit::wait::tried(WITHIN, || {
            pids(&child, "messagesd").get(nth).copied().ok_or("no such messagesd")
        })
    };
    let first = started(0).expect("stationd starts messagesd");

    against(&child, || {
        let mut k1abc = in_the_bbs(port, "K1ABC")?;
        k1abc.say("sp w1aw");
        k1abc.hears("Subject:")?;
        k1abc.say("Lunch");
        k1abc.hears("Enter message body")?;
        k1abc.say("Noon at the club?");
        k1abc.say("/EX");
        let sent = k1abc.hears("K1ABC BBS>")?;
        if !sent.contains("Message /K1ABC/SENT/1 saved.") {
            return Err(format!("sent: {sent:?}"));
        }

        kill(first)?;
        started(1).map_err(|e| format!("messagesd is not started again: {e}"))?;

        let mut w1aw = in_the_bbs(port, "W1AW")?;
        w1aw.say("r 1");
        let read = w1aw.hears("W1AW BBS>")?;
        if !read.contains("Noon at the club?") {
            return Err(format!("read: {read:?}"));
        }

        k1abc.say("l w1aw/1");
        let listing = k1abc.hears("K1ABC BBS>")?;
        if !listing.contains("Lunch") {
            return Err(format!("the first caller lists: {listing:?}"));
        }
        Ok(())
    });
}
