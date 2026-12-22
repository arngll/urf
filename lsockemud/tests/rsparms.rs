// SPDX-License-Identifier: ISC

mod support;
use support::{Exited, Lsockemud};

fn rsparms(near: &Lsockemud, arguments: &[&str]) -> Exited {
    support::ax25_tool(near, "sbin/rsparms", arguments)
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rsparms_nodes_adds_lists_and_deletes_rose_routes() {
    let near = Lsockemud::rose();
    for address in ["3100999999", "3100/4"] {
        assert_eq!(
            rsparms(&near, &["-nodes", "add", address, "vhf", "KZ2W"]),
            Exited::succeeded(""),
            "{address}"
        );
    }
    assert_eq!(
        support::proc_net(&near, "rose_nodes"),
        "address    mask n neigh neigh neigh\n\
          3100765432 0010 1 00001\n\
          3100999999 0010 1 00002\n\
          3100000000 0004 1 00002\n"
    );
    assert_eq!(
        support::proc_net(&near, "rose_neigh"),
        "addr  callsign  dev  count use mode restart  t0  tf digipeaters\n\
          00001 KZ2Y-0    ax0      1   0  DTE      no   0   0\n\
          00002 KZ2W-0    ax0      2   0  DTE      no   0   0\n"
    );
    assert_eq!(
        rsparms(&near, &["-nodes", "list"]),
        Exited::succeeded(
            "3100765432/0010 -> ax0    KZ2Y-0   \n\
              3100999999/0010 -> ax0    KZ2W-0   \n\
              3100000000/0004 -> ax0    KZ2W-0   \n"
        )
    );

    for address in ["3100999999", "3100/4"] {
        assert_eq!(
            rsparms(&near, &["-nodes", "del", address, "vhf", "KZ2W"]),
            Exited::succeeded(""),
            "{address}"
        );
    }
    assert_eq!(
        support::proc_net(&near, "rose_nodes"),
        "address    mask n neigh neigh neigh\n\
          3100765432 0010 1 00001\n"
    );
    assert_eq!(
        rsparms(&near, &["-nodes", "del", "3100/4", "vhf", "KZ2W"]),
        Exited::failed("rsparms: SIOCDELRT: Invalid argument\n")
    );
    assert_eq!(
        rsparms(&near, &["-nodes", "add", "3100888888", "nosuch", "KZ2W"]),
        Exited::failed("rsparms: nodes: invalid port name - nosuch\n")
    );
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rsparms_call_sets_the_callsign_packetd_gives_the_rose_node_and_is_refused_any_other() {
    let near = Lsockemud::rose();
    assert_eq!(rsparms(&near, &["-call", "KZ2X"]), Exited::succeeded(""));
    for callsign in ["KZ2X-9", "none"] {
        assert_eq!(
            rsparms(&near, &["-call", callsign]),
            Exited::failed("rsparms: ioctl: Operation not permitted\n"),
            "{callsign}"
        );
    }
}
