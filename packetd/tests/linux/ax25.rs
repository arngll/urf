// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::wire::calls::Ax25;

use crate::frames::{Sent, between, sent, texts, unnumbered};
use crate::station::{CALL, GuestAndPacketd, PORT};
use crate::support::{ax25_dial, ax25_listen, connected, listening};
use crate::vm::Guest;

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn packetd_calls_a_listener_in_the_guest_each_end_sends_a_line_and_packetd_hangs_up() {
    let guest = Guest::reset();
    let mut linux = GuestAndPacketd::start(guest, |station| station);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["ax25", "listen", "VM1LNX-5", "VM1LNX-1", "write", "hello from Linux\\r", "drain"],
    );
    listener.wait_for("listening\n");

    let heard = linux.within("packetd's call", async {
        let mut call = connected::<Ax25>(&linux.sessions, ax25_dial("VM1LNX-5", CALL, PORT)).await;
        let heard = call.hear().await;
        call.say("hello from packetd").await;
        call.hang_up().await;
        heard
    });
    assert_eq!(heard.as_deref(), Some(&b"hello from Linux\r"[..]), "{}", linux.log());
    assert_eq!(
        listener.exited(Duration::from_secs(30)),
        "listening\naccepted from K1URF\nwrote 17\nread 19 \"hello from packetd\\r\"\nread: ENOTCONN\nclosed\n"
    );

    let frames = linux.frames();
    assert_eq!(
        unnumbered(&between(&frames, [CALL, "VM1LNX-5"])),
        [
            "K1URF>VM1LNX-5 XID p",
            "K1URF>VM1LNX-5 XID p",
            "K1URF>VM1LNX-5 SABME p",
            "VM1LNX-5>K1URF UA f",
            "K1URF>VM1LNX-5 XID p",
            "K1URF>VM1LNX-5 XID p",
            "K1URF>VM1LNX-5 DISC p",
            "VM1LNX-5>K1URF UA f",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(texts(&sent(&frames, Sent { from: "VM1LNX-5", to: CALL })), ["hello from Linux\r"]);
    assert_eq!(
        texts(&sent(&frames, Sent { from: CALL, to: "VM1LNX-5" })),
        ["hello from packetd\r"]
    );
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn the_guest_calls_a_listener_on_packetd_each_end_sends_a_line_and_the_guest_hangs_up() {
    let guest = Guest::reset();
    let mut linux = GuestAndPacketd::start(guest, |station| station);
    let listener = linux.runtime.block_on(listening(&linux.sessions, ax25_listen("K1URF-9")));
    let server = linux.runtime.spawn(async move {
        let mut taken = listener.accept().await;
        taken.say("hello from packetd").await;
        taken.read_to_end().await
    });

    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &[
            "ax25",
            "call",
            "VM1LNX-6",
            "VM1LNX-1",
            "K1URF-9",
            "write",
            "hello from Linux\\r",
            "read",
        ],
    );
    assert_eq!(
        caller.exited(Duration::from_secs(30)),
        "connected\nwrote 17\nread 19 \"hello from packetd\\r\"\nclosed\n"
    );
    let heard = linux.within("packetd's listener", server).unwrap();
    assert_eq!(heard, b"hello from Linux\r", "{}", linux.log());

    let frames = linux.frames();
    assert_eq!(
        unnumbered(&between(&frames, ["K1URF-9", "VM1LNX-6"])),
        [
            "VM1LNX-6>K1URF-9 SABM p",
            "K1URF-9>VM1LNX-6 UA f",
            "VM1LNX-6>K1URF-9 DISC p",
            "K1URF-9>VM1LNX-6 UA f",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(
        texts(&sent(&frames, Sent { from: "VM1LNX-6", to: "K1URF-9" })),
        ["hello from Linux\r"]
    );
    assert_eq!(
        texts(&sent(&frames, Sent { from: "K1URF-9", to: "VM1LNX-6" })),
        ["hello from packetd\r"]
    );
}
