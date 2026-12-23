// SPDX-License-Identifier: ISC

use rax25_testkit::program::{Linking, Sources};
use urf::packet::double::{Double, serve_at};

use crate::calls::at_nr0;
use crate::lsockemud::Daemon;

const LIBRAX25S_SOURCES: Sources = Sources {
    directory: concat!(env!("CARGO_MANIFEST_DIR"), "/../librax25/tests/c"),
    target_tmpdir: env!("CARGO_TARGET_TMPDIR"),
};

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "rose0" { rose { address "3100123456"; }; }
interface "ax2" { ax25 { port "hf"; id "KZ2X-5"; }; }
"#;

#[test]
fn an_ax25_port_is_on_the_interface_lsockemud_serves_with_its_callsign() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (double, recorder) = Double::recording();
    recorder.identity_as(at_nr0());
    let packetd = runtime.block_on(serve_at(double));
    let lsockemud = Daemon::start(&packetd, INTERFACES, "ax0");
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("axports");
    let program = LIBRAX25S_SOURCES.build("axports.c", Linking::Linked);
    let expected = include_str!("../../../librax25/tests/c/axports.interfaces.txt");
    assert_eq!(program.start_with_ports(lsockemud.path(), &file).output(), expected);
}
