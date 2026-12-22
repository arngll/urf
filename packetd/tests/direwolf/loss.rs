// SPDX-License-Identifier: ISC

use crate::frames::{information, rejects};
use crate::lossy::Lost;
use crate::station::{DIREWOLF, PACKETD, Setup};

const LINES: [&str; 4] = ["line 0\r", "line 1\r", "line 2\r", "line 3\r"];

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn after_an_xid_exchange_direwolf_asks_with_srej_for_the_frame_packetd_lost() {
    let mut pair = Setup::default().losing(Lost::FromPacketd { ns: &[1] }).start();
    let call = pair.direwolf_calls();
    pair.await_packetds_xid();
    for line in LINES {
        pair.within("packetd's line", call.write(line));
    }
    assert_eq!(pair.agw.hear(28), LINES.concat().as_bytes());

    let frames = pair.frames();
    assert_eq!(
        information(&frames, PACKETD),
        [
            "I s0 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
            "I s2 r0 pid f0 7 octets",
            "I s3 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
        ]
    );
    assert_eq!(rejects(&frames, DIREWOLF), ["SREJ r1 f"]);
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn after_an_xid_exchange_packetd_asks_with_srej_for_the_frame_direwolf_lost() {
    let mut pair = Setup::default().losing(Lost::FromDirewolf { ns: &[1] }).start();
    let mut call = pair.direwolf_calls();
    pair.await_packetds_xid();
    for line in LINES {
        pair.agw.say(DIREWOLF, PACKETD, line.as_bytes());
    }
    for line in LINES {
        let heard = pair.within("Direwolf's line", call.hear());
        assert_eq!(heard.as_deref(), Some(line.as_bytes()), "{}", pair.log());
    }

    let frames = pair.frames();
    assert_eq!(
        information(&frames, DIREWOLF),
        [
            "I s0 r0 pid f0 7 octets",
            "I s2 r0 pid f0 7 octets",
            "I s3 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
        ]
    );
    assert_eq!(rejects(&frames, PACKETD), ["SREJ r1 f"]);
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn after_an_xid_exchange_direwolf_asks_with_one_srej_for_both_frames_packetd_lost() {
    let mut pair = Setup::default().losing(Lost::FromPacketd { ns: &[1, 2] }).start();
    let call = pair.direwolf_calls();
    pair.await_packetds_xid();
    for line in LINES {
        pair.within("packetd's line", call.write(line));
    }
    assert_eq!(pair.agw.hear(28), LINES.concat().as_bytes());

    let frames = pair.frames();
    assert_eq!(
        information(&frames, PACKETD),
        [
            "I s0 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
            "I s2 r0 pid f0 7 octets",
            "I s3 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
            "I s2 r0 pid f0 7 octets",
        ]
    );
    assert_eq!(rejects(&frames, DIREWOLF), ["SREJ r1 f, r2"]);
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn after_an_xid_exchange_packetd_asks_with_one_srej_for_both_frames_direwolf_lost() {
    let mut pair = Setup::default().losing(Lost::FromDirewolf { ns: &[1, 2] }).start();
    let mut call = pair.direwolf_calls();
    pair.await_packetds_xid();
    for line in LINES {
        pair.agw.say(DIREWOLF, PACKETD, line.as_bytes());
    }
    for line in LINES {
        let heard = pair.within("Direwolf's line", call.hear());
        assert_eq!(heard.as_deref(), Some(line.as_bytes()), "{}", pair.log());
    }

    let frames = pair.frames();
    assert_eq!(
        information(&frames, DIREWOLF),
        [
            "I s0 r0 pid f0 7 octets",
            "I s3 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
            "I s2 r0 pid f0 7 octets",
        ]
    );
    assert_eq!(rejects(&frames, PACKETD), ["SREJ r1 f, r2"]);
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn with_no_xid_exchange_direwolf_asks_with_srej_for_the_frame_packetd_lost() {
    let mut pair =
        Setup::default().direwolf_is("v20+").losing(Lost::FromPacketd { ns: &[1] }).start();
    let call = pair.packetd_calls();
    for line in LINES {
        pair.within("packetd's line", call.write(line));
    }
    assert_eq!(pair.agw.hear(28), LINES.concat().as_bytes());

    let frames = pair.frames();
    assert_eq!(
        information(&frames, PACKETD),
        [
            "I s0 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
            "I s2 r0 pid f0 7 octets",
            "I s3 r0 pid f0 7 octets",
            "I s1 r0 pid f0 7 octets",
        ]
    );
    assert_eq!(rejects(&frames, DIREWOLF), ["SREJ r1 f"]);
}
