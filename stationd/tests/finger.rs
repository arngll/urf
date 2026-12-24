// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::net::SocketAddr;

mod support;
use support::*;

fn asked(finger: SocketAddr, query: &str) -> Result<String, String> {
    let mut client = testkit::wait::connect(finger.port(), WITHIN);
    client.set_read_timeout(Some(WITHIN)).map_err(|e| e.to_string())?;
    client.write_all(query.as_bytes()).map_err(|e| format!("asking {query:?}: {e}"))?;
    let mut answer = String::new();
    client.read_to_string(&mut answer).map_err(|e| format!("after {answer:?}: {e}"))?;
    Ok(answer)
}

#[test]
#[ignore = "stands stationd, userd, ubbnode and finger up: tools/interop.sh"]
fn finger_lists_who_is_connected_and_tells_who_a_user_is() {
    let dir = tempfile::tempdir().unwrap();
    let config = format!(
        "{}services {{\n    telnet {{\n        address tcp \"127.0.0.1\" 0\n    }}\n    \
         finger {{\n        address tcp \"127.0.0.1\" 0\n    }}\n}}\n",
        station(&dir.path().join("data"))
    );
    let mut child = stationd_up(dir.path(), &config, &[]);
    let telnet = child.bound("telnet", WITHIN).port();
    let finger = child.bound("finger", WITHIN);

    against(&child, || {
        let nobody = asked(finger, "\r\n")?;
        if nobody != "Online users at N7LEM:\r\n  (none)\r\n" {
            return Err(format!("with nobody connected: {nobody:?}"));
        }
        let _w1aw = login(telnet, "W1AW", "N7LEM")?;
        let listed = asked(finger, "\r\n")?;
        if listed != "Online users at N7LEM:\r\n  W1AW Telnet node\r\n" {
            return Err(format!("with W1AW connected: {listed:?}"));
        }
        let stranger = asked(finger, "KZ2X\r\n")?;
        if stranger != "User not found.\r\n" {
            return Err(format!("asked for KZ2X: {stranger:?}"));
        }
        Ok(())
    });
}
