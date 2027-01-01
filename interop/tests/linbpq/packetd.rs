// SPDX-License-Identifier: ISC

//! Interop against LinBPQ, the switch these protocols came from.
//!
//! packetd's `ipmodemd` and LinBPQ's BPQAXIP port already agree on a wire
//! form: the frame's bytes and a CRC-16/X.25 trailer, in a UDP
//! datagram.  So the two speak AX.25 to each other over loopback, and
//! what these tests put under test is the protocol rather than the
//! medium.  A call goes each way: packetd calls LinBPQ's node and reads
//! its answer, and LinBPQ calls a listener on packetd and reads its
//! greeting.  LinBPQ is driven from its own telnet node, which is how
//! an operator would drive it.
//!
//! LinBPQ is not in this repository and is not built here.  LINBPQ_BIN
//! names the directory holding a built `linbpq`; without it these
//! tests do nothing, the way stationd's live tests treat PACKETD_BIN.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use sha2_11::{Digest, Sha256};
use urf::ax25;
use urf::ax25::codec::xid::HdlcOptions;
use urf::ax25::wire::{Functions, Parameters, Setting, XidAnswer};
use urf::monitor::Frame;
use urf::netrom::routing::{Destination, Word};
use urf::packet::calls::{self, Ax25, Cause};
use urf::packet::wire::Bounded;
use urf::packet::{Circuit, Closed};
use urf_protocol::ax25::{ControlField, Pid};

mod digipeat;

use interop::packetd as support;
use support::{
    Address, Ether, Inp3, LONG_TIMERS, Netrom, Node, Packetd, Station, TIMERS_FOR_TWO_XID_WAITS,
    Taken, ax25_dial, bins, bpq_config, client_at, connected, drain, free_ports, greet_and_wait,
    ipmodemd, linbpq_bin, listening, log_dir, log_says, netrom_dial, netrom_listen, plain,
    port_named, say_and_hang_up, serve_netrom, station, tail, unnumbered, until, until_async,
    watch,
};
use support::{ax25_listen, ax25_query, ax25_test, soon};
use testkit::linbpq;

fn packetd_station(modem: &Address, callsign: &str, setup: Setup) -> Station {
    let station = Station::new(callsign, modem).port_with("udp", "2m", setup.port);
    match setup.neighbor {
        Some(Neighbor::Netrom(neighbor)) => station
            .block(&Netrom::every(1).kdl())
            .netrom_route(&format!("route \"{neighbor}\" port=\"udp\" quality=200")),
        Some(Neighbor::Inp3(neighbor)) => station
            .block(&Netrom::every(3600).inp3(Inp3::FAST).kdl())
            .netrom_route(&format!("route \"{neighbor}\" port=\"udp\" quality=200 inp3=#true")),
        None => station,
    }
}

/// Both stations, wired to each other by UDP: LinBPQ, packetd, and the
/// `ipmodemd` that is packetd's radio.
struct Pair {
    dir: support::LogDir,
    client_socket: String,
    telnet: u16,
    /// The processes, held so they die with the pair.
    _children: Vec<support::ChildGuard>,
}

impl Pair {
    fn logs(&self) -> String {
        format!(
            "linbpq:\n{}\npacketd:\n{}",
            tail(&self.dir.join("linbpq.log")),
            tail(&self.dir.join("packetd.log"))
        )
    }
}

fn pair(bin: &Path, packetd_call: &str, nodecall: &str, netrom: Option<&str>) -> Pair {
    let neighbor = netrom.map(Neighbor::Netrom);
    pair_over(bin, packetd_call, nodecall, Setup { neighbor, ..Setup::default() })
}

#[derive(Clone, Copy, Default)]
struct Setup<'a> {
    neighbor: Option<Neighbor<'a>>,
    loss: Option<Loss>,
    loses_from_linbpq: Option<Lost<'a>>,
    port: &'a str,
    globals: &'a [&'a str],
    info: Option<&'a str>,
}

#[derive(Clone, Copy)]
enum Neighbor<'a> {
    Netrom(&'a str),
    Inp3(&'a str),
}

#[derive(Clone, Copy)]
enum Lost<'a> {
    Numbered(u8),
    While(&'a Arc<AtomicBool>),
}

impl Lost<'_> {
    fn test(self) -> Box<dyn FnMut(u8) -> bool + Send> {
        match self {
            Self::Numbered(ns) => {
                let mut lost = Some(ns << 1);
                Box::new(move |control| lost.take_if(|lost| *lost == control & 0x0F).is_some())
            }
            Self::While(losing) => {
                let losing = Arc::clone(losing);
                Box::new(move |_| losing.load(Ordering::SeqCst))
            }
        }
    }
}

fn axip_port(neighbors: &[Option<Neighbor>]) -> &'static [&'static str] {
    if neighbors.iter().any(|neighbor| matches!(neighbor, Some(Neighbor::Inp3(_)))) {
        &["ENABLEINP3=1", "INP3ONLY=1"]
    } else {
        &[]
    }
}

#[derive(Clone, Copy)]
struct Loss {
    share: f64,
    seed: u64,
}

/// The same, over a channel that loses the given share of what crosses
/// it and delays the rest by 20 ms.
///
/// LinBPQ speaks AXIP over UDP and cannot reach `ether` any other way,
/// so `ether --udp` relays between it and the modem, losing and
/// delaying as one of its own channels does.  Both stations' AXIP
/// addresses point at the relay, and each hears the other through it.
fn lossy_pair(bin: &Path, packetd_call: &str, nodecall: &str, loss: Loss) -> Pair {
    pair_over(bin, packetd_call, nodecall, Setup { loss: Some(loss), ..Setup::default() })
}

fn pair_over(bin: &Path, packetd_call: &str, nodecall: &str, setup: Setup) -> Pair {
    let dir = log_dir();
    let bins = bins();
    let [bpq_udp, packetd_udp, telnet, ether_udp] = free_ports::<4>();
    let mut children = Vec::new();

    // What each station sends to: the relay where there is one, and
    // each other where there is not.
    let relayed = setup.loss.is_some() || setup.loses_from_linbpq.is_some();
    let (packetd_sends_to, bpq_sends_to) =
        if relayed { (ether_udp, ether_udp) } else { (bpq_udp, packetd_udp) };
    if let Some(lost) = setup.loses_from_linbpq {
        relay_all_but(lost.test(), ether_udp, bpq_udp, packetd_udp);
    }

    let cfg = bpq_config(&linbpq::Config {
        nodecall,
        alias: "BPQNOD",
        peers: &[(packetd_call, bpq_sends_to)],
        udp: bpq_udp,
        telnet,
        globals: setup.globals,
        axip_port: axip_port(&[setup.neighbor]),
        ..linbpq::Config::default()
    });
    let cfg = match setup.info {
        Some(info) => cfg.replace("INFOMSG:\nLinBPQ under test\n", &format!("INFOMSG:\n{info}\n")),
        None => cfg,
    };
    children.push(linbpq::start(bin, &dir, &cfg, telnet, &dir.join("linbpq.log"), &[]));

    if let Some(Loss { share, seed }) = setup.loss {
        let ether = Ether::start_with(
            &bins,
            &dir,
            "ether.log",
            &["2m"],
            &[
                "--loss",
                &format!("2m={share}"),
                "--seed",
                &seed.to_string(),
                "--delay",
                "20",
                "--udp",
                &format!("2m=127.0.0.1:{ether_udp},127.0.0.1:{packetd_udp},127.0.0.1:{bpq_udp}"),
            ],
        );
        children.push(ether.child);
    }

    let (ipmodemd, modem) = ipmodemd::Config::serving()
        .bind(packetd_udp)
        .peer("2m", nodecall, packetd_sends_to)
        .start(&bins, &dir.join("ipmodemd.log"));
    children.push(ipmodemd);

    let packetd =
        Packetd::start(&bins, &dir, "packetd", &packetd_station(&modem, packetd_call, setup));
    let client_socket = packetd.client.url();
    children.push(packetd.child);

    Pair { dir, client_socket, telnet, _children: children }
}

fn relay_all_but(
    mut lost: impl FnMut(u8) -> bool + Send + 'static,
    at: u16,
    linbpq: u16,
    packetd: u16,
) {
    const CONTROL: usize = 14;
    let socket = std::net::UdpSocket::bind(("127.0.0.1", at)).expect("the relay's port");
    std::thread::spawn(move || {
        let mut octets = [0; 4096];
        while let Ok((length, from)) = socket.recv_from(&mut octets) {
            let from_linbpq = from.port() == linbpq;
            if from_linbpq && lost(octets[CONTROL]) {
                continue;
            }
            let to = if from_linbpq { packetd } else { linbpq };
            let _ = socket.send_to(&octets[..length], ("127.0.0.1", to));
        }
    });
}

#[test]
fn a_call_from_packetd_reaches_linbpqs_node_and_its_answer_comes_back() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    // packetd calls LinBPQ's node and asks it something only LinBPQ can
    // answer: the ports it was configured with.
    let (_, stdout, stderr) = bins().place_call(&[
        "G8BPQ-1",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--client",
        &pair.client_socket,
        "--send",
        "PORTS",
        "--seconds",
        "20",
    ]);
    assert!(
        stderr.contains("connected to G8BPQ-1") && stderr.contains("over ax25"),
        "no AX.25 link to LinBPQ:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
    assert!(
        stdout.contains("AXIP") && stdout.contains("Telnet"),
        "LinBPQ's node did not answer the command:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
}

/// A second call to LinBPQ lands, and asking costs a bounded number of
/// XIDs however it answers.
///
/// Which way it answers depends on whether it holds a link for the
/// caller: XID is handled only in its `L2FORUS`, the path for a frame
/// with no session, so an XID for a station it already has a link with
/// is dropped in silence, where a station it has none for draws FRMR.
/// A call that hangs up cleanly leaves it none, so this sees the FRMR;
/// a node it exchanges NET/ROM with always has one, and there the XIDs
/// go unanswered and the SABM that follows resets the link.  What bounds
/// the cost either way is xid_retries, which is why its default is one
/// and not three.
#[test]
fn a_second_call_to_linbpq_lands_and_asks_at_most_twice() {
    let bin = linbpq_bin();
    let setup = Setup { port: TIMERS_FOR_TWO_XID_WAITS, ..Setup::default() };
    let pair = pair_over(&bin, "N7LEM", "G8BPQ-1", setup);

    // B is the node's bye: LinBPQ acts on the frame and disconnects,
    // so each call ends when its exchange does rather than on a timer.
    let ask = || {
        let (_, _, stderr) = bins().place_call(&[
            "G8BPQ-1",
            "--from",
            "N7LEM",
            "--protocol",
            "ax25",
            "--port",
            "udp",
            "--client",
            &pair.client_socket,
            "--send",
            "B",
            "--seconds",
            "60",
        ]);
        stderr
    };

    let first = ask();
    assert!(
        support::ended_normally(&first),
        "the first call did not reach LinBPQ's node: {first}
linbpq:
{}
packetd:
{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.client_socket));
    let second = ask();
    assert!(
        support::ended_normally(&second),
        "the second call did not reach LinBPQ's node: {second}
linbpq:
{}
packetd:
{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );

    let mut seen = std::vec::Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            seen.push(frame);
        }
    });
    let u = unnumbered(&seen);
    let xids = u
        .iter()
        .filter(|&&(kind, command)| kind == urf_protocol::ax25::UnnumberedKind::Xid && command)
        .count();
    assert!(
        xids > 0 && xids <= 2,
        "the XID is asked at most twice, again on silence or in LinBPQ's order: {u:?}"
    );
    assert!(
        u.iter().any(|(kind, _)| *kind == urf_protocol::ax25::UnnumberedKind::Sabm),
        "and the SABM that follows is what makes the link: {u:?}"
    );
}

#[test]
fn linbpq_frmrs_our_xid_and_takes_the_one_in_its_own_order() {
    // LinBPQ reads the HDLC field most significant octet first and
    // FRMRs an XID that does not then offer modulo 8 and SREJ
    // multiframe (L2Code.c, ProcessXIDCommand), which is every one in
    // figure 4.6's order.  So the FRMR draws one more XID, written its
    // way, which it answers: a v2.2 link at modulo 8, made with SABM,
    // and no SABME ever goes out to be refused.
    let bin = linbpq_bin();
    let setup = Setup { port: LONG_TIMERS, ..Setup::default() };
    let pair = pair_over(&bin, "N7LEM", "G8BPQ-1", setup);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.client_socket));

    let (_, stdout, _) = bins().place_call(&[
        "G8BPQ-1",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--client",
        &pair.client_socket,
        "--send",
        "PORTS",
        "--seconds",
        "20",
    ]);
    assert!(
        stdout.contains("Ports"),
        "LinBPQ did not answer PORTS:\nstdout: {stdout}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );

    let mut seen = std::vec::Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            seen.push(frame);
        }
    });
    let u = unnumbered(&seen);
    assert_eq!(
        u.iter().take(6).copied().collect::<std::vec::Vec<_>>(),
        std::vec![
            (urf_protocol::ax25::UnnumberedKind::Xid, true),
            (urf_protocol::ax25::UnnumberedKind::Frmr, false),
            (urf_protocol::ax25::UnnumberedKind::Xid, true),
            (urf_protocol::ax25::UnnumberedKind::Xid, false),
            (urf_protocol::ax25::UnnumberedKind::Sabm, true),
            (urf_protocol::ax25::UnnumberedKind::Ua, false),
        ],
        "XID, FRMR, XID, XID, SABM, UA is what LinBPQ gives: {u:?}\npacketd:\n{}",
        tail(&pair.dir.join("packetd.log"))
    );
    assert!(
        !u.iter().any(|(kind, _)| *kind == urf_protocol::ax25::UnnumberedKind::Sabme),
        "no SABME went out for LinBPQ to refuse: {u:?}"
    );
}

#[test]
fn linbpq_answers_a_test_with_no_octets_and_a_query_in_its_own_order_without_a_link() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (tested, queried) = runtime.block_on(async {
        let client = client_at(&pair.client_socket).await;
        let _endpoint = client.bind::<Ax25>(ax25_listen("N7LEM-5")).await.unwrap();
        let test = ax25_test("G8BPQ-1", "N7LEM-5", "udp", b"anyone there?");
        let tested = soon(client.test(test)).await.unwrap();
        let query = ax25_query("G8BPQ-1", "N7LEM-5", "udp");
        (tested, soon(client.query(query)).await.unwrap())
    });
    assert_eq!(tested.info, Bytes::new(), "{}", pair.logs());
    let functions = HdlcOptions::SREJ_MULTIFRAME | HdlcOptions::MOD8;
    assert_eq!(
        queried.answer,
        XidAnswer::Named(Parameters {
            functions: Some(Functions::of(functions)),
            receive_info: Some(256),
            receive_window: Some(4),
            t1: Some(Duration::from_secs(3)),
            n2: Some(10),
            compression: false,
        }),
        "{}",
        pair.logs()
    );
}

/// A call to LinBPQ over a channel that loses a fifth of what crosses
/// it and delays the rest.
///
/// Everything else here runs over a channel that never loses anything,
/// so AX.25's retransmission has only ever been put to another packetd
/// (`tests/lossy.rs`).  Two independent implementations recovering from
/// loss at the same time is where interop usually breaks: T1 on each
/// side is measuring a round trip that now includes a retransmission,
/// and the two must not spend the channel arguing.  The link must still
/// come up and the node's answer still come back.
#[test]
fn a_call_to_linbpq_completes_over_a_channel_that_loses() {
    let bin = linbpq_bin();
    let pair = lossy_pair(&bin, "N7LEM", "G8BPQ-1", Loss { share: 0.2, seed: 1 });

    // B is the node's bye, so LinBPQ disconnects once it has the
    // frame: the call ends when the exchange is done rather than on a
    // timer, and the seconds are a ceiling rather than a wait.  What
    // that proves is the whole of it -- the link came up, an I-frame
    // crossed and was acted on, and the disconnect came back -- over a
    // channel losing a fifth of it.
    let (_, stdout, stderr) = bins().place_call(&[
        "G8BPQ-1",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--client",
        &pair.client_socket,
        "--send",
        "B",
        "--seconds",
        "120",
    ]);
    assert!(
        stderr.contains("connected to G8BPQ-1"),
        "the link never came up over the lossy channel:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("ether.log")),
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
    assert!(
        support::ended_normally(&stderr),
        "LinBPQ never acted on the frame and hung up:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("ether.log")),
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
}

/// Enough data in one direction to fill the window over and over.
///
/// Everything else here sends a line or two, which one I-frame holds,
/// so neither end's window has ever been put to the other: packetd may
/// have four frames outstanding and must stop until LinBPQ acknowledges
/// them, and LinBPQ's receiver must keep up or say RNR and be waited
/// for.  Two hundred numbered lines is fifty-odd frames at this paclen,
/// a dozen window-fulls, and every one of them must arrive in order and
/// intact.
#[test]
fn bulk_to_linbpq_fills_the_window_over_and_over() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    // Numbered, so a frame dropped, doubled or put out of order shows
    // up as a missing or misplaced line rather than as a shorter total.
    const LINES: usize = 200;
    let bulk: String = (0..LINES).map(|n| format!("line {n:04} {}\r", "-".repeat(40))).collect();
    let greeting = format!("{bulk}END OF BULK\r");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.client_socket, ax25_listen("N7LEM")));
    let server = runtime.spawn(async move {
        let taken = listener.accept_as_a_stream().await;
        taken.say(&greeting).await;
        taken.hang_up().await;
    });
    let mut frames = runtime.block_on(watch(&pair.client_socket));

    let mut node = Node::login(pair.telnet);
    node.say("C 1 N7LEM");
    let seen = node.expect("END OF BULK", Duration::from_secs(120));

    for n in [0, 1, LINES / 2, LINES - 2, LINES - 1] {
        assert!(
            seen.contains(&format!("line {n:04}")),
            "line {n} never arrived out of {LINES}:\nlinbpq:\n{}\npacketd:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("packetd.log"))
        );
    }
    // In order, and each exactly once.
    let mut at = 0usize;
    for n in 0..LINES {
        let marker = format!("line {n:04}");
        let found = seen[at..]
            .find(&marker)
            .unwrap_or_else(|| panic!("line {n} is missing or out of order after line {}", n - 1));
        at += found + marker.len();
        assert!(!seen[at..].contains(&marker), "line {n} arrived more than once");
    }

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });

    // What the wire says about how it got there.  The payload cannot
    // fit in fewer frames than this at the paclen a v2.0 link runs, and
    // the window cannot hold them all: the sender had to stop and wait
    // for LinBPQ to acknowledge, over and over, so the acknowledgments
    // are as much of the evidence as the I-frames are.
    //
    // The window is packetd's configured seven rather than the four
    // LinBPQ's MAXFRAME names, because nothing negotiated it down --
    // MAXFRAME is what LinBPQ sends, and its XID would have said what
    // it receives.  It acknowledges seven outstanding frames without
    // complaint, as it takes a 256-octet I-field where its PACLEN says
    // 236.
    let mut air = std::vec::Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            air.push(frame);
        }
    });
    let read = support::ax25_frames(&air);
    let i_frames = read
        .iter()
        .filter(|f| matches!(f.control, urf_protocol::ax25::ControlField::I { .. }))
        .count();
    let acks = read
        .iter()
        .filter(|f| matches!(f.control, urf_protocol::ax25::ControlField::S { .. }))
        .count();
    const WINDOW: usize = 7;
    assert!(i_frames >= 35, "{LINES} lines cannot cross in {i_frames} I-frames");
    assert!(
        acks >= i_frames / WINDOW,
        "a window of {WINDOW} cannot pass {i_frames} frames on {acks} acknowledgments"
    );
    assert!(acks > 1, "the sender never had to stop and wait, so nothing was flow controlled");
}

#[test]
fn linbpq_asks_with_srej_for_the_frame_it_missed_and_packetd_sends_that_one_alone() {
    const LOSES_THE_EIGHTH_FRAME: Loss = Loss { share: 0.05, seed: 336 };
    let bin = linbpq_bin();
    let pair = pair_over(
        &bin,
        "N7LEM",
        "G8BPQ-1",
        Setup {
            loss: Some(LOSES_THE_EIGHTH_FRAME),
            port: "t1 \"10s\"\nt2 \"9s\"\npaclen 256",
            ..Setup::default()
        },
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.client_socket));

    let (_, _, stderr) = bins().place_call(&[
        "G8BPQ-1",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--client",
        &pair.client_socket,
        "--send",
        &"PORTS\r".repeat(200),
        "--seconds",
        "15",
    ]);

    let mut seen = std::vec::Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            seen.push(frame);
        }
    });
    let numbered: std::vec::Vec<String> = support::ax25_frames(&seen)
        .iter()
        .filter(|f| !matches!(f.control, urf_protocol::ax25::ControlField::U { .. }))
        .map(|f| format!("{} {}", f.src, f.control))
        .collect();
    let (recovery, after) = numbered.split_at(numbered.len().min(6));
    assert_eq!(
        recovery,
        [
            "N7LEM I s0 r0",
            "N7LEM I s1 r0",
            "N7LEM I s2 r0",
            "N7LEM I s3 r0",
            "G8BPQ-1 SREJ r1",
            "N7LEM I s1 r0",
        ],
        "{}",
        pair.logs()
    );
    let sent_after: std::vec::Vec<&String> =
        after.iter().filter(|frame| frame.starts_with("N7LEM I ")).collect();
    assert_eq!(sent_after, ["N7LEM I s4 r0"], "{after:?}\n{}", pair.logs());
    let last = after.last().map(|frame| frame.trim_end_matches(" f"));
    assert_eq!(last, Some("G8BPQ-1 RR r5"), "{after:?}\n{}", pair.logs());
    assert!(stderr.ends_with("giving up after 15s\n"), "{stderr}\n{}", pair.logs());
}

#[test]
fn packetd_asks_with_srej_for_the_frame_it_missed_and_linbpq_sends_it_at_once() {
    let info: String = (0..20).map(|n| format!("line {n:02} {}\n", "-".repeat(40))).collect();
    let bin = linbpq_bin();
    let pair = pair_over(
        &bin,
        "N7LEM",
        "G8BPQ-1",
        Setup {
            loses_from_linbpq: Some(Lost::Numbered(1)),
            port: "window_size 4",
            info: Some(info.trim_end()),
            ..Setup::default()
        },
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.client_socket));

    let (_, stdout, _) = bins().place_call(&[
        "G8BPQ-1",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--client",
        &pair.client_socket,
        "--send",
        "INFO",
        "--seconds",
        "15",
    ]);
    let mut seen = std::vec::Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            seen.push(frame);
        }
    });
    let numbered: std::vec::Vec<String> = support::ax25_frames(&seen)
        .iter()
        .filter(|f| !matches!(f.control, urf_protocol::ax25::ControlField::U { .. }))
        .map(|f| format!("{} {}", f.src, f.control))
        .collect();
    assert_eq!(
        numbered[..7],
        [
            "N7LEM I s0 r0",
            "G8BPQ-1 I s0 r1",
            "G8BPQ-1 I s2 r1",
            "G8BPQ-1 I s3 r1 p",
            "N7LEM SREJ r1 f",
            "N7LEM SREJ r1 f",
            "G8BPQ-1 I s1 r1 p",
        ],
        "linbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
    let from_linbpq: std::vec::Vec<&str> =
        numbered.iter().filter_map(|frame| frame.strip_prefix("G8BPQ-1 ")).collect();
    assert_eq!(
        from_linbpq[..6],
        ["I s0 r1", "I s2 r1", "I s3 r1 p", "I s1 r1 p", "I s1 r1 p", "I s4 r1 p"],
        "{numbered:?}"
    );
    let lines: std::vec::Vec<&str> = stdout
        .split(['\r', '\n'])
        .filter_map(|line| line.find("line ").map(|at| line[at..].trim_end()))
        .collect();
    assert_eq!(lines, info.lines().collect::<std::vec::Vec<_>>(), "{stdout}");
}

/// Two links to LinBPQ at once, one each way.
///
/// A port holds as many links as there are stations on it, and the
/// two directions share nothing but the channel: packetd's call to
/// LinBPQ's node and LinBPQ's call to packetd's listener are separate
/// links with separate windows, sequence numbers and timers, and
/// neither end may confuse them.  Both are up at the same time here,
/// and each must answer for itself.
#[test]
fn two_links_to_linbpq_at_once_do_not_disturb_each_other() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    // packetd's side of the inbound link: a listener that greets and
    // holds, so it is still up while the outbound link runs.  Hanging
    // up here would end LinBPQ's session and, with DisconnectOnClose,
    // the operator's socket with it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.client_socket, ax25_listen("N7LEM")));
    let inbound = runtime.spawn(async {
        let taken = listener.accept().await;
        taken.say("packetd answering LinBPQ").await;
        taken
    });

    // LinBPQ calls in.  Its operator stays on the session.
    let mut node = Node::login(pair.telnet);
    node.say("C 1 N7LEM");
    node.try_expect("packetd answering LinBPQ", Duration::from_secs(20)).unwrap_or_else(|why| {
        panic!(
            "the inbound link never reached the listener: {why}\nlinbpq:\n{}\npacketd:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("packetd.log"))
        )
    });

    // With that one up, packetd calls out on the same port.
    let mut taken = runtime.block_on(inbound).unwrap();
    let answer = runtime.block_on(async {
        let dial = support::ax25_dial("G8BPQ-1", "N7LEM", "udp");
        let mut outbound = support::placed::<Ax25>(taken.client.clone(), dial).await;
        outbound.say("PORTS").await;
        let mut answer = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while !answer.contains("AXIP") {
            match tokio::time::timeout_at(deadline, outbound.hear()).await {
                Ok(Some(data)) => answer.push_str(&String::from_utf8_lossy(&data)),
                _ => break,
            }
        }
        outbound.hang_up().await;
        answer
    });
    assert!(
        answer.contains("AXIP"),
        "the outbound link's answer did not come back:\nheard: {answer}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );

    // The inbound link was up throughout -- the outbound call ran
    // while the operator's session was open -- and ends when the
    // operator goes.
    drop(node);
    let closed = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), support::closed(&mut taken))
            .await
            .expect("the inbound session should end with the operator")
    });
    assert!(
        matches!(closed, Closed::Ended(_)),
        "the inbound session outlived the outbound call and then closed: {closed}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
}

/// LinBPQ hangs up first, and packetd's session hears it as a close.
///
/// Every other test here has packetd end the link, so `Connected::on_disc`
/// has never been answered to a real peer's DISC.  LinBPQ is configured
/// with `DisconnectOnClose`, so dropping the operator's telnet socket is
/// what makes it send one.  The listener must see the session end
/// normally rather than time out.
#[test]
fn linbpq_hangs_up_first_and_the_session_ends() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.client_socket, ax25_listen("N7LEM")));
    // A listener that greets and then waits to be hung up on.
    let held = runtime.spawn(greet_and_wait(listener, "packetd waiting to be hung up on"));

    let mut node = Node::login(pair.telnet);
    node.say("C 1 N7LEM");
    node.try_expect("packetd waiting to be hung up on", Duration::from_secs(20)).unwrap_or_else(
        |why| {
            panic!(
                "the link never reached the listener: {why}\nlinbpq:\n{}\npacketd:\n{}",
                tail(&pair.dir.join("linbpq.log")),
                tail(&pair.dir.join("packetd.log"))
            )
        },
    );

    // Dropping the operator's socket is what makes LinBPQ send DISC.
    drop(node);

    let ended = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), held)
            .await
            .expect("the session should end once LinBPQ disconnects")
            .unwrap()
    });
    assert!(
        matches!(ended, Closed::Ended(Cause::Protocol(ax25::wire::Ended::Disconnected))),
        "the session should have ended by the peer's disconnect, not by {ended}:\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
}

#[test]
fn a_call_from_linbpq_reaches_a_listener_on_packetd() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-2", None);

    // packetd listens for its own callsign and greets whoever calls,
    // without waiting to be spoken to first: a caller expects the
    // banner on connect, and LinBPQ's operator is one.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.client_socket, ax25_listen("N7LEM")));
    let server = runtime.spawn(say_and_hang_up(listener, "packetd answering LinBPQ"));

    // LinBPQ's operator calls it from the node prompt.
    let mut node = Node::login(pair.telnet);
    node.say("C 1 N7LEM");
    let heard = node.expect("packetd answering LinBPQ", Duration::from_secs(30));
    assert!(
        heard.contains("Connected to N7LEM"),
        "LinBPQ did not report the link:\n{heard}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn the_two_learn_each_other_as_nodes_and_a_netrom_circuit_crosses() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-3", Some("G8BPQ-3"));

    // The node is NODEA because a listener says so.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _named = runtime.block_on(listening(&pair.client_socket, netrom_listen("N7LEM", "NODEA")));

    // Each broadcasts NODES on the link between them, and each must
    // read the other's: packetd every second, LinBPQ every minute.
    let mut node = Node::login(pair.telnet);
    let heard = until(
        Duration::from_secs(180),
        |heard| {
            format!(
                "LinBPQ never learned packetd's node: {heard}\nlinbpq:\n{}\npacketd:\n{}",
                tail(&pair.dir.join("linbpq.log")),
                tail(&pair.dir.join("packetd.log"))
            )
        },
        || {
            node.say("NODES");
            node.try_expect("N7LEM", Duration::from_secs(2))
        },
    );
    assert!(heard.contains("NODEA"), "LinBPQ learned the station but not its alias: {heard}");

    // packetd is given the route to LinBPQ rather than waiting on its
    // NODES broadcasts, which come once a minute at the shortest BPQ
    // allows; that it reads them is worth its own test.  What matters
    // here is that a circuit crosses.
    runtime.block_on(async {
        let client = support::client_at(&pair.client_socket).await;
        until_async(
            Duration::from_secs(180),
            |routes| {
                format!(
                    "packetd never learned LinBPQ's node: {routes:?}\nlinbpq:\n{}\npacketd:\n{}",
                    tail(&pair.dir.join("linbpq.log")),
                    tail(&pair.dir.join("packetd.log"))
                )
            },
            async || {
                let routes = client.routes().await.unwrap();
                let there = routes.destinations.iter().any(|d| d.station == station("G8BPQ-3"));
                there.then_some(()).ok_or(routes)
            },
        )
        .await;
    });

    // A NET/ROM circuit from packetd to LinBPQ's node, which greets it
    // and answers what is asked down it.
    let (_, stdout, stderr) = bins().place_call(&[
        "G8BPQ-3",
        "--from",
        "N7LEM-5",
        "--protocol",
        "netrom",
        "--client",
        &pair.client_socket,
        "--send",
        "PORTS",
        "--seconds",
        "30",
    ]);
    assert!(
        stderr.contains("connected to G8BPQ-3") && stderr.contains("over netrom"),
        "no NET/ROM circuit to LinBPQ:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
    assert!(
        stdout.contains("LinBPQ node here"),
        "LinBPQ's greeting did not come down the circuit:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
    assert!(
        stdout.contains("AXIP"),
        "LinBPQ did not answer the command down the circuit:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
}

/// Two packetd either side of LinBPQ, which repeats for them.
///
/// AXIP resolves each destination callsign to its own UDP address, so
/// one port reaches both stations and a frame LinBPQ repeats goes to
/// the station it names.
struct Trio {
    dir: support::LogDir,
    caller: String,
    answerer: String,
    telnet: u16,
    /// The processes, held so they die with the trio.
    _children: Vec<support::ChildGuard>,
}

impl Trio {
    fn logs(&self) -> String {
        format!(
            "linbpq:\n{}\nA:\n{}\nB:\n{}",
            tail(&self.dir.join("linbpq.log")),
            tail(&self.dir.join("packetd-a.log")),
            tail(&self.dir.join("packetd-b.log"))
        )
    }
}

fn trio(bin: &Path, digi: &str) -> Trio {
    trio_with(bin, digi, None)
}

/// The same three, with `netrom_answerer` naming the neighbor the
/// station behind the digipeater does NET/ROM with, which is what
/// makes LinBPQ know it as a node rather than a user.
fn trio_with(bin: &Path, digi: &str, netrom_answerer: Option<&str>) -> Trio {
    let neighbor = netrom_answerer.map(Neighbor::Netrom);
    trio_over(bin, digi, None, neighbor)
}

fn trio_over(
    bin: &Path,
    nodecall: &str,
    caller: Option<Neighbor>,
    answerer: Option<Neighbor>,
) -> Trio {
    let dir = log_dir();
    let bins = bins();
    let [bpq_udp, telnet, a_udp, b_udp] = free_ports::<4>();
    let mut children = Vec::new();

    let cfg = bpq_config(&linbpq::Config {
        nodecall,
        alias: "BPQNOD",
        peers: &[("N7LEM", a_udp), ("VK2DOT", b_udp)],
        udp: bpq_udp,
        telnet,
        digipeat: true,
        axip_port: axip_port(&[caller, answerer]),
        ..linbpq::Config::default()
    });
    children.push(linbpq::start(bin, &dir, &cfg, telnet, &dir.join("linbpq.log"), &[]));

    let mut client_sockets = Vec::new();
    for (call, udp, name, neighbor) in
        [("N7LEM", a_udp, "a", caller), ("VK2DOT", b_udp, "b", answerer)]
    {
        let (ipmodemd, modem) = ipmodemd::Config::serving()
            .bind(udp)
            .peer("2m", nodecall, bpq_udp)
            .start(&bins, &dir.join(format!("ipmodemd-{name}.log")));
        children.push(ipmodemd);
        let packetd = Packetd::start(
            &bins,
            &dir,
            &format!("packetd-{name}"),
            &packetd_station(&modem, call, Setup { neighbor, ..Setup::default() }),
        );
        client_sockets.push(packetd.client.url());
        children.push(packetd.child);
    }
    let [caller, answerer] = <[String; 2]>::try_from(client_sockets).expect("two stations");

    Trio { dir, caller, answerer, telnet, _children: children }
}

/// LinBPQ digipeats here because AXIP resolves each destination
/// callsign to its own peer, so one port of its reaches both
/// stations.  packetd between two of them is the other way round: two
/// ports, each with the other named as where a repeat goes.
#[test]
fn a_call_linbpq_digipeats_reaches_a_node_behind_it() {
    // The same geometry as the digipeat above, with the station behind
    // the digipeater a NET/ROM node, which every LinBPQ test but this
    // one has switched off.  It is a different path through packetd: a
    // link dialled to the callsign a node answers on is admitted for
    // the layer above the link rather than offered a session at once,
    // since that is how a neighbor's link arrives, and it is the
    // caller's first text frame that finds the listener.  Digipeated,
    // that path was never put to a real repeater.
    let bin = linbpq_bin();
    let trio = trio_with(&bin, "G8BPQ-4", Some("G8BPQ-4"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&trio.answerer, ax25_listen("VK2DOT")));
    let server = runtime.spawn(say_and_hang_up(listener, "the node behind the digi"));

    let (_, stdout, stderr) = bins().place_call(&[
        "VK2DOT",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--via",
        "G8BPQ-4",
        "--client",
        &trio.caller,
        "--send",
        "hello through the digi",
        "--seconds",
        "30",
    ]);
    assert!(
        stderr.contains("connected to VK2DOT"),
        "the digipeated call to a node did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        trio.logs()
    );
    assert!(
        stdout.contains("the node behind the digi"),
        "the listener behind the node's own callsign never answered:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        trio.logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn a_netrom_circuit_from_linbpq_reaches_a_listener_on_packetd() {
    // The other way about from the circuit packetd places: LinBPQ's
    // operator types the connect, its node is the one that asks, and
    // what answers is a listener on packetd that never heard of LinBPQ
    // until the circuit arrived.
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-3", Some("G8BPQ-3"));

    // packetd listens over NET/ROM for its own node and greets whoever
    // calls, and says so in its broadcasts.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener =
        runtime.block_on(listening(&pair.client_socket, netrom_listen("N7LEM", "NODEA")));
    let server = runtime.spawn(serve_netrom(
        listener,
        "hello from N7LEM",
        "hello from the caller",
        "VK3XX-1",
    ));

    // LinBPQ must learn packetd's node before it can be asked for it.
    let mut node = Node::login(pair.telnet);
    until(
        Duration::from_secs(180),
        |heard| {
            format!(
                "LinBPQ never learned packetd's node: {heard}\nlinbpq:\n{}\npacketd:\n{}",
                tail(&pair.dir.join("linbpq.log")),
                tail(&pair.dir.join("packetd.log"))
            )
        },
        || {
            node.say("NODES");
            node.try_expect("NODEA", Duration::from_secs(2)).map(drop)
        },
    );

    // The operator connects to the alias, and the greeting comes back
    // up the circuit to the telnet session.
    node.say("C NODEA");
    let answer = node
        .try_expect("hello from N7LEM", Duration::from_secs(30))
        .unwrap_or_else(|why| {
            panic!(
                "the listener's greeting did not come up the circuit: {why}\nlinbpq:\n{}\npacketd:\n{}",
                tail(&pair.dir.join("linbpq.log")),
                tail(&pair.dir.join("packetd.log"))
            )
        });
    assert!(
        answer.contains("Connected to NODEA:N7LEM"),
        "LinBPQ did not place the circuit: {answer}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );

    // The operator types a line, which goes down the circuit to the
    // listener, and then goes away, which LinBPQ turns into a
    // disconnect (DisconnectOnClose) that ends the circuit.
    node.say("hello from the caller");
    std::thread::sleep(Duration::from_secs(2));
    drop(node);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish when the circuit goes")
            .unwrap();
    });
}

#[test]
fn a_call_linbpq_digipeats_reaches_the_station_behind_it() {
    let bin = linbpq_bin();
    let trio = trio(&bin, "G8BPQ-4");

    // The station behind the digipeater answers whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&trio.answerer, ax25_listen("VK2DOT")));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT behind the digi"));

    // The caller names LinBPQ as the digipeater, and speaks first so
    // that a session is offered on the other side.
    let (_, stdout, stderr) = bins().place_call(&[
        "VK2DOT",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--via",
        "G8BPQ-4",
        "--client",
        &trio.caller,
        "--send",
        "hello through the digi",
        "--seconds",
        "30",
    ]);
    assert!(
        stderr.contains("connected to VK2DOT"),
        "the digipeated call did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        trio.logs()
    );
    assert!(
        stdout.contains("VK2DOT behind the digi"),
        "the answer did not come back through the digipeater:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        trio.logs()
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn a_service_linbpq_asks_for_by_number_is_refused_out_loud() {
    // LinBPQ's operator can name a service rather than a callsign:
    // C NTTY@NODEA goes out under its own opcode 8, L4CREQX, with the
    // service number in the sequence bytes (asmstrucs.h:45,
    // L4Code.c:466).  packetd does not speak it -- a service here is
    // addressed by the callsign it answers at -- but it does name it,
    // so the sysop sees who asked and for what rather than nothing.
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-3", Some("G8BPQ-3"));

    // A listener is up at packetd's node, so a request that did reach the
    // router would be answered rather than refused for want of one.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener =
        runtime.block_on(listening(&pair.client_socket, netrom_listen("N7LEM", "NODEA")));
    let _server = runtime.spawn(serve_netrom(
        listener,
        "hello from N7LEM",
        "hello from the caller",
        "VK3XX-1",
    ));

    // LinBPQ must learn packetd's node before it can be asked for it.
    let mut node = Node::login(pair.telnet);
    until(
        Duration::from_secs(180),
        |heard| {
            format!(
                "LinBPQ never learned packetd's node: {heard}\nlinbpq:\n{}\npacketd:\n{}",
                tail(&pair.dir.join("linbpq.log")),
                tail(&pair.dir.join("packetd.log"))
            )
        },
        || {
            node.say("NODES");
            node.try_expect("NODEA", Duration::from_secs(2)).map(drop)
        },
    );

    node.say("C NTTY@NODEA");
    if let Ok(answer) = node.try_expect("not found", Duration::from_secs(2)) {
        panic!(
            "LinBPQ did not know the node to ask, so nothing was sent: {answer}\nlinbpq:\n{}",
            tail(&pair.dir.join("linbpq.log"))
        );
    }

    // What the sysop sees: who asked, on which port, and for which
    // service.  NTTY is 87 (Cmd.c:244, after NOS's IPPORT_TTYLINK).
    assert!(
        log_says(
            &pair.dir.join("packetd.log"),
            "a node asked for a NET/ROM service by number",
            Duration::from_secs(60)
        ),
        "packetd dropped the request without saying why:\npacketd:\n{}",
        tail(&pair.dir.join("packetd.log"))
    );
    if let Ok(answer) = node.try_expect("Connected to", Duration::from_secs(2)) {
        panic!(
            "a service asked for by number must not get a session: {answer}\nlinbpq:\n{}\npacketd:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("packetd.log"))
        );
    }
    let log = plain(&std::fs::read_to_string(pair.dir.join("packetd.log")).unwrap());
    assert!(
        log.contains("service=87"),
        "the refusal did not name the service asked for:\npacketd:\n{}",
        tail(&pair.dir.join("packetd.log"))
    );
    assert!(
        log.contains("from=G8BPQ-3"),
        "the refusal did not name who asked:\npacketd:\n{}",
        tail(&pair.dir.join("packetd.log"))
    );
}

fn interlink<'a>(routes: &'a [String], neighbor: &str) -> Option<[&'a str; 3]> {
    routes
        .iter()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|fields| fields.contains(&neighbor))?
        .last_chunk()
        .copied()
}

fn inp3_route(d: &Destination) -> Option<String> {
    let Word::Inp3 { hops, .. } = d.word else {
        return None;
    };
    let aliases: Vec<String> = d.aliases.iter().map(ToString::to_string).collect();
    Some(format!(
        "{}:{} hops {hops} via {} on {}",
        aliases.join(","),
        d.station,
        d.neighbor,
        d.port
    ))
}

#[test]
fn linbpq_and_packetd_learn_nodes_from_each_others_rifs_and_a_circuit_crosses_the_routes() {
    let bin = linbpq_bin();
    let linbpq = Some(Neighbor::Inp3("G8BPQ-3"));
    let trio = trio_over(&bin, "G8BPQ-3", linbpq, linbpq);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _caller = runtime.block_on(listening(&trio.caller, netrom_listen("N7LEM", "NODEA")));
    let answerer = runtime.block_on(listening(&trio.answerer, netrom_listen("VK2DOT", "NODEB")));

    let mut node = Node::login(trio.telnet);
    for neighbor in ["N7LEM", "VK2DOT"] {
        until(
            Duration::from_secs(60),
            |routes| {
                format!(
                    "LinBPQ and {neighbor} did not both measure the interlink: {routes:?}\n{}",
                    trio.logs()
                )
            },
            || {
                let routes = node.ask("ROUTES V");
                match interlink(&routes, neighbor) {
                    Some([by_linbpq, by_packetd, "F"])
                        if by_linbpq != "0.00s" && by_packetd != "0.00s" =>
                    {
                        Ok(())
                    }
                    _ => Err(routes),
                }
            },
        );
    }

    for (client_socket, far) in [
        (&trio.caller, "NODEB:VK2DOT hops 2 via G8BPQ-3 on udp"),
        (&trio.answerer, "NODEA:N7LEM hops 2 via G8BPQ-3 on udp"),
    ] {
        runtime.block_on(async {
            let client = client_at(client_socket).await;
            until_async(
                Duration::from_secs(60),
                |routes| format!("LinBPQ's RIFs did not teach {far}: {routes:?}\n{}", trio.logs()),
                async || {
                    let routes = client.routes().await.unwrap();
                    let mut learned: Vec<String> =
                        routes.destinations.iter().filter_map(inp3_route).collect();
                    learned.sort_unstable();
                    let expected = ["BPQNOD:G8BPQ-3 hops 1 via G8BPQ-3 on udp", far];
                    (learned == expected).then_some(()).ok_or(routes)
                },
            )
            .await;
        });
    }

    let server = runtime.spawn(async move {
        let mut taken = answerer.accept().await;
        taken.say("hello from NODEB").await;
        let heard = taken.read_to_end().await;
        (taken.remote(), taken.user(), heard)
    });
    let caller = runtime.block_on(async {
        let dial = netrom_dial("VK2DOT", "N7LEM-5");
        let mut caller = connected::<calls::Netrom>(&trio.caller, dial).await;
        let through = &caller.circuit.established().through;
        assert_eq!(
            (through.neighbor, &through.link.port),
            (station("G8BPQ-3"), &port_named("udp"))
        );
        let greeting = tokio::time::timeout(Duration::from_secs(30), caller.hear())
            .await
            .unwrap_or_else(|_| panic!("the greeting did not cross LinBPQ:\n{}", trio.logs()));
        assert_eq!(greeting.as_deref(), Some(&b"hello from NODEB\r"[..]), "{}", trio.logs());
        caller.say("hello from N7LEM-5").await;
        caller
    });

    for (call, named) in [("N7LEM", "NODEA:N7LEM"), ("VK2DOT", "NODEB:VK2DOT")] {
        let told = node.ask(&format!("NODES {call}"));
        let [heading, route] = &told[..] else {
            panic!("LinBPQ has other than one route to {call}: {told:?}\n{}", trio.logs());
        };
        assert_eq!(*heading, format!("Routes to: {named}"));
        let fields: Vec<&str> = route.split_whitespace().collect();
        let [active, hops, _time, port, neighbor, _heard_at] = fields[..] else {
            panic!("LinBPQ's circuit did not take an INP3 route to {call}: {told:?}");
        };
        assert_eq!([active, hops, port, neighbor], [">", "1", "1", call]);
    }

    let (remote, user, heard) = runtime.block_on(async {
        caller.hang_up().await;
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish when the circuit goes")
            .unwrap()
    });
    assert_eq!((remote, user), (station("N7LEM"), Some(station("N7LEM-5"))));
    assert_eq!(heard, b"hello from N7LEM-5\r");
}

fn compressing_pair(info: Option<&str>) -> Pair {
    let setup =
        Setup { port: "compression #true", globals: &["L2Compress=1"], info, ..Setup::default() };
    pair_over(&linbpq_bin(), "N7LEM", "G8BPQ-1", setup)
}

fn hashed_lines() -> Vec<String> {
    (0_u8..13).map(|n| format!("line {n:02} {}", hex::encode(Sha256::digest([n])))).collect()
}

fn pids_from(frames: &[Frame], src: &str) -> Vec<Option<Pid>> {
    frames
        .iter()
        .filter(|f| f.src == station(src) && matches!(f.control, ControlField::I { .. }))
        .map(|f| f.pid)
        .collect()
}

#[test]
fn a_batch_linbpq_compresses_into_three_frames_arrives_whole_at_packetd() {
    let lines = hashed_lines();
    let pair = compressing_pair(Some(&lines.join("\n")));
    let (first, rest) = lines.split_first().expect("thirteen lines");
    let expected = format!("BPQNOD:G8BPQ-1}} {first} \r{}\r", rest.join("\r"));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.client_socket));

    let (compression, heard) = runtime.block_on(async {
        let dial = ax25_dial("G8BPQ-1", "N7LEM", "udp");
        let mut link = connected::<Ax25>(&pair.client_socket, dial).await;
        link.say("INFO").await;
        let mut heard = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while heard.len() < expected.len() {
            match tokio::time::timeout_at(deadline, link.hear()).await {
                Ok(Some(data)) => heard.extend(data),
                Ok(None) | Err(_) => break,
            }
        }
        let compression = link.circuit.established().effective.compression;
        link.hang_up().await;
        (compression, heard)
    });

    let logs = pair.logs();
    assert!(compression, "the XIDs did not agree on compression\n{logs}");
    assert_eq!(String::from_utf8_lossy(&heard), expected, "{logs}");
    assert_eq!(
        pids_from(&drain(&runtime, &mut frames), "G8BPQ-1"),
        [Some(Pid::CompressedMore), Some(Pid::CompressedMore), Some(Pid::CompressedFinal)],
        "{logs}"
    );
}

fn crosses_compressed_to_linbpq<S, F>(pair: &Pair, lines: &[String], say: S) -> Vec<Option<Pid>>
where
    S: FnOnce(Taken<Ax25>) -> F + Send + 'static,
    F: Future<Output = Taken<Ax25>> + Send,
{
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.client_socket));
    let listener = runtime.block_on(listening(&pair.client_socket, ax25_listen("N7LEM")));
    let server = runtime.spawn(async move {
        let mut taken = say(listener.accept().await).await;
        taken.read_to_end().await;
        taken.circuit.established().effective.compression
    });

    let mut node = Node::login(pair.telnet);
    node.say("NC 1 N7LEM");
    let last = lines.last().expect("some lines");
    let heard = node.expect(last, Duration::from_secs(60));
    let sent = pids_from(&drain(&runtime, &mut frames), "N7LEM");
    drop(node);
    let compression = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish once LinBPQ disconnects")
            .unwrap()
    });

    let logs = pair.logs();
    assert!(compression, "the XIDs did not agree on compression\n{logs}");
    let arrived: Vec<&str> =
        heard.split(['\r', '\n']).filter(|line| line.starts_with("line ")).collect();
    assert_eq!(arrived, lines, "{logs}");
    sent
}

async fn set(circuit: &Circuit<Ax25>, setting: Setting) {
    let answer = circuit.writer().set(setting.clone()).await.unwrap();
    assert_eq!(answer, Ok(setting));
}

fn text_crosses_compressed_to_linbpq(paclen: u16) -> Vec<Option<Pid>> {
    let paclen = Setting::Paclen(Bounded::new(paclen.into()).expect("a paclen"));
    let lines = hashed_lines();
    let text = Bytes::from(format!("{}\r", lines.join("\r")));
    crosses_compressed_to_linbpq(&compressing_pair(None), &lines, async move |taken| {
        for write in text.chunks(256) {
            set(&taken.circuit, paclen.clone()).await;
            taken.circuit.send(text.slice_ref(write)).await.unwrap();
        }
        taken
    })
}

#[test]
fn text_packetd_compresses_into_four_frames_arrives_whole_at_linbpq() {
    let sent = text_crosses_compressed_to_linbpq(256);
    assert_eq!(sent, [Some(Pid::CompressedFinal); 4]);
}

#[test]
fn four_batches_packetd_cuts_into_two_frames_each_arrive_whole_at_linbpq() {
    let sent = text_crosses_compressed_to_linbpq(100);
    let batch = [Some(Pid::CompressedMore), Some(Pid::CompressedFinal)];
    assert_eq!(sent, [batch; 4].concat());
}

#[test]
fn text_written_while_the_window_is_full_reaches_linbpq_in_one_batch() {
    let losing = Arc::new(AtomicBool::new(false));
    let setup = Setup {
        port: "compression #true\nwindow_size 1",
        globals: &["L2Compress=1"],
        loses_from_linbpq: Some(Lost::While(&losing)),
        ..Setup::default()
    };
    let pair = pair_over(&linbpq_bin(), "N7LEM", "G8BPQ-1", setup);
    let mut lines = hashed_lines()[..9].to_vec();
    lines[0].truncate("line 00".len());
    let writes = [0..1, 1..4, 4..7, 7..8, 8..9].map(|at| format!("{}\r", lines[at].join("\r")));
    let sent = crosses_compressed_to_linbpq(&pair, &lines, async move |taken| {
        losing.store(true, Ordering::SeqCst);
        let paclen = Setting::Paclen(Bounded::new(240).expect("a paclen"));
        let [first, behind @ ..] = writes;
        taken.circuit.send(first.into()).await.unwrap();
        set(&taken.circuit, paclen).await;
        for write in behind {
            taken.circuit.send(write.into()).await.unwrap();
        }
        let four_wait = async {
            while taken.circuit.status().await.unwrap().figures.unsent != 4 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), four_wait)
            .await
            .expect("four writes should wait for the window");
        losing.store(false, Ordering::SeqCst);
        taken
    });
    assert_eq!(sent, [Some(Pid::NoLayer3), Some(Pid::CompressedFinal), Some(Pid::CompressedFinal)]);
}
