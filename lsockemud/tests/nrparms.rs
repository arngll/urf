// SPDX-License-Identifier: ISC

mod support;
use support::{Exited, Lsockemud};

const NODES: &str = "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh\n";
const NEIGHBORS: &str = "addr  callsign  dev  qual lock count failed digipeaters\n";

fn nrparms(near: &Lsockemud, arguments: &[&str]) -> Exited {
    support::ax25_tool(near, "sbin/nrparms", arguments)
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn nrparms_routes_adds_and_deletes_a_neighbor_with_its_quality() {
    let near = Lsockemud::node();
    assert_eq!(nrparms(&near, &["-routes", "vhf", "KZ2W", "+", "150"]), Exited::succeeded(""));
    let neighbors = [NEIGHBORS, "00001 KZ2W-0    ax0   150    1     1      0\n"].concat();
    assert_eq!(support::proc_net(&near, "nr_neigh"), neighbors);

    assert_eq!(nrparms(&near, &["-routes", "vhf", "KZ2W", "-", "150"]), Exited::succeeded(""));
    assert_eq!(support::proc_net(&near, "nr_neigh"), NEIGHBORS);
    assert_eq!(
        nrparms(&near, &["-routes", "vhf", "KZ2W", "-", "150"]),
        Exited::failed("nrparms: SIOCDELRT: Invalid argument\n")
    );
    assert_eq!(
        nrparms(&near, &["-routes", "nosuch", "KZ2W", "+", "150"]),
        Exited::failed("nrparms: routes: invalid port name - nosuch\n")
    );
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn nrparms_nodes_is_refused_since_packetd_accepts_no_node_from_a_client() {
    let near = Lsockemud::node();
    let node = |sign| ["-nodes", "KZ2Z", sign, "KZZNOD", "120", "5", "vhf", "KZ2Y"];
    assert_eq!(
        nrparms(&near, &node("+")),
        Exited::failed("nrparms: SIOCADDRT: Operation not supported\n")
    );
    assert_eq!(
        nrparms(&near, &node("-")),
        Exited::failed("nrparms: SIOCDELRT: Operation not supported\n")
    );
    assert_eq!(support::proc_net(&near, "nr_nodes"), NODES);
    assert_eq!(support::proc_net(&near, "nr_neigh"), NEIGHBORS);
}
