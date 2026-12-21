// SPDX-License-Identifier: ISC

use testkit::packetd::{Packetd, Station};
use testkit::process::env_path;
use tokio::process::Command;
use tokio::time::timeout;

mod support;
use support::{PATIENCE, Unconnected};

#[test]
#[ignore = "builds libax25 and beacon: tools/interop.sh"]
fn beacon_sends_its_text_once_to_ident_from_its_ports_address_through_lsockemud() {
    let ax25_tools = env_path("AX25TOOLS_PREFIX");
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut ident = Unconnected::bind(&far, "IDENT").await;
        let beacon = Command::new(ax25_tools.join("sbin/beacon"))
            .args(["-f", "-s", "vhf", "KZ2X-1 on 2m"])
            .env("LD_PRELOAD", support::librax25().join("librax25.so"))
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
            .kill_on_drop(true)
            .output();
        let output = timeout(PATIENCE, beacon).await.expect("beacon exits").unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
        assert!(output.status.success(), "{}", output.status);

        let heard = ident.received().await;
        assert_eq!(heard, support::ui("KZ2X-1", "IDENT", b"KZ2X-1 on 2m", &heard));
    });
}
