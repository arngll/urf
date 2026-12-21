// SPDX-License-Identifier: ISC

use crate::frames::information;
use crate::station::{DIREWOLF, PACKETD, Setup};

fn message(sender: &str) -> String {
    let line = format!("{sender:<39}\r");
    line.repeat(15)
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn after_an_xid_exchange_direwolf_sends_600_octets_in_segments_and_packetd_in_packets_of_n1() {
    let mut pair = Setup::default().start();
    let mut call = pair.direwolf_calls();

    pair.agw.say(DIREWOLF, PACKETD, message("Direwolf").as_bytes());
    let heard = pair.within("Direwolf's message", call.hear());
    assert_eq!(heard.as_deref(), Some(message("Direwolf").as_bytes()), "{}", pair.log());
    pair.within("packetd's message", call.write(&message("packetd")));
    assert_eq!(pair.agw.hear(600), message("packetd").as_bytes());

    let frames = pair.frames();
    assert_eq!(
        information(&frames, DIREWOLF),
        ["I s0 r0 pid 08 256 octets", "I s1 r0 pid 08 256 octets", "I s2 r0 pid 08 92 octets",]
    );
    assert_eq!(
        information(&frames, PACKETD),
        ["I s0 r3 pid f0 256 octets", "I s1 r3 pid f0 256 octets", "I s2 r3 pid f0 88 octets",]
    );
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn with_no_xid_exchange_direwolf_still_sends_segments_and_packetd_drops_them() {
    let mut pair = Setup::default().direwolf_is("v20+").start();
    let mut call = pair.packetd_calls();
    pair.agw.say(DIREWOLF, PACKETD, message("Direwolf").as_bytes());
    pair.agw.say(DIREWOLF, PACKETD, b"after\r");
    let heard = pair.within("Direwolf's message", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"after\r"[..]), "{}", pair.log());

    let frames = pair.frames();
    assert_eq!(
        information(&frames, DIREWOLF),
        [
            "I s0 r0 pid 08 256 octets",
            "I s1 r0 pid 08 256 octets",
            "I s2 r0 pid 08 92 octets",
            "I s3 r0 pid f0 6 octets",
        ]
    );
}

#[test]
#[ignore = "stands a real Direwolf up: tools/interop.sh"]
fn with_no_xid_exchange_the_segment_unnegotiated_option_sends_600_octets_each_way_in_segments() {
    let mut pair =
        Setup::default().direwolf_is("v20+").neighbor_option("segment-unnegotiated").start();
    let mut call = pair.packetd_calls();
    pair.agw.say(DIREWOLF, PACKETD, message("Direwolf").as_bytes());
    let heard = pair.within("Direwolf's message", call.hear());
    assert_eq!(heard.as_deref(), Some(message("Direwolf").as_bytes()), "{}", pair.log());
    pair.within("packetd's message", call.write(&message("packetd")));
    assert_eq!(pair.agw.next().data, message("packetd").as_bytes());

    let frames = pair.frames();
    assert_eq!(
        information(&frames, PACKETD),
        ["I s0 r3 pid 08 256 octets", "I s1 r3 pid 08 256 octets", "I s2 r3 pid 08 92 octets",]
    );
}
