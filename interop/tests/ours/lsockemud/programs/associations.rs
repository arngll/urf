// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;
use rustix::process::getuid;

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::Station;

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
user 4000 "KZ2X"
"#;

#[test]
fn a_program_binds_the_association_it_adds_and_the_address_it_asks_for_once_it_deletes_it() {
    let station = Station::serving(INTERFACES, "ax0");
    let output = SOURCES
        .build("associations.c", Linking::Linked)
        .start(station.lsockemud.path(), &[])
        .output();
    let uid = getuid().as_raw();
    let expected = format!(
        "socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         ioctl(SIOCAX25ADDUID, G4KLX): 0 EDOM\n\
         socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         bind: 0 EDOM\n\
         getsockname: 0 EDOM\n\
         \x20 length: 72\n\
         \x20 G4KLX via KZ2X-1\n\
         open(/proc/net/ax25_calls): descriptor EDOM\n\
         \x20 | Policy: 0\n\
         \x20 | {uid:>6} G4KLX-0\n\
         \x20 |   4000 KZ2X-0\n\
         ioctl(SIOCAX25DELUID, G4KLX): 0 EDOM\n\
         open(/proc/net/ax25_calls): descriptor EDOM\n\
         \x20 | Policy: 0\n\
         \x20 |   4000 KZ2X-0\n\
         socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         bind: 0 EDOM\n\
         getsockname: 0 EDOM\n\
         \x20 length: 72\n\
         \x20 KZ2X-7 via KZ2X-1\n"
    );
    assert_eq!(output, expected);
}
