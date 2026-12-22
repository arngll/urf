// SPDX-License-Identifier: ISC

use crate::frames::{information, moduli, unnumbered, xids};
use crate::station::{DIREWOLF, PACKETD, Setup};

const PACKETD_COMMAND: [&str; 6] = [
    "classes 2100",
    "functions REJ, SREJ, modulo 128, SREJ multiframe",
    "receives 256 octets",
    "window 7",
    "T1 3000 ms",
    "10 retries",
];
const PACKETD_ANSWER: [&str; 6] = [
    "classes 2100",
    "functions SREJ, modulo 128, SREJ multiframe",
    "receives 256 octets",
    "window 7",
    "T1 3000 ms",
    "10 retries",
];
const DIREWOLF_ANSWER: [&str; 6] = [
    "classes 2100",
    "functions modulo 128, SREJ multiframe",
    "receives 256 octets",
    "window 7",
    "T1 3000 ms",
    "10 retries",
];
const DIREWOLF_XID: [&str; 6] = [
    "classes 2100",
    "functions REJ, SREJ, modulo 128, SREJ multiframe",
    "receives 256 octets",
    "window 32",
    "T1 3000 ms",
    "10 retries",
];

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn packetd_calls_direwolf_which_answers_no_xid_until_the_sabme_has_made_the_link() {
    let mut pair = Setup::default().start();
    let mut call = pair.packetd_calls();

    pair.within("packetd's line", call.say("hello from packetd"));
    assert_eq!(pair.agw.hear(19), b"hello from packetd\r");
    pair.agw.say(DIREWOLF, PACKETD, b"hello from Direwolf\r");
    let heard = pair.within("Direwolf's line", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"hello from Direwolf\r"[..]), "{}", pair.log());
    pair.within("packetd's disconnect", call.hang_up());
    assert_eq!(pair.agw.notice(), ('d', format!("*** DISCONNECTED From Station {PACKETD}")));

    let frames = pair.frames();
    assert_eq!(
        unnumbered(&frames),
        [
            "K1URF>DW1LNK XID p",
            "K1URF>DW1LNK XID p",
            "K1URF>DW1LNK SABME p",
            "DW1LNK>K1URF UA f",
            "K1URF>DW1LNK XID p",
            "DW1LNK>K1URF XID f",
            "K1URF>DW1LNK DISC p",
            "DW1LNK>K1URF UA f",
        ],
        "{}",
        pair.log()
    );
    assert_eq!(xids(&frames, PACKETD), [PACKETD_COMMAND; 3]);
    assert_eq!(xids(&frames, DIREWOLF), [DIREWOLF_ANSWER]);
    assert_eq!(moduli(&frames), [128]);
    assert_eq!(information(&frames, PACKETD), ["I s0 r0 pid f0 19 octets"]);
    assert_eq!(information(&frames, DIREWOLF), ["I s0 r1 pid f0 20 octets"]);
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn packetd_told_direwolf_answers_an_xid_on_a_link_calls_with_sabme_and_asks_one_there() {
    let mut pair = Setup::default().direwolf_is("v22-").start();
    let call = pair.packetd_calls();
    pair.within("packetd's line", call.say("hello from packetd"));
    assert_eq!(pair.agw.hear(19), b"hello from packetd\r");
    pair.within("packetd's disconnect", call.hang_up());

    let frames = pair.frames();
    assert_eq!(
        unnumbered(&frames),
        [
            "K1URF>DW1LNK SABME p",
            "DW1LNK>K1URF UA f",
            "K1URF>DW1LNK XID p",
            "DW1LNK>K1URF XID f",
            "K1URF>DW1LNK DISC p",
            "DW1LNK>K1URF UA f",
        ],
        "{}",
        pair.log()
    );
    assert_eq!(xids(&frames, PACKETD), [PACKETD_COMMAND]);
    assert_eq!(xids(&frames, DIREWOLF), [DIREWOLF_ANSWER]);
    assert_eq!(moduli(&frames), [128]);
    assert_eq!(information(&frames, PACKETD), ["I s0 r0 pid f0 19 octets"]);
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn packetd_told_direwolf_takes_sabme_and_answers_no_xid_calls_it_at_modulo_128() {
    let mut pair = Setup::default().direwolf_is("v20+").start();
    let call = pair.packetd_calls();
    pair.within("packetd's line", call.say("hello from packetd"));
    assert_eq!(pair.agw.hear(19), b"hello from packetd\r");
    pair.within("packetd's disconnect", call.hang_up());

    let frames = pair.frames();
    assert_eq!(
        unnumbered(&frames),
        ["K1URF>DW1LNK SABME p", "DW1LNK>K1URF UA f", "K1URF>DW1LNK DISC p", "DW1LNK>K1URF UA f",],
        "{}",
        pair.log()
    );
    assert_eq!(moduli(&frames), [128]);
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn direwolf_calls_packetd_with_sabme_then_xid_and_direwolf_hangs_up() {
    let mut pair = Setup::default().start();
    let mut call = pair.direwolf_calls();

    pair.agw.say(DIREWOLF, PACKETD, b"hello from Direwolf\r");
    let heard = pair.within("Direwolf's line", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"hello from Direwolf\r"[..]), "{}", pair.log());
    pair.within("packetd's line", call.say("hello from packetd"));
    assert_eq!(pair.agw.hear(19), b"hello from packetd\r");
    pair.agw.hang_up(DIREWOLF, PACKETD);
    assert_eq!(pair.agw.notice(), ('d', format!("*** DISCONNECTED From Station {PACKETD}")));
    assert_eq!(pair.within("Direwolf's disconnect", call.hear()), None);

    let frames = pair.frames();
    assert_eq!(
        unnumbered(&frames),
        [
            "DW1LNK>K1URF SABME p",
            "K1URF>DW1LNK UA f",
            "DW1LNK>K1URF XID p",
            "K1URF>DW1LNK XID f",
            "DW1LNK>K1URF DISC p",
            "K1URF>DW1LNK UA f",
        ],
        "{}",
        pair.log()
    );
    assert_eq!(xids(&frames, DIREWOLF), [DIREWOLF_XID]);
    assert_eq!(xids(&frames, PACKETD), [PACKETD_ANSWER]);
    assert_eq!(moduli(&frames), [128]);
    assert_eq!(information(&frames, DIREWOLF), ["I s0 r0 pid f0 20 octets"]);
    assert_eq!(information(&frames, PACKETD), ["I s0 r1 pid f0 19 octets"]);
}
