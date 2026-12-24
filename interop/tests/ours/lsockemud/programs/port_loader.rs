// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;
use urf::packet::double::Double;

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::at_every_interface;
use crate::lsockemud::programs::lsockemud::{Daemon, Packetd};

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "rose0" { rose { address "3100123456"; }; }
interface "ax1" { ax25 { port "hf"; id "KZ2X-3"; }; }
"#;

#[test]
fn a_port_loader_finds_the_configured_ax25_interfaces_through_proc_net_dev_and_siocgifhwaddr() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (double, recorder) = Double::recording();
    recorder.identity_as(at_every_interface());
    let packetd = runtime.block_on(Packetd::serve(double));
    let lsockemud = Daemon::start(&packetd, INTERFACES, "ax0");
    let program = SOURCES.build("port_loader.c", Linking::Linked).start(lsockemud.path(), &[]);
    assert_eq!(program.output(), "ax0 KZ2X-1 up\nax1 KZ2X-3 down\n");
}
