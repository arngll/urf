// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::process::Stdio;

use testkit::packetd::Packetd;
use testkit::process::env_path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::timeout;
use urf::types::station;
use urf::wire::ax25;
use urf::wire::rose::{Cause, Party, Workaround};
use urf::wire::station::NeighborOptions;

mod support;
use support::{Caller, Exited, FAR_X121, Heard, Listener, NEAR_X121, PATIENCE, ROSE_USER, x121};

fn id(callsign: &str) -> station::Id {
    station::Id::try_from(callsign).unwrap()
}

#[test]
#[ignore = "builds libax25 and call: tools/interop.sh"]
fn call_connects_over_rose_through_lsockemud_to_the_far_station_by_its_address_and_callsign_and_exchanges_text()
 {
    let near = support::Lsockemud::rose();
    let far = support::far_rose_node(&near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let conversation = runtime.block_on(async {
        let echo = Listener::rose(&far.sessions.url(), "KZ2Y-9", FAR_X121).await;
        support::converse_over_rose(&near, echo, "KZ2Y-9", FAR_X121).await
    });
    assert_eq!(conversation.echoed, "hello from call\n");
    assert!(conversation.status.success(), "{}: {}", conversation.status, conversation.stderr);
    assert_eq!(conversation.rest, "");
    assert_eq!(conversation.stderr, "");
    assert_eq!(
        conversation.far.caller,
        Party { address: x121(NEAR_X121), ax25: Some(id(ROSE_USER)) }
    );
    assert_eq!(conversation.far.heard, [&b"hello from call\r"[..]]);
}

#[test]
#[ignore = "builds libax25 and call: tools/interop.sh"]
fn call_over_rose_for_a_user_with_no_associated_callsign_is_refused_with_einval_and_fails() {
    let near = support::Lsockemud::rose_without_association();
    let call = env_path("AX25APPS_PREFIX").join("bin/call");
    let refused = Exited {
        stdout: "\n".to_owned(),
        stderr: "connect: Invalid argument\n".to_owned(),
        code: Some(1),
    };
    assert_eq!(support::run(&near, &call, &["-r", "-S", "rose", "KZ2Y-9", FAR_X121]), refused);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_600_octet_write_on_a_rose_socket_reaches_the_far_station_as_one_message_in_three_data_packets()
{
    let near = support::Lsockemud::rose();
    let far = support::far_rose_node(&near);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let lengths = runtime.block_on(async {
        let mut heard = Heard::on_vhf(&far, "KZ2X", "KZ2Y").await;
        write_600_octets(&near, &far, 3).await;
        heard.rose_data(600).await
    });
    assert_eq!(lengths, [253, 253, 94]);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_600_octet_write_through_a_neighbor_with_message_per_packet_reaches_the_far_station_as_one_data_packet()
 {
    let near = support::Lsockemud::rose_unrouted();
    let far = support::far_rose_node_unrouted(&near);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let far_options = segmenting_and(Workaround::LongDataPackets);
        support::neighbor_added(&far, "KZ2X", &[], far_options).await;
        let near_options = segmenting_and(Workaround::MessagePerPacket);
        support::neighbor_added(&near.packetd, "KZ2Y", &[], near_options).await;
        support::rose_route_added(&far, NEAR_X121, "KZ2X").await;
        support::rose_route_added(&near.packetd, FAR_X121, "KZ2Y").await;
        write_600_octets(&near, &far, 1).await;
    });
}

fn segmenting_and(option: Workaround) -> NeighborOptions {
    NeighborOptions {
        link: BTreeSet::from([ax25::Workaround::SegmentUnnegotiated]),
        call: BTreeSet::from([option]),
    }
}

async fn write_600_octets(near: &support::Lsockemud, far: &Packetd, data_packets: u64) {
    let program = support::compiled(&near.dir, "rose_call", &[], &[(support::librax25(), "rax25")]);
    let echo = Listener::rose(&far.sessions.url(), "KZ2Y-9", FAR_X121).await;
    let echoed = tokio::spawn(echo.echo_counting_frames());
    let output = timeout(
        PATIENCE,
        Command::new(program).arg("600").envs(near.environment()).stdin(Stdio::null()).output(),
    )
    .await
    .expect("the program exits")
    .unwrap();
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert!(output.status.success(), "{}", output.status);
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "wrote: 600 octets\nread: 600 octets\n");
    let (far_end, frames) = timeout(PATIENCE, echoed).await.expect("the circuit closes").unwrap();
    let sent = format!("{}\r", "x".repeat(599));
    assert_eq!(far_end.heard, [sent.as_bytes()]);
    assert_eq!(frames, data_packets);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_reads_the_cause_and_diagnostic_the_far_station_cleared_its_call_with() {
    let near = support::Lsockemud::rose();
    let far = support::far_rose_node(&near);
    let program = support::compiled(&near.dir, "rose_call", &[], &[(support::librax25(), "rax25")]);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = Listener::rose(&far.sessions.url(), "KZ2Y-9", FAR_X121).await;
        let cause = Cause { cause: 0x01, diagnostic: 0x30 };
        let cleared = tokio::spawn(listener.clear_after_a_packet(cause));
        let output = timeout(
            PATIENCE,
            Command::new(program)
                .args(["6", "cleared"])
                .envs(near.environment())
                .stdin(Stdio::null())
                .output(),
        )
        .await
        .expect("the program exits")
        .unwrap();
        assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
        assert!(output.status.success(), "{}", output.status);
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "wrote: 6 octets\n\
             read: ENOTCONN\n\
             cause: 1 diagnostic: 48\n\
             getpeername: ENOTCONN\n\
             write: EPIPE\n"
        );
        let heard = timeout(PATIENCE, cleared).await.expect("the far station clears").unwrap();
        assert_eq!(heard, &b"xxxxx\r"[..]);
    });
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_that_listens_on_rose0_answers_a_rose_call_the_far_station_places_to_its_address_and_callsign()
 {
    let near = support::Lsockemud::rose();
    let far = support::far_rose_node(&near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut answering = Answering::start(&near).await;
        let mut caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, ROSE_USER).await;
        assert_eq!(caller.called(), Party { address: x121(NEAR_X121), ax25: Some(id(ROSE_USER)) });
        assert_eq!(caller.heard().await, &b"hello from the near station\r"[..]);
        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.closed().await, b"");
        assert_eq!(
            answering.printed().await,
            "caller: KZ2Y-5 at 3100765432 (64 octets)\nread: hello from the far station\n"
        );
    });
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn the_rose_files_of_proc_net_show_packetds_route_and_neighbor_and_a_call_answered_through_it() {
    let near = support::Lsockemud::rose();
    let far = support::far_rose_node(&near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut answering = Answering::start(&near).await;
        let before_the_call = answering.sockets();
        let mut caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, ROSE_USER).await;
        assert_eq!(caller.heard().await, &b"hello from the near station\r"[..]);

        let nodes = concat!("address    mask n neigh neigh neigh\n", "3100765432 0010 1 00001\n");
        assert_eq!(read(&near, "/proc/net/rose_nodes").await, nodes);
        let role = support::rose_role_toward(&near.packetd, "KZ2Y").await;
        let neighbors = format!(
            "addr  callsign  dev  count use mode restart  t0  tf digipeaters\n\
             00001 KZ2Y-0    ax0      1   1  {role}     yes   0   0\n"
        );
        assert_eq!(read(&near, "/proc/net/rose_neigh").await, neighbors);
        let routes = "lci  address     callsign   neigh  <-> lci  address     callsign   neigh\n";
        assert_eq!(read(&near, "/proc/net/rose_routes").await, routes);
        let open = answering.sockets();
        let (listener, call): (Vec<u64>, Vec<u64>) =
            open.into_iter().partition(|inode| before_the_call.contains(inode));
        let ([listener], [call]) = (&listener[..], &call[..]) else {
            panic!("the program listens on {listener:?} and answers on {call:?}")
        };
        let sockets = [
            "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n",
            &format!(
                "3100765432 KZ2Y-5    3100123456 KZ2X-7    rose0 {:03X} 00001  3  1  0  0   0 200 180 180   5   0/000     0     0 {call}\n",
                caller.lci()
            ),
            &format!(
                "*          *         3100123456 KZ2X-7    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 {listener}\n"
            ),
        ]
        .concat();
        assert_eq!(read(&near, "/proc/net/rose").await, sockets);

        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.closed().await, b"");
        assert_eq!(
            answering.printed().await,
            "caller: KZ2Y-5 at 3100765432 (64 octets)\nread: hello from the far station\n"
        );
    });
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_listening_on_rose0_with_the_null_callsign_answers_a_call_to_a_callsign_nothing_else_holds()
 {
    let near = support::Lsockemud::rose_without_association();
    let far = support::far_rose_node(&near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut answering = Answering::start_as(&near, "rose-any").await;
        let mut caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, "WP").await;
        assert_eq!(caller.called(), Party { address: x121(NEAR_X121), ax25: Some(id("WP")) });
        assert_eq!(caller.heard().await, &b"hello from the near station\r"[..]);
        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.closed().await, b"");
        assert_eq!(
            answering.printed().await,
            "caller: KZ2Y-5 at 3100765432 (64 octets)\n\
             called: WP at 3100123456 (64 octets)\n\
             read: hello from the far station\n"
        );
    });
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_call_to_a_callsign_a_socket_holds_without_listening_reaches_the_null_callsign_listener() {
    let near = support::Lsockemud::rose_without_association();
    let far = support::far_rose_node(&near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut answering = Answering::start_as(&near, "rose-any-beside-fpad").await;
        let mut caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, "FPAD").await;
        assert_eq!(caller.called(), Party { address: x121(NEAR_X121), ax25: Some(id("FPAD")) });
        assert_eq!(caller.heard().await, &b"hello from the near station\r"[..]);
        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.closed().await, b"");
        assert_eq!(
            answering.printed().await,
            "caller: KZ2Y-5 at 3100765432 (64 octets)\n\
             called: FPAD at 3100123456 (64 octets)\n\
             read: hello from the far station\n"
        );
    });
}

struct Answering {
    program: Child,
    stdout: BufReader<ChildStdout>,
}

impl Answering {
    async fn start(near: &support::Lsockemud) -> Self {
        Self::start_as(near, "rose").await
    }

    async fn start_as(near: &support::Lsockemud, family: &str) -> Self {
        let answer = support::compiled(&near.dir, "answer", &[], &[(support::librax25(), "rax25")]);
        let mut program = Command::new(answer)
            .arg(family)
            .envs(near.environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("the program starts");
        let mut stdout = BufReader::new(program.stdout.take().unwrap());
        let mut listening = String::new();
        timeout(PATIENCE, stdout.read_line(&mut listening))
            .await
            .expect("the program listens")
            .unwrap();
        assert_eq!(listening, "listening\n");
        Self { program, stdout }
    }

    fn sockets(&self) -> Vec<u64> {
        let descriptors = format!("/proc/{}/fd", self.program.id().expect("the program runs"));
        let shown = std::fs::read_dir(descriptors)
            .unwrap()
            .filter_map(|entry| std::fs::read_link(entry.unwrap().path()).ok());
        shown
            .filter_map(|shown| {
                let inode = shown.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?;
                Some(inode.parse().unwrap())
            })
            .collect()
    }

    async fn printed(&mut self) -> String {
        let mut printed = String::new();
        timeout(PATIENCE, self.stdout.read_to_string(&mut printed))
            .await
            .expect("the program closes its output")
            .unwrap();
        let status =
            timeout(PATIENCE, self.program.wait()).await.expect("the program exits").unwrap();
        let mut stderr = String::new();
        self.program.stderr.take().unwrap().read_to_string(&mut stderr).await.unwrap();
        assert_eq!(stderr, "");
        assert!(status.success(), "{status}");
        printed
    }
}

async fn read(near: &support::Lsockemud, path: &str) -> String {
    let output = Command::new("cat")
        .arg(path)
        .env("LD_PRELOAD", support::librax25().join("librax25.so"))
        .envs(near.environment())
        .stdin(Stdio::null())
        .output()
        .await
        .expect("cat runs");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert!(output.status.success(), "cat {path}: {}", output.status);
    String::from_utf8(output.stdout).unwrap()
}
