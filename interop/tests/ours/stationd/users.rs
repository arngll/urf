// SPDX-License-Identifier: ISC

use interop::stationd as support;
use support::*;

#[test]
fn a_password_set_in_the_bbs_logs_its_user_in_after_userd_dies_and_is_started_again() {
    let dir = tempfile::tempdir().unwrap();
    add_user(&dir.path().join("data"), "K1ABC", "hunter1");
    let config = format!(
        "{}services {{\n    telnet {{\n        address tcp \"127.0.0.1\" 0\n    }}\n    bbs {{}}\n}}\n",
        station(&dir.path().join("data"))
    );
    let mut child = stationd_up(dir.path(), &config, &[]);
    let port = child.bound("telnet", WITHIN).port();
    let started = |nth: usize| {
        testkit::wait::tried(WITHIN, || {
            pids(&child, "userd").get(nth).copied().ok_or("no such userd")
        })
    };
    let first = started(0).expect("stationd starts userd");

    against(&child, || {
        let mut k1abc = with_a_password(port, "K1ABC", "hunter1")?;
        k1abc.hears("N7LEM > ")?;
        k1abc.say("bbs");
        k1abc.hears("K1ABC BBS>")?;
        k1abc.say("password hunter2");
        k1abc.hears("Password updated.")?;

        kill(first)?;
        started(1).map_err(|e| format!("userd is not started again: {e}"))?;

        with_a_password(port, "K1ABC", "hunter3")?.hears("Invalid password")?;
        with_a_password(port, "K1ABC", "hunter2")?.hears("N7LEM > ")?;
        Ok(())
    });
}
