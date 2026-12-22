// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::time::Duration;

use bytes::Bytes;
use testkit::process::env_path;
use testkit::wait::polled;
use urf::types::ax25::Frame;
use urf::types::station;
use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

mod support;
use support::{Background, Exited, Heard, Listener, Lsockemud, PATIENCE};

const RECEIVING: &str = "syslog netromd <7>: receiving NODES broadcast on port vhf from KZ2Y";
const REFUSED: &str = "syslog netromd <3>: netromr: SIOCADDRT: Operation not supported";
const TRANSMITTING: &str = "syslog netromd <7>: transmitting NODES broadcast on port vhf";

const FIRST_BROADCAST: Duration = Duration::from_secs(40);

fn id(callsign: &str) -> station::Id {
    station::Id::try_from(callsign).unwrap()
}

fn netromd(near: &Lsockemud) -> Background {
    let ax25_tools = env_path("AX25TOOLS_PREFIX");
    let etc_ax25 = ax25_tools.join("etc/ax25");
    std::fs::create_dir_all(&etc_ax25).unwrap();
    std::fs::write(etc_ax25.join("nrbroadcast"), "vhf 5 10 0 1\n").unwrap();
    let arguments = ["-d", "-i", "-l", "-p", "1", "-t", "60"];
    let netromd = Background::start(near, &ax25_tools.join("sbin/netromd"), &arguments);
    assert_eq!(netromd.started, Exited::succeeded(""));
    netromd
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn netromd_broadcasts_its_interfaces_node_and_is_refused_the_nodes_it_hears_which_packetd_has() {
    let near = Lsockemud::node();
    let far = support::far_node(&near);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let _far_node = Listener::netrom(&far.sessions.url(), "KZ2Y", Some("KZYNOD")).await;
        let mut heard = Heard::on_vhf(&far, "KZ2X-2", "NODES").await;
        let netromd = netromd(&near);
        netromd.logs(TRANSMITTING, FIRST_BROADCAST);
        let broadcast = Frame {
            src: id("KZ2X-2"),
            dst: id("NODES"),
            via: Vec::new(),
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            },
            pid: Some(Pid::from(0xcf)),
            info: Bytes::from_static(b"\xffKZNODE"),
        };
        assert_eq!(heard.frame().await, broadcast);
        netromd.logs(REFUSED, PATIENCE);
        assert!(netromd.is_running());
        support::learned(&near.packetd, "KZ2Y").await;
        let logged = netromd.stop();
        assert_eq!(
            logged.lines().collect::<BTreeSet<_>>(),
            BTreeSet::from([
                "syslog netromd <6>: starting",
                RECEIVING,
                REFUSED,
                TRANSMITTING,
                "syslog netromd <6>: terminating on SIGTERM",
            ])
        );
    });
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn netromd_leaves_no_route_to_the_stations_own_interface() {
    let near = Lsockemud::node();
    let far = support::far_node(&near);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let _far_node = Listener::netrom(&far.sessions.url(), "KZ2Y", Some("KZYNOD")).await;
        let _netromd = netromd(&near);
        support::learned(&far, "KZ2X-2").await;
        let own_interface = polled(PATIENCE, || {
            let nodes = support::proc_net(&near, "nr_nodes");
            nodes.lines().find(|node| node.starts_with("KZ2X-2 ")).map(str::to_owned)
        });
        assert_eq!(own_interface, None);
    });
}
