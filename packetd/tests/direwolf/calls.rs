// SPDX-License-Identifier: ISC

use crate::frames::{information, moduli, unnumbered, xids};
use crate::station::{DIREWOLF, PACKETD, Setup};

const PACKETD_XID: [&str; 6] = [
    "classes 2100",
    "functions REJ, modulo 128",
    "receives 256 octets",
    "window 7",
    "T1 3000 ms",
    "10 retries",
];

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn packetd_calls_direwolf_whose_silence_to_xid_makes_the_link_v2_0_and_packetd_hangs_up() {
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
            "K1URF>DW1LNK SABM p",
            "DW1LNK>K1URF UA f",
            "K1URF>DW1LNK DISC p",
            "DW1LNK>K1URF UA f",
        ],
        "{}",
        pair.log()
    );
    assert_eq!(xids(&frames, PACKETD), [PACKETD_XID, PACKETD_XID]);
    assert_eq!(moduli(&frames), [8]);
    assert_eq!(information(&frames, PACKETD), ["I s0 r0 pid f0 19 octets"]);
    assert_eq!(information(&frames, DIREWOLF), ["I s0 r1 pid f0 20 octets"]);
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
