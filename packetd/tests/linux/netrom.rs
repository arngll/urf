// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::wire::calls::Netrom;

use crate::frames::{between, netrom, unnumbered};
use crate::station::{CALL, GuestAndPacketd, PORT};
use crate::support::{Netrom as NetromBlock, connected, netrom_dial, node_answering, until};
use crate::vm::Guest;

const NODE: &str = "VM1LNX-2";

fn routed() -> GuestAndPacketd {
    let linux = GuestAndPacketd::start(Guest::reset(), |station| {
        station
            .block(&NetromBlock::every(1).kdl())
            .netrom_alias("URFNOD")
            .netrom_route(&format!("route \"{NODE}\" port=\"{PORT}\" quality=200"))
    });
    linux.guest.run("sudo netromd -i </dev/null >/dev/null 2>&1");
    linux
}

fn heard_in_nodes(linux: &GuestAndPacketd) {
    until(
        Duration::from_secs(30),
        |nodes| format!("the guest never learned {CALL} from its NODES: {nodes}\n{}", linux.log()),
        || {
            let nodes = linux.guest.run("cat /proc/net/nr_nodes");
            if nodes.contains(CALL) { Ok(()) } else { Err(nodes) }
        },
    );
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn packetd_routed_by_hand_calls_a_listener_on_the_guests_node_which_learned_packetd_from_its_nodes()
{
    let mut linux = routed();
    let _node = linux.runtime.block_on(node_answering(&linux.sessions, CALL));
    heard_in_nodes(&linux);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["netrom", "listen", NODE, "write", "hello from Linux\\r", "drain"],
    );
    listener.wait_for("listening\n");

    let heard = linux.within("packetd's call", async {
        let mut call = connected::<Netrom>(&linux.sessions, netrom_dial(NODE, "K1URF-5")).await;
        let heard = call.hear().await;
        call.say("hello from packetd").await;
        call.hang_up().await;
        heard
    });
    assert_eq!(heard.as_deref(), Some(&b"hello from Linux\r"[..]), "{}", linux.log());
    assert_eq!(
        listener.exited(Duration::from_secs(30)),
        "listening\naccepted from K1URF-5 via K1URF\nwrote 17\nread 19 \"hello from packetd\\r\"\nread: ENOTCONN\nclosed\n"
    );

    let frames = linux.frames();
    assert_eq!(
        unnumbered(&between(&frames, [CALL, NODE])),
        [
            "K1URF>VM1LNX-2 XID p",
            "VM1LNX-2>K1URF DM f",
            "K1URF>VM1LNX-2 SABME p",
            "VM1LNX-2>K1URF UA f",
            "K1URF>VM1LNX-2 XID p",
            "K1URF>VM1LNX-2 XID p",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(
        netrom(&between(&frames, [CALL, NODE])),
        [
            "K1URF>VM1LNX-2 connect request",
            "VM1LNX-2>K1URF connect ack",
            "VM1LNX-2>K1URF info \"hello from Linux\\r\"",
            "K1URF>VM1LNX-2 info \"hello from packetd\\r\"",
            "VM1LNX-2>K1URF info ack",
            "K1URF>VM1LNX-2 disconnect request",
            "VM1LNX-2>K1URF disconnect ack",
        ],
        "{}",
        linux.log()
    );
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn the_guests_node_which_learned_packetd_from_its_nodes_calls_a_listener_on_packetd() {
    let mut linux = routed();
    let listener = linux.runtime.block_on(node_answering(&linux.sessions, CALL));
    heard_in_nodes(&linux);
    let server = linux.runtime.spawn(async move {
        let mut taken = listener.accept().await;
        let heard = taken.hear().await;
        taken.say("hello from packetd").await;
        (heard, taken.read_to_end().await)
    });

    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &["netrom", "call", NODE, "VM1LNX-6", CALL, "write", "hello from Linux\\r", "read"],
    );
    assert_eq!(
        caller.exited(Duration::from_secs(30)),
        "connected\nwrote 17\nread 19 \"hello from packetd\\r\"\nclosed\n"
    );
    let heard = linux.within("packetd's listener", server).unwrap();
    assert_eq!(heard, (Some(b"hello from Linux\r"[..].into()), vec![]), "{}", linux.log());

    let frames = linux.frames();
    assert_eq!(
        unnumbered(&between(&frames, [CALL, NODE])),
        [
            "K1URF>VM1LNX-2 XID p",
            "VM1LNX-2>K1URF DM f",
            "K1URF>VM1LNX-2 SABME p",
            "VM1LNX-2>K1URF UA f",
            "K1URF>VM1LNX-2 XID p",
            "K1URF>VM1LNX-2 XID p",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(
        netrom(&between(&frames, [CALL, NODE])),
        [
            "VM1LNX-2>K1URF connect request",
            "K1URF>VM1LNX-2 connect ack",
            "VM1LNX-2>K1URF info \"hello from Linux\\r\"",
            "K1URF>VM1LNX-2 info \"hello from packetd\\r\"",
            "VM1LNX-2>K1URF disconnect request",
            "K1URF>VM1LNX-2 disconnect ack",
        ],
        "{}",
        linux.log()
    );
}
