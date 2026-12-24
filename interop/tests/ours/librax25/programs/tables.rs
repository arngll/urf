// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;
use rax25_testkit::script::{Lsockemud, text};
use rax25_wire::{Reply, Request};

use crate::librax25::programs::SOURCES;

const AX25: &str = "\
ffff888012345678 ax0 KZ2X-1* KZ2Y-0,RELAY-0*,WIDE2-1 3 1 2 1 4 10 0 3 250 300 1 5 2 10 2 4 256 70000 12 4242
0000000000000000 ??? KZ2X-2 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 * * *
";

const AX25_ROUTE: &str = "callsign  dev  mode digipeaters
KZ2Y-0    ax0     *
N0CALL-0  ???    vc RELAY-0
";

const AX25_CALLS: &str = "Policy: 0
  1000 KZ2X-7
    17 KZ2X-0
";

const NR: &str = "\
user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode
KZ2X-2    KZ2Y-0    KZ2X-2    nr0  01/02 03/04  3   1   2   1   5/120  1/05 100/180   2/020  1/03   4     7     8 4243
";

const NR_NEIGH: &str = "addr  callsign  dev  qual lock count failed digipeaters
00001 KZ2Y-0    ax0   200    0     2      0
00002 KZ2Z-0    ax0   192    1     1      3 RELAY-0
00010 KZ2W-15   ax1    10    0     0      0
";

const NR_NODES: &str = "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh
KZ2Y-0    KZYNOD   1 1  200   6 00001
KZ2Z-0    *        2 3  200   6 00002  140   5 00001   10   1 00010
";

const ROSE: &str = "\
dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode
3100765432 KZ2Y-9    3100123456 KZ2X-7    rose0 0A3 00001  3  1  2  1   4 200 180 170   5   0/000     6     9 4244
*          *         3100123456 ??????-?  ???   000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4245
";

const ROSE_NEIGH: &str = "addr  callsign  dev  count use mode restart  t0  tf digipeaters
00001 KZ2Y-0    ax0      1   2  DTE     yes   0   0
00010 RSLOOP-0  ???      0  -1  DCE      no  12   3 RELAY-0
";

const ROSE_NODES: &str = "address    mask n neigh neigh neigh
3100765432 0010 1 00001
3100000000 0004 3 00001 00010 00003
";

const ROSE_ROUTES: &str = "\
lci  address     callsign   neigh  <-> lci  address     callsign   neigh
001  3100123456  KZ2X-7     00001      002  3100765432  KZ2Y-9     00010
000  *           *          00000      00A  3100765432  KZ2Y-9     00001
";

const NO_DEVICES: &str = "";

const NRPORTS: &str = "netrom KZ2X-2 KZNODE 236 NET/ROM\nother KZ2X OTHER 236 a second node\n";

const ANSWERS: &str = include_str!("../../../../src/librax25/c/tables.txt");

const READ: [(&str, &str); 20] = [
    ("ax25", AX25),
    ("ax25", AX25),
    ("ax25", AX25),
    ("ax25_route", AX25_ROUTE),
    ("ax25_calls", AX25_CALLS),
    ("ax25_calls", AX25_CALLS),
    ("nr", NR),
    ("nr_neigh", NR_NEIGH),
    ("nr_nodes", NR_NODES),
    ("dev", NO_DEVICES),
    ("nr_nodes", NR_NODES),
    ("nr_neigh", NR_NEIGH),
    ("nr_nodes", NR_NODES),
    ("nr_neigh", NR_NEIGH),
    ("nr_nodes", NR_NODES),
    ("nr_nodes", NR_NODES),
    ("rose", ROSE),
    ("rose_neigh", ROSE_NEIGH),
    ("rose_nodes", ROSE_NODES),
    ("rose_routes", ROSE_ROUTES),
];

fn open(file: &str) -> Request {
    Request::Open { path: format!("/proc/net/{file}").into_bytes() }
}

fn tables(linking: Linking) {
    let directory = tempfile::tempdir().unwrap();
    let nrports = directory.path().join("nrports");
    std::fs::write(&nrports, NRPORTS).unwrap();
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("tables.c", linking).start_with_ports(lsockemud.path(), &nrports);
    for (file, content) in READ {
        let done = Reply::Done { result: 0, data: Vec::new() };
        lsockemud.asked(open(file)).alone().attaching(&done, text(content));
    }
    lsockemud.asked(open("rose_routes")).alone().reply(&Reply::Failed { errno: libc::EIO });
    assert_eq!(program.output(), ANSWERS);
    lsockemud.heard_nothing();
}

#[test]
fn the_kernels_tables_are_read_into_lists_and_searched() {
    tables(Linking::Linked);
}

#[test]
fn the_kernels_tables_are_read_into_lists_in_a_program_linked_statically() {
    tables(Linking::Static);
}
