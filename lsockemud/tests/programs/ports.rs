// SPDX-License-Identifier: ISC

use rax25_testkit::program::{Linking, Sources};
use urf::packet::double::Double;
use urf::types::rose::Address;
use urf::types::station::testing::id;
use urf::wire::rose::Node;
use urf::wire::station::Identity;

use crate::calls::at_nr0;
use crate::lsockemud::{Daemon, Packetd};

const LIBRAX25S_SOURCES: Sources = Sources {
    directory: concat!(env!("CARGO_MANIFEST_DIR"), "/../librax25/tests/c"),
    target_tmpdir: env!("CARGO_TARGET_TMPDIR"),
};

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "rose0" { rose { address "3100123456"; }; }
interface "ax2" { ax25 { port "hf"; id "KZ2X-5"; }; }
"#;

fn answers_with_interfaces(identity: Identity, ready: &str, source: &str, file: &str) -> String {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (double, recorder) = Double::recording();
    recorder.identity_as(identity);
    let packetd = runtime.block_on(Packetd::serve(double));
    let lsockemud = Daemon::start(&packetd, INTERFACES, ready);
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join(file);
    let program = LIBRAX25S_SOURCES.build(source, Linking::Linked);
    program.start_with_ports(lsockemud.path(), &file).output()
}

#[test]
fn an_ax25_port_is_on_the_interface_lsockemud_serves_with_its_callsign() {
    let expected = include_str!("../../../librax25/tests/c/axports.interfaces.txt");
    assert_eq!(answers_with_interfaces(at_nr0(), "ax0", "axports.c", "axports"), expected);
}

#[test]
fn a_netrom_port_is_on_the_interface_lsockemud_serves_with_its_callsign() {
    let expected = include_str!("../../../librax25/tests/c/nrports.interfaces.txt");
    assert_eq!(answers_with_interfaces(at_nr0(), "nr0", "nrports.c", "nrports"), expected);
}

#[test]
fn a_rose_port_is_on_the_interface_lsockemud_serves_with_its_address() {
    let node = Node {
        ax25: id("KZ2X"),
        address: Address::parse_str("3100123456").unwrap(),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    let identity = Identity { rose: Some(node), ..at_nr0() };
    let expected = include_str!("../../../librax25/tests/c/rsports.interfaces.txt");
    assert_eq!(answers_with_interfaces(identity, "rose0", "rsports.c", "rsports"), expected);
}
