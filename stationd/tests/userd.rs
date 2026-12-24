// SPDX-License-Identifier: ISC

mod support;
use support::*;

fn listed(telnet: &mut testkit::Telnet) -> Result<Vec<String>, String> {
    telnet.say("USERS");
    let answer = telnet.hears("N7LEM > ")?;
    let callers = answer.lines().filter(|line| line.contains(" (Telnet "));
    Ok(callers.filter_map(|line| Some(line.split_whitespace().next()?.to_owned())).collect())
}

#[test]
#[ignore = "stands stationd, userd and ubbnode up: tools/interop.sh"]
fn callers_are_listed_and_a_userd_that_dies_is_started_again_and_lists_them() {
    let dir = tempfile::tempdir().unwrap();
    let config = format!(
        "{}services {{\n    telnet {{\n        address tcp \"127.0.0.1\" 0\n    }}\n}}\n",
        station(&dir.path().join("data"))
    );
    let mut child = stationd_up(dir.path(), &config, &[]);
    let port = child.bound("telnet", WITHIN).port();
    let first =
        testkit::wait::tried(WITHIN, || pids(&child, "userd").first().copied().ok_or("no userd"));
    let first = first.expect("stationd starts userd");

    against(&child, || {
        let mut w1aw = login(port, "W1AW", "N7LEM")?;
        let before = listed(&mut w1aw)?;
        if before != ["W1AW"] {
            return Err(format!("before: {before:?}"));
        }

        kill(first)?;
        testkit::wait::tried(WITHIN, || pids(&child, "userd").get(1).copied().ok_or("one userd"))
            .map_err(|e| format!("userd is not started again: {e}"))?;

        let mut kz2x = login(port, "KZ2X", "N7LEM")?;
        let after = listed(&mut kz2x)?;
        if after != ["W1AW", "KZ2X"] {
            return Err(format!("after: {after:?}"));
        }
        Ok(())
    });
}
