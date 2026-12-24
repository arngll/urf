// SPDX-License-Identifier: ISC

mod support;
use support::*;

const CALLED_WITHIN: std::time::Duration = std::time::Duration::from_secs(150);

fn in_the_bbs(port: u16, call: &str) -> Result<testkit::Telnet, String> {
    let mut telnet = login(port, call, "N7LEM")?;
    telnet.say("bbs");
    telnet.hears(&format!("{call} BBS>"))?;
    Ok(telnet)
}

fn with_a_bbs(dir: &std::path::Path, rules: &str) -> testkit::process::ChildGuard {
    let config = format!(
        "{}services {{\n    telnet {{\n        address tcp \"127.0.0.1\" 0\n    }}\n    bbs {{{rules}}}\n}}\n",
        station(&dir.join("data"))
    );
    stationd_up(dir, &config, &[])
}

const RULES: &str = r#"
        filters {
            rej_to {
                - "SPAM"
            }
        }
        forward_remote {
            id "W9BPQ"
            at_calls {
                - "W9BPQ"
            }
            fwd_interval 60
        }
    "#;

fn send(bbs: &mut testkit::Telnet, to: &str, subject: &str) -> Result<String, String> {
    bbs.say(&format!("sp {to}"));
    bbs.hears("Subject:")?;
    bbs.say(subject);
    bbs.hears("Enter message body")?;
    bbs.say("Noon at the club?");
    bbs.say("/EX");
    bbs.hears("K1ABC BBS>")
}

#[test]
#[ignore = "stands stationd, userd, messagesd and ubbnode up: tools/interop.sh"]
fn a_partner_is_called_for_what_waited_before_and_after_messagesd_was_killed() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = with_a_bbs(dir.path(), RULES);
    let port = child.bound("telnet", WITHIN).port();

    against(&child, || {
        let mut k1abc = in_the_bbs(port, "K1ABC")?;
        let said = send(&mut k1abc, "vk3xx @ w9bpq", "Lunch")?;
        if !said.contains("Message 1 saved.") {
            return Err(format!("sent: {said:?}"));
        }
        kill(pids(&child, "messagesd")[0])?;
        testkit::wait::tried(WITHIN, || {
            pids(&child, "messagesd").get(1).copied().ok_or("messagesd is not started again")
        })?;

        for (to, subject, answer) in [
            ("spam", "Buy now", "Message rejected by filter."),
            ("vk3xx @ w9bpq", "Supper", "Message 2 saved."),
        ] {
            let said = send(&mut k1abc, to, subject)?;
            if !said.contains(answer) {
                return Err(format!("{to}: {said:?}"));
            }
        }
        Ok(())
    });
    child.says("Forward[W9BPQ]: connecting to W9BPQ (2 messages queued)", CALLED_WITHIN);
}

#[test]
#[ignore = "stands stationd, userd, messagesd and ubbnode up: tools/interop.sh"]
fn a_message_is_read_after_the_messagesd_that_stored_it_dies_and_is_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = with_a_bbs(dir.path(), "");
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
        if !sent.contains("Message 1 saved.") {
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

        k1abc.say("l 1");
        let listing = k1abc.hears("K1ABC BBS>")?;
        if !listing.contains("Lunch") {
            return Err(format!("the first caller lists: {listing:?}"));
        }
        Ok(())
    });
}
