// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::process::{env_path, spawn_with};
use testkit::write_file;

mod support;
use support::PATIENCE;

const FPAC_CONF: &str = "\
L2call    = KZ2X-8
L3call    = KZ2X
Trcall    = KZ2X-10
DNIC      = 3100
Address   = 123456
Coverage  =
InetPort  = 10093
InetAddr  = 44.128.0.1
Password  = not-a-password
City      = Nowhere
State     = NJ
Country   = USA
Locator   = FN20XR
UserPort  = *
DefPort   = vhf
";

const FPAC_NODES: &str = "\
Node = FAR
 Path = KZ2Y
 DNIC = 3100
 Address = 765432
 Port = vhf
 NoWp = 1
End
";

const FPAC_ROUTES: &str = "\
Routes
DNIC = 3100
765432 = FAR
End
";

const STARTING: Duration = Duration::from_secs(5);

#[test]
#[ignore = "builds libax25 and FPAC: tools/interop.sh"]
fn fpad_starts_through_lsockemud_and_stays_up() {
    let fpac = env_path("FPAC_PREFIX");
    let near = support::Lsockemud::rose_without_association();
    let _far = support::far_rose_node(&near);
    let etc_ax25 = near.libax25.join("etc/ax25");
    write_file(&etc_ax25, "fpac.conf", FPAC_CONF);
    write_file(&etc_ax25, "fpac.nodes", FPAC_NODES);
    write_file(&etc_ax25, "fpac.routes", FPAC_ROUTES);

    let librax25 = support::librax25().join("librax25.so");
    let mut fpad = spawn_with(
        &fpac.join("sbin/fpad"),
        &["-d"],
        &near.dir.join("fpad.log"),
        &[
            ("LD_PRELOAD", librax25.to_str().unwrap()),
            (rax25_wire::SOCKET_VARIABLE, near.socket.to_str().unwrap()),
        ],
    );
    std::thread::sleep(STARTING);
    assert_eq!(fpad.try_wait(), None, "fpad stopped: {}", fpad.output_so_far());

    fpad.sigterm();
    let output = fpad.wait_exit(PATIENCE);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
}
