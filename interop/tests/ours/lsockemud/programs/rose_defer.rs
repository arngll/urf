// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};

use interop::lsockemud::as_stationd_starts;
use rax25_testkit::program::Linking;
use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::process::{ChildGuard, spawn_command};
use testkit::{log_dir, socket_at};
use urf::service::testing::Stationd;

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::lsockemud::PATIENCE;

struct Node {
    name: &'static str,
    callsign: &'static str,
    address: &'static str,
}

const NEAR: Node = Node { name: "near", callsign: "KZ2X", address: "3100123456" };
const FAR: Node = Node { name: "far", callsign: "KZ2Y", address: "3100765432" };

struct Served {
    socket: PathBuf,
    _lsockemud: ChildGuard,
    _stationd: Stationd,
    _packetd: Packetd,
}

impl Served {
    fn start(bins: &Bins, dir: &Path, ether: &Ether, node: &Node, neighbor: &Node) -> Self {
        let Node { name, callsign, address } = node;
        let route =
            format!("route \"{}\" via=\"{}\" port=\"vhf\"", neighbor.address, neighbor.callsign);
        let station = Station::new(callsign, &ether.at)
            .port("vhf", "2m")
            .block("rose {\n}\n")
            .rose(address, &route);
        let packetd = Packetd::start(bins, dir, name, &station);

        let socket = socket_at(dir, &format!("{name}-lsockemud.sock"));
        let (mut command, stationd) = as_stationd_starts(
            packetd.sessions.url().parse().unwrap(),
            &packetd.control,
            &socket,
            &format!(r#"interface "rose0" {{ rose {{ address "{address}"; }}; }}"#),
        );
        command.env("RUST_LOG", "lsockemud=debug");
        let lsockemud = spawn_command(command, &dir.join(format!("{name}-lsockemud.log")));
        lsockemud.says("lsockemud up", PATIENCE);
        lsockemud.says("packetd attached", PATIENCE);
        Self { socket, _lsockemud: lsockemud, _stationd: stationd, _packetd: packetd }
    }
}

const LISTENING: &str = "socket: descriptor EDOM\n\
                         bind: 0 EDOM\n\
                         setsockopt(ROSE_DEFER): 0 EDOM\n\
                         listen: 0 EDOM\n";

const ACCEPTED_ONE_AND_CLEARED_ONE: &str = "accept: descriptor EDOM\n\
                                            \x20 caller: KZ2X-7 at 3100123456\n\
                                            ioctl(SIOCRSACCEPT): 0 EDOM\n\
                                            read: 6 EDOM\n\
                                            \x20 | hello\n\
                                            write: 8 EDOM\n\
                                            read: -1 ENOTCONN\n\
                                            close: 0 EDOM\n\
                                            accept: descriptor EDOM\n\
                                            \x20 caller: KZ2X-7 at 3100123456\n\
                                            ioctl(SIOCRSSCAUSE): 0 EDOM\n\
                                            write: 6 EDOM\n\
                                            recv(MSG_DONTWAIT): -1 EAGAIN\n\
                                            close: 0 EDOM\n\
                                            close: 0 EDOM\n";

const CONVERSED_AND_WAS_REFUSED: &str = "socket: descriptor EDOM\n\
                                         bind: 0 EDOM\n\
                                         connect: 0 EDOM\n\
                                         write: 6 EDOM\n\
                                         read: 8 EDOM\n\
                                         \x20 | welcome\n\
                                         close: 0 EDOM\n\
                                         socket: descriptor EDOM\n\
                                         bind: 0 EDOM\n\
                                         connect: -1 ECONNREFUSED\n\
                                         ioctl(SIOCRSGCAUSE): 0 EDOM\n\
                                         \x20 cause: 0b diagnostic: 2a\n\
                                         recv(MSG_DONTWAIT): -1 EAGAIN\n\
                                         close: 0 EDOM\n";

#[test]
fn a_program_with_rose_defer_accepts_one_call_and_clears_another_with_a_cause_the_caller_reads() {
    let dir = log_dir();
    let bins = Bins::from_env();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let near = Served::start(&bins, &dir, &ether, &NEAR, &FAR);
    let far = Served::start(&bins, &dir, &ether, &FAR, &NEAR);

    let answer = SOURCES.build("rose_defer_answer.c", Linking::Linked);
    let mut answering = answer.start(&far.socket, &[]);
    answering.printed(LISTENING);
    let call = SOURCES.build("rose_defer_call.c", Linking::Linked);
    let calling = call.start(&near.socket, &[]);

    assert_eq!(calling.output(), CONVERSED_AND_WAS_REFUSED);
    assert_eq!(answering.output(), format!("{LISTENING}{ACCEPTED_ONE_AND_CLEARED_ONE}"));
}
