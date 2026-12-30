// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::packet::calls::Ax25;

use crate::packetd::frames::{Sent, described, sent};
use crate::packetd::station::{CALL, DIREWOLF_PORT, GuestAndPacketd, PORT};
use interop::modems::PATIENCE;
use interop::packetd::{ax25_dial, ax25_listen, connected, listening};

#[test]
fn packetd_calls_the_kernel_over_audio_each_sends_a_line_and_packetd_hangs_up() {
    let linux = GuestAndPacketd::over_audio();
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["ax25", "listen", "VM1LNX-5", DIREWOLF_PORT, "write", "hello from Linux\\r", "drain"],
    );
    listener.wait_for("listening\n");

    let heard = linux.within("packetd's call", async {
        let mut call =
            connected::<Ax25>(&linux.client_socket, ax25_dial("VM1LNX-5", CALL, PORT)).await;
        let heard = call.hear().await;
        call.say("hello from packetd").await;
        call.hang_up().await;
        heard
    });
    assert_eq!(heard.as_deref(), Some(&b"hello from Linux\r"[..]), "{}", linux.log());
    assert_eq!(
        listener.exited(PATIENCE),
        "listening\naccepted from K1URF\nwrote 17\nread 19 \"hello from packetd\\r\"\nread: ENOTCONN\nclosed\n",
        "{}",
        linux.log()
    );
}

#[test]
fn the_kernel_calls_packetd_over_audio_each_sends_a_line_and_the_kernel_hangs_up() {
    let linux = GuestAndPacketd::over_audio();
    let listener = linux.runtime.block_on(listening(&linux.client_socket, ax25_listen("K1URF-9")));
    let server = linux.runtime.spawn(async move {
        let mut taken = listener.accept().await;
        let line = taken.hear().await;
        taken.say("hello from packetd").await;
        let after_the_line = taken.read_to_end().await;
        (line, after_the_line)
    });

    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &[
            "ax25",
            "call",
            "VM1LNX-6",
            DIREWOLF_PORT,
            "K1URF-9",
            "write",
            "hello from Linux\\r",
            "read",
        ],
    );
    assert_eq!(
        caller.exited(PATIENCE),
        "connected\nwrote 17\nread 19 \"hello from packetd\\r\"\nclosed\n",
        "{}",
        linux.log()
    );
    let (line, after_the_line) = linux.within("the kernel's disconnect", server).unwrap();
    assert_eq!(line, Some(Bytes::from_static(b"hello from Linux\r")), "{}", linux.log());
    assert_eq!(after_the_line, b"", "{}", linux.log());
}

#[test]
fn a_ui_frame_from_packetd_reaches_the_kernel_over_audio_with_its_text() {
    let linux = GuestAndPacketd::over_audio();
    let receiver = linux.guest.spawn(
        "receiver",
        "sock",
        &["ax25", "datagram", DIREWOLF_PORT, DIREWOLF_PORT, "pidincl", "connect", CALL, "recv"],
    );
    receiver.wait_for("connected\n");
    linux.packetd_sends_ui(DIREWOLF_PORT, b"hello from packetd");
    assert_eq!(
        receiver.exited(PATIENCE),
        "bound\nAX25_PIDINCL set\nconnected\nrecvfrom 18 \"hello from packetd\" from K1URF\nclosed\n",
        "{}",
        linux.log()
    );
}

#[test]
fn a_ui_frame_from_the_kernel_reaches_packetd_over_audio_with_its_text() {
    let mut linux = GuestAndPacketd::over_audio();
    let sender = linux.guest.spawn(
        "sender",
        "sock",
        &[
            "ax25",
            "datagram",
            "VM1LNX-5",
            DIREWOLF_PORT,
            "connect",
            CALL,
            "write",
            "hello from Linux",
        ],
    );
    assert_eq!(sender.exited(PATIENCE), "bound\nconnected\nwrote 16\nclosed\n");

    let from_linux = Sent { from: "VM1LNX-5", to: CALL };
    let frames = linux.frames_until(|frames| !sent(frames, from_linux).is_empty());
    let heard: Vec<(String, String)> = sent(&frames, from_linux)
        .iter()
        .map(|frame| (described(frame), String::from_utf8_lossy(&frame.info).into_owned()))
        .collect();
    assert_eq!(
        heard,
        [("VM1LNX-5>K1URF UI pid f0 16 octets".to_owned(), "hello from Linux".to_owned())],
        "{}",
        linux.log()
    );
}
