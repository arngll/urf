// SPDX-License-Identifier: ISC

//! Interop against LinBPQ, the switch these protocols came from.
//!
//! packetd's `axinetd` and LinBPQ's BPQAXIP port already agree on a wire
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
use std::time::Duration;

mod support;
use support::ax25_listen;
use support::{
    Address, Ether, Node, Packetd, Station, bins, bpq_config, free_ports, greet_and_wait,
    linbpq_bin, listening, log_dir, log_says, netrom_listen, plain, say_and_hang_up, serve_netrom,
    spawn, station, tail, unnumbered, until, until_async, wait_for_port, watch, write_file,
};

fn packetd_station(modem: u16, callsign: &str, netrom: Option<&str>) -> Station {
    let station =
        Station::new(callsign, &Address::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], modem))))
            .port("udp", "2m");
    match netrom {
        Some(neighbor) => station
            .block("netrom {\n    quality 200\n    broadcast-interval 1\n    ttl 7\n    min-quality 10\n    max-destinations 200\n    obsolescence-init 6\n    window-size 4\n}\n")
            .netrom_route(&format!("route \"{neighbor}\" port=\"udp\" quality=200")),
        None => station,
    }
}

/// Both stations, wired to each other by UDP: LinBPQ, packetd, and the
/// `axinetd` that is packetd's radio.
struct Pair {
    dir: support::LogDir,
    sessions: String,
    telnet: u16,
    /// The processes, held so they die with the pair.
    _children: Vec<support::ChildGuard>,
}

fn pair(bin: &Path, packetd_call: &str, nodecall: &str, netrom: Option<&str>) -> Pair {
    pair_over(bin, packetd_call, nodecall, netrom, None)
}

/// The same, over a channel that loses the given share of what crosses
/// it and delays the rest by 20 ms.
///
/// LinBPQ speaks AXIP over UDP and cannot reach `ether` any other way,
/// so `ether --udp` relays between it and the modem, losing and
/// delaying as one of its own channels does.  Both stations' AXIP
/// addresses point at the relay, and each hears the other through it.
fn lossy_pair(bin: &Path, packetd_call: &str, nodecall: &str, loss: f64) -> Pair {
    pair_over(bin, packetd_call, nodecall, None, Some(loss))
}

fn pair_over(
    bin: &Path,
    packetd_call: &str,
    nodecall: &str,
    netrom: Option<&str>,
    loss: Option<f64>,
) -> Pair {
    let dir = log_dir();
    let bins = bins();
    let [bpq_udp, packetd_udp, telnet, modem, ether_udp] = free_ports::<5>();
    let mut children = Vec::new();

    // What each station sends to: the relay where there is one, and
    // each other where there is not.
    let (packetd_sends_to, bpq_sends_to) = match loss {
        Some(_) => (ether_udp, ether_udp),
        None => (bpq_udp, packetd_udp),
    };

    let cfg = bpq_config(
        nodecall,
        "BPQNOD",
        &[(packetd_call, bpq_sends_to)],
        bpq_udp,
        telnet,
        false,
        &[],
    );
    write_file(&dir, "bpq32.cfg", &cfg);
    let at = dir.to_str().unwrap();
    children.push(spawn(
        &bin.join("linbpq"),
        &["-c", at, "-l", at, "-d", at],
        &dir.join("linbpq.log"),
    ));
    wait_for_port("linbpq", telnet, Duration::from_secs(20));

    if let Some(share) = loss {
        let ether = Ether::start_with(
            &bins,
            &dir,
            "ether.log",
            &["2m"],
            &[
                "--loss",
                &format!("2m={share}"),
                "--delay",
                "20",
                "--udp",
                &format!("2m=127.0.0.1:{ether_udp},127.0.0.1:{packetd_udp},127.0.0.1:{bpq_udp}"),
            ],
        );
        children.push(ether.child);
    }

    children.push(spawn(
        &bins.bin("axinetd"),
        &[
            "--listen",
            &format!("127.0.0.1:{modem}"),
            "--bind",
            &format!("127.0.0.1:{packetd_udp}"),
            "--peer",
            &format!("2m=127.0.0.1:{packetd_sends_to}"),
        ],
        &dir.join("axinetd.log"),
    ));
    wait_for_port("axinetd", modem, Duration::from_secs(10));

    let packetd =
        Packetd::start(&bins, &dir, "packetd", &packetd_station(modem, packetd_call, netrom));
    let sessions = packetd.sessions.url();
    children.push(packetd.child);

    Pair { dir, sessions, telnet, _children: children }
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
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
        "--sessions",
        &pair.sessions,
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
/// the cost either way is xid-retries, which is why its default is one
/// and not three (ukza-7fy.23).
#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_second_call_to_linbpq_lands_and_asks_at_most_twice() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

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
            "--sessions",
            &pair.sessions,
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
    let mut frames = runtime.block_on(watch(&pair.sessions));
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
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn linbpq_frmrs_our_xid_and_takes_the_one_in_its_own_order() {
    // LinBPQ reads the HDLC field most significant octet first and
    // FRMRs an XID that does not then offer modulo 8 and SREJ
    // multiframe (L2Code.c, ProcessXIDCommand), which is every one in
    // figure 4.6's order.  So the FRMR draws one more XID, written its
    // way, which it answers: a v2.2 link at modulo 8, made with SABM,
    // and no SABME ever goes out to be refused (ukza-831.96.44).
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.sessions));

    let (_, stdout, _) = bins().place_call(&[
        "G8BPQ-1",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "udp",
        "--sessions",
        &pair.sessions,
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
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_to_linbpq_completes_over_a_channel_that_loses() {
    let bin = linbpq_bin();
    let pair = lossy_pair(&bin, "N7LEM", "G8BPQ-1", 0.2);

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
        "--sessions",
        &pair.sessions,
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
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn bulk_to_linbpq_fills_the_window_over_and_over() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    // Numbered, so a frame dropped, doubled or put out of order shows
    // up as a missing or misplaced line rather than as a shorter total.
    const LINES: usize = 200;
    let bulk: String = (0..LINES).map(|n| format!("line {n:04} {}\r", "-".repeat(40))).collect();
    let greeting = format!("{bulk}END OF BULK\r");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.sessions, ax25_listen("N7LEM")));
    let server = runtime.spawn(say_and_hang_up(listener, greeting.leak()));
    let mut frames = runtime.block_on(watch(&pair.sessions));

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
    let read = support::parsed(&air, urf_protocol::ax25::Modulus::Mod8);
    let i_frames = read
        .iter()
        .filter(|f| matches!(f.control(), urf_protocol::ax25::ControlField::I { .. }))
        .count();
    let acks = read
        .iter()
        .filter(|f| matches!(f.control(), urf_protocol::ax25::ControlField::S { .. }))
        .count();
    const WINDOW: usize = 7;
    assert!(i_frames >= 35, "{LINES} lines cannot cross in {i_frames} I-frames");
    assert!(
        acks >= i_frames / WINDOW,
        "a window of {WINDOW} cannot pass {i_frames} frames on {acks} acknowledgments"
    );
    assert!(acks > 1, "the sender never had to stop and wait, so nothing was flow controlled");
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
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn two_links_to_linbpq_at_once_do_not_disturb_each_other() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    // packetd's side of the inbound link: a listener that greets and
    // holds, so it is still up while the outbound link runs.  Hanging
    // up here would end LinBPQ's session and, with DisconnectOnClose,
    // the operator's socket with it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.sessions, ax25_listen("N7LEM")));
    let inbound = runtime.spawn(async {
        let mut taken = listener.accept().await;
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
    let (established, answer) = runtime.block_on(async {
        let (to_bpq, mut from_bpq) = taken
            .connect(packet_api::v1::connect_request::Protocol::Ax25(
                packet_api::v1::ax25::Connect {
                    destination: Some(station("G8BPQ-1")),
                    source: Some(station("N7LEM")),
                    via: vec![],
                    port: Some("udp".into()),
                    options: None,
                },
            ))
            .await;
        let established = from_bpq.message().await.unwrap().and_then(|first| first.event);
        to_bpq
            .send(packet_api::v1::AttachUp {
                message: Some(packet_api::v1::attach_up::Message::Data(b"PORTS\r".to_vec())),
            })
            .await
            .unwrap();
        let mut answer = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while !answer.contains("AXIP") {
            match tokio::time::timeout_at(deadline, from_bpq.message()).await {
                Ok(Ok(Some(event))) => {
                    if let Some(data) = support::data_of(&event) {
                        answer.push_str(&String::from_utf8_lossy(data));
                    }
                }
                _ => break,
            }
        }
        to_bpq
            .send(packet_api::v1::AttachUp {
                message: Some(packet_api::v1::attach_up::Message::Disconnect(
                    packet_api::v1::Disconnect {},
                )),
            })
            .await
            .unwrap();
        while let Ok(Some(event)) = from_bpq.message().await {
            if support::is_closed(&event) {
                break;
            }
        }
        (established, answer)
    });
    assert!(
        matches!(established, Some(packet_api::v1::circuit_event::Event::Established(_))),
        "the outbound link did not come up beside the inbound one: {established:?}\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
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
        tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(Ok(event)) = tokio_stream::StreamExt::next(&mut taken.circuit).await {
                if support::is_closed(&event) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("the inbound session should end with the operator")
    });
    assert!(
        closed,
        "the inbound session outlived the outbound call and then closed:\nlinbpq:\n{}\npacketd:\n{}",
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
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn linbpq_hangs_up_first_and_the_session_ends() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.sessions, ax25_listen("N7LEM")));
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
        ended,
        "the session should have ended by the peer's disconnect, not by a timeout:\nlinbpq:\n{}\npacketd:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("packetd.log"))
    );
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_from_linbpq_reaches_a_listener_on_packetd() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-2", None);

    // packetd listens for its own callsign and greets whoever calls,
    // without waiting to be spoken to first: a caller expects the
    // banner on connect, and LinBPQ's operator is one (ukza-7fy.14).
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.sessions, ax25_listen("N7LEM")));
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
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn the_two_learn_each_other_as_nodes_and_a_netrom_circuit_crosses() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-3", Some("G8BPQ-3"));

    // The node is NODEA because a listener says so.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _named = runtime.block_on(listening(&pair.sessions, netrom_listen("N7LEM", "NODEA")));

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
        let mut client = support::client_at(&pair.sessions).await;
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
                let routes = client
                    .station
                    .route_stat(packet_api::v1::RouteStatRequest {})
                    .await
                    .unwrap()
                    .into_inner();
                routes
                    .destinations
                    .iter()
                    .any(|d| d.node == Some(station("G8BPQ-3")))
                    .then_some(())
                    .ok_or(routes)
            },
        )
        .await;
    });

    // A NET/ROM circuit from packetd to LinBPQ's node, which greets it
    // and answers what is asked down it.
    let (_, stdout, stderr) = bins().place_call(&[
        "G8BPQ-3",
        "--from",
        "N7LEM",
        "--protocol",
        "netrom",
        "--sessions",
        &pair.sessions,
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
    /// The processes, held so they die with the trio.
    _children: Vec<support::ChildGuard>,
}

fn trio(bin: &Path, digi: &str) -> Trio {
    trio_with(bin, digi, None)
}

/// The same three, with `netrom_answerer` naming the neighbor the
/// station behind the digipeater does NET/ROM with, which is what
/// makes LinBPQ know it as a node rather than a user.
fn trio_with(bin: &Path, digi: &str, netrom_answerer: Option<&str>) -> Trio {
    let dir = log_dir();
    let bins = bins();
    let [bpq_udp, telnet, a_udp, a_modem, b_udp, b_modem] = free_ports::<6>();
    let mut children = Vec::new();

    let cfg = bpq_config(
        digi,
        "BPQNOD",
        &[("N7LEM", a_udp), ("VK2DOT", b_udp)],
        bpq_udp,
        telnet,
        true,
        &[],
    );
    write_file(&dir, "bpq32.cfg", &cfg);
    let at = dir.to_str().unwrap();
    children.push(spawn(
        &bin.join("linbpq"),
        &["-c", at, "-l", at, "-d", at],
        &dir.join("linbpq.log"),
    ));
    wait_for_port("linbpq", telnet, Duration::from_secs(20));

    let mut sessions = Vec::new();
    for (call, udp, modem, name) in
        [("N7LEM", a_udp, a_modem, "a"), ("VK2DOT", b_udp, b_modem, "b")]
    {
        children.push(spawn(
            &bins.bin("axinetd"),
            &[
                "--listen",
                &format!("127.0.0.1:{modem}"),
                "--bind",
                &format!("127.0.0.1:{udp}"),
                "--peer",
                &format!("2m=127.0.0.1:{bpq_udp}"),
            ],
            &dir.join(format!("axinetd-{name}.log")),
        ));
        wait_for_port("axinetd", modem, Duration::from_secs(10));
        let netrom = if name == "b" { netrom_answerer } else { None };
        let packetd = Packetd::start(
            &bins,
            &dir,
            &format!("packetd-{name}"),
            &packetd_station(modem, call, netrom),
        );
        sessions.push(packetd.sessions.url());
        children.push(packetd.child);
    }
    let [caller, answerer] = <[String; 2]>::try_from(sessions).expect("two stations");

    Trio { dir, caller, answerer, _children: children }
}

/// LinBPQ digipeats here because AXIP resolves each destination
/// callsign to its own peer, so one port of its reaches both
/// stations.  packetd between two of them is the other way round: two
/// ports, each with the other named as where a repeat goes.
#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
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
        "--sessions",
        &trio.caller,
        "--send",
        "hello through the digi",
        "--seconds",
        "30",
    ]);
    let logs = || {
        format!(
            "linbpq:\n{}\nA:\n{}\nB:\n{}",
            tail(&trio.dir.join("linbpq.log")),
            tail(&trio.dir.join("packetd-a.log")),
            tail(&trio.dir.join("packetd-b.log"))
        )
    };
    assert!(
        stderr.contains("connected to VK2DOT"),
        "the digipeated call to a node did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("the node behind the digi"),
        "the listener behind the node's own callsign never answered:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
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
    let listener = runtime.block_on(listening(&pair.sessions, netrom_listen("N7LEM", "NODEA")));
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
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_linbpq_digipeats_reaches_the_station_behind_it() {
    let bin = linbpq_bin();
    let trio = trio(&bin, "G8BPQ-4");

    // The station behind the digipeater answers whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&trio.answerer, ax25_listen("VK2DOT")));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT behind the digi"));

    // The caller names LinBPQ as the digipeater, and speaks first so
    // that a session is offered on the other side (ukza-7fy.14).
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
        "--sessions",
        &trio.caller,
        "--send",
        "hello through the digi",
        "--seconds",
        "30",
    ]);
    let logs = || {
        format!(
            "linbpq:\n{}\nA:\n{}\nB:\n{}",
            tail(&trio.dir.join("linbpq.log")),
            tail(&trio.dir.join("packetd-a.log")),
            tail(&trio.dir.join("packetd-b.log"))
        )
    };
    assert!(
        stderr.contains("connected to VK2DOT"),
        "the digipeated call did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("VK2DOT behind the digi"),
        "the answer did not come back through the digipeater:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_service_linbpq_asks_for_by_number_is_refused_out_loud() {
    // LinBPQ's operator can name a service rather than a callsign:
    // C NTTY@NODEA goes out under its own opcode 8, L4CREQX, with the
    // service number in the sequence bytes (asmstrucs.h:45,
    // L4Code.c:466).  packetd does not speak it -- a service here is
    // addressed by the callsign it answers at -- but it does name it,
    // so the sysop sees who asked and for what rather than nothing
    // (usrv-vpx.5).
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-3", Some("G8BPQ-3"));

    // A listener is up at packetd's node, so a request that did reach the
    // router would be answered rather than refused for want of one.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.sessions, netrom_listen("N7LEM", "NODEA")));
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
