// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use testkit::packetd::Packetd;
use testkit::process::{ChildGuard, spawn_with};
use testkit::write_file;
use urf::ax25;
use urf::packet::calls::Rose as RoseCalls;
use urf::rose;
use urf::station;

use interop::lsockemud as support;
use support::{AXPORTS, Caller, FAR_X121, Listener, NEAR_X121, NRPORTS, PATIENCE, RSPORTS, x121};

fn id(callsign: &str) -> station::Id {
    station::Id::try_from(callsign).unwrap()
}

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

const WP_RETRY: Duration = Duration::from_secs(30);

const USER_CALL: [&str; 2] = ["KZ2X-8", "765432"];

struct Node {
    near: support::Lsockemud,
    far: Packetd,
    fpad: ChildGuard,
    fpacwpd: ChildGuard,
}

impl Node {
    fn start() -> Self {
        let fpac = support::fpac();
        let near = support::Lsockemud::rose_without_association();
        let far = support::far_rose_node(&near);
        let etc_ax25 = support::fpac_configuration(&near);
        std::fs::create_dir_all(&etc_ax25).unwrap();
        write_file(&etc_ax25, "axports", AXPORTS);
        write_file(&etc_ax25, "nrports", NRPORTS);
        write_file(&etc_ax25, "rsports", RSPORTS);
        write_file(&etc_ax25, "fpac.conf", FPAC_CONF);
        write_file(&etc_ax25, "fpac.nodes", FPAC_NODES);
        write_file(&etc_ax25, "fpac.routes", FPAC_ROUTES);

        let syslog = support::shared(&near.dir, "syslog");
        let preload = support::preload_variable_with(&syslog);
        let path = format!("{}:/usr/bin:/bin", fpac.join("sbin").display());
        let [socket, config] = near.environment();
        let environment = [
            (preload.0, preload.1.as_str()),
            (socket.0, socket.1.to_str().unwrap()),
            (config.0, etc_ax25.to_str().unwrap()),
            ("PATH", path.as_str()),
        ];
        let fpad_log = near.dir.join("fpad.log");
        let fpad = spawn_with(&fpac.join("sbin/fpad"), &["-d"], &fpad_log, &environment);
        fpad.says("FPAD runs in foreground", PATIENCE);
        let database = near.dir.join("fpacwp3.dat");
        let arguments = ["-d", "-f", database.to_str().unwrap()];
        let fpacwpd_log = near.dir.join("fpacwpd.log");
        let fpacwpd =
            spawn_with(&fpac.join("sbin/fpacwpd"), &arguments, &fpacwpd_log, &environment);
        fpad.says("FPAD opened WP service", WP_RETRY);
        Self { near, far, fpad, fpacwpd }
    }
}

fn not_information(output: &[u8]) -> Vec<String> {
    let output = String::from_utf8(output.to_vec()).unwrap();
    let information = |line: &&str| {
        let priority = line.strip_prefix("syslog ").and_then(|line| line.split_once(' '));
        matches!(priority, Some((_, rest)) if rest.starts_with("<6>: ") || rest.starts_with("<7>: "))
    };
    output.lines().filter(|line| !information(line)).map(str::to_owned).collect()
}

const PROMPT: &str = "KZ2X-8 (Commands = ?) : ";

const COMMANDS: &str = "?, Alias, APplications, Bye, COLor, Connect, Dest, DNic, DOc, Finger\r\
                        Help, HNodes, HOst, HRD, Info, LAng, Links, Mheard, MRoutes, NEtrom\r\
                        NNetrom, Nodes, PIng, Ports, QSl, Quit, ROse, Routes, RS_NEigh, RS_NOdes\r\
                        Status, STHeure, STJour, SYSop, Telnet, Users, Wp\r\
                        \r";

const PORTS: &str = "Ports:\r\
                     \x1b[1;93mPort   \x1b[0m \x1b[1;93mCallsign  \x1b[0m \
                     \x1b[1;93mDev   \x1b[0m \x1b[1;93mDescription\x1b[0m\r\
                     vhf     KZ2X-1     ax0    VHF\r\
                     hf      KZ2X-3     ax1    HF\r\
                     uhf     KZ2X-5     (null) UHF\r\
                     rose0   3100123456 rose0  ROSE port 123456\r\
                     netrom  KZ2X-2     nr0    NET/ROM\r\
                     \r";

const NETROM_NEIGHBORS: &str = "NetRom Neighbours:\r\
                                \x1b[1;93maddr  callsign  dev  qual lock count failed digipeaters\x1b[0m\r\
                                No NetRom neighbour\r\
                                \r";

async fn heard_until(caller: &mut Caller<RoseCalls>, last: &str) -> String {
    let mut text = String::new();
    while !text.ends_with(last) {
        text.push_str(std::str::from_utf8(&caller.heard().await).unwrap());
    }
    text
}

async fn command(caller: &mut Caller<RoseCalls>, line: &'static [u8]) -> String {
    caller.send(line).await;
    heard_until(caller, PROMPT).await
}

async fn at_the_node(far: &Packetd) -> Caller<RoseCalls> {
    let mut caller = Caller::rose(far, "KZ2Y-5", NEAR_X121, "KZ2X-8").await;
    let greeting = heard_until(&mut caller, PROMPT).await;
    assert!(greeting.starts_with("User call : \x1b[1;92mKZ2Y-5\x1b[0m\r"), "{greeting:?}");
    caller
}

fn stopped(fpad: ChildGuard, fpacwpd: ChildGuard) -> Vec<String> {
    fpad.sigterm();
    let output = fpad.wait_exit(PATIENCE);
    fpacwpd.sigterm();
    fpacwpd.wait_exit(PATIENCE);
    not_information(&output.stderr)
}

#[test]
fn a_user_calls_through_fpad_to_a_station_at_the_far_rose_address() {
    let Node { near: _near, far, fpad, fpacwpd } = Node::start();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (far_end, caller) = runtime.block_on(async {
        let echo = Listener::rose(&far.sessions.url(), "KZ2Y-7", FAR_X121).await;
        let echoed = tokio::spawn(echo.echo());
        let mut caller =
            Caller::call_through_until_answered(&far, "KZ2Y-5", "KZ2Y-7", &USER_CALL).await;
        assert_eq!(caller.heard().await, &b"*** Connecting KZ2Y-7 @ 3100,765432\r"[..]);
        assert_eq!(caller.heard().await, &b"*** Connection done\r"[..]);
        caller.send(b"hello through fpad\r").await;
        assert_eq!(caller.heard().await, &b"hello through fpad\r"[..]);
        fpad.sigterm();
        let far_end = tokio::time::timeout(PATIENCE, echoed).await.expect("the far call ends");
        (far_end.unwrap(), caller.closed().await)
    });

    let caller_at_near = rose::wire::Station { address: x121(NEAR_X121), ax25: id("KZ2Y-5") };
    assert_eq!(far_end.caller.remote, caller_at_near.into());
    assert_eq!(far_end.heard, [&b"hello through fpad\r"[..]]);
    assert_eq!(caller, b"");
    let output = fpad.wait_exit(PATIENCE);
    assert_eq!(not_information(&output.stderr), Vec::<String>::new());
    let foreground = "Configuring routes :\n\
                      Route 3100765432 -> KZ2Y (vhf)\n\
                      \n\
                      FPAD : ROSE address 3100123456 already bound to device rose0\n\
                      FPAD runs in foreground\n\
                      FPAD opened WP service\n";
    assert_eq!(String::from_utf8(output.stdout).unwrap(), foreground);
    fpacwpd.sigterm();
    fpacwpd.wait_exit(PATIENCE);
}

fn under(pid: u8, data: &'static [u8]) -> ax25::wire::Under {
    ax25::wire::Under { pid, data: Bytes::from_static(data) }
}

#[test]
fn a_users_frame_under_pid_0xcc_crosses_fpad_as_qualified_data_and_one_comes_back_under_pid_0x7f() {
    let Node { near: _near, far, fpad, fpacwpd } = Node::start();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let far_end = runtime.block_on(async {
        let listener = Listener::rose(&far.sessions.url(), "KZ2Y-7", FAR_X121).await;
        let echoed = tokio::spawn(listener.echo_a_qualified_packet());
        let mut caller = Caller::call_through_with_every_pid_until_answered(
            &far, "KZ2Y-5", "KZ2Y-7", &USER_CALL,
        )
        .await;
        let connecting = under(0xF0, b"*** Connecting KZ2Y-7 @ 3100,765432\r");
        assert_eq!(caller.heard_under().await, connecting);
        assert_eq!(caller.heard_under().await, under(0xF0, b"*** Connection done\r"));
        caller.send_under(under(0xCC, b"not text")).await;
        assert_eq!(caller.heard_under().await, under(0x7F, b"\xccnot text"));
        drop(caller);
        tokio::time::timeout(PATIENCE, echoed).await.expect("the far call ends").unwrap()
    });

    assert_eq!(far_end, &b"\x7f\xccnot text"[..]);
    assert_eq!(stopped(fpad, fpacwpd), Vec::<String>::new());
}

#[test]
fn fpad_clears_the_rose_call_when_the_user_disconnects() {
    let Node { near: _near, far, fpad, fpacwpd } = Node::start();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let far_end = runtime.block_on(async {
        let echo = Listener::rose(&far.sessions.url(), "KZ2Y-7", FAR_X121).await;
        let echoed = tokio::spawn(echo.echo());
        let mut caller =
            Caller::call_through_until_answered(&far, "KZ2Y-5", "KZ2Y-7", &USER_CALL).await;
        assert_eq!(caller.heard().await, &b"*** Connecting KZ2Y-7 @ 3100,765432\r"[..]);
        assert_eq!(caller.heard().await, &b"*** Connection done\r"[..]);
        caller.send(b"goodbye\r").await;
        assert_eq!(caller.heard().await, &b"goodbye\r"[..]);
        drop(caller);
        tokio::time::timeout(PATIENCE, echoed).await
    });

    fpad.sigterm();
    let output = fpad.wait_exit(PATIENCE);
    fpacwpd.sigterm();
    fpacwpd.wait_exit(PATIENCE);
    let far_end = far_end.expect("fpad clears the far call").unwrap();
    assert_eq!(far_end.heard, [&b"goodbye\r"[..]]);
    assert_eq!(not_information(&output.stderr), Vec::<String>::new());
}

#[test]
fn a_rose_call_to_the_nodes_callsign_is_answered_by_fpacnode_with_a_line_each_way() {
    let Node { near: _near, far, fpad, fpacwpd } = Node::start();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (commands, ports, netrom) = runtime.block_on(async {
        let mut caller = at_the_node(&far).await;
        let commands = command(&mut caller, b"?\r").await;
        let ports = command(&mut caller, b"Ports\r").await;
        let netrom = command(&mut caller, b"NNetrom\r").await;
        (commands, ports, netrom)
    });

    assert_eq!(commands, format!("{COMMANDS}{PROMPT}"));
    assert_eq!(ports, format!("{PORTS}{PROMPT}"));
    assert_eq!(netrom, format!("{NETROM_NEIGHBORS}{PROMPT}"));
    assert_eq!(stopped(fpad, fpacwpd), Vec::<String>::new());
}

#[test]
fn a_call_placed_outward_from_fpacnode_reaches_a_station_at_the_far_rose_address() {
    let Node { near: _near, far, fpad, fpacwpd } = Node::start();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (progress, far_end) = runtime.block_on(async {
        let echo = Listener::rose(&far.sessions.url(), "KZ2Y-7", FAR_X121).await;
        let echoed = tokio::spawn(echo.echo());
        let mut caller = at_the_node(&far).await;
        caller.send(b"C KZ2Y-7 3100765432\r").await;
        let progress = heard_until(&mut caller, "(Escape: ~. )\r").await;
        caller.send(b"hello outward\r").await;
        assert_eq!(caller.heard().await, &b"hello outward\r"[..]);
        drop(caller);
        let far_end = tokio::time::timeout(PATIENCE, echoed).await.expect("the far call ends");
        (progress, far_end.unwrap())
    });

    let expected = "*** Relaying via KZ2Y...\r\
                    Trying KZ2Y-7 @ 3100,765432... Type <RETURN> to abort\r\
                    *** Connected to KZ2Y-7 @ 3100,765432 (Escape: ~. )\r";
    assert_eq!(progress, expected);
    let caller_at_near = rose::wire::Station { address: x121(NEAR_X121), ax25: id("KZ2Y-5") };
    assert_eq!(far_end.caller.remote, caller_at_near.into());
    assert_eq!(far_end.heard, [&b"hello outward\r"[..]]);
    assert_eq!(stopped(fpad, fpacwpd), Vec::<String>::new());
}

#[test]
fn a_rose_call_for_a_users_callsign_comes_out_through_fpad_as_an_ax25_call_through_the_node() {
    let Node { near: _near, far, fpad, fpacwpd } = Node::start();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let user_end = runtime.block_on(async {
        let user = Listener::ax25(&far.sessions.url(), "KZ2Y-3").await;
        let echoed = tokio::spawn(user.echo());
        let mut caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, "KZ2Y-3").await;
        caller.send(b"hello user\r").await;
        assert_eq!(caller.heard().await, &b"hello user\r"[..]);
        drop(caller);
        tokio::time::timeout(PATIENCE, echoed).await.expect("the user's call ends").unwrap()
    });

    assert_eq!(user_end.caller.remote, id("KZ2Y-5"));
    let path_back: Vec<station::Id> = ["KZ2X-8", "765432"].map(id).to_vec();
    assert_eq!(&user_end.caller.via[..], &path_back[..]);
    assert_eq!(user_end.heard, [&b"hello user\r"[..]]);
    assert_eq!(stopped(fpad, fpacwpd), Vec::<String>::new());
}
