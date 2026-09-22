// SPDX-License-Identifier: MIT

//! Interop against LinBPQ, the switch these protocols came from.
//!
//! ukza's `axudp` and LinBPQ's BPQAXIP port already agree on a wire
//! form: the frame's bytes and a CRC-16/X.25 trailer, in a UDP
//! datagram.  So the two speak AX.25 to each other over loopback, and
//! what these tests put under test is the protocol rather than the
//! medium.  A call goes each way: ukza calls LinBPQ's node and reads
//! its answer, and LinBPQ calls a listener on ukza and reads its
//! greeting.  LinBPQ is driven from its own telnet node, which is how
//! an operator would drive it.
//!
//! LinBPQ is not in this repository and is not built here.  LINBPQ_BIN
//! names the directory holding a built `linbpq`; without it these
//! tests do nothing, the way usrv's live tests treat UKZA_BIN.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

mod support;
use support::{
    Node, bpq_config, free_ports, greet_and_wait, linbpq_bin, listening, log_dir, netrom_listen,
    plain, say_and_hang_up, serve_netrom, spawn, station, tail, unnumbered, wait_for_port, watch,
    write_file,
};

/// A ukza station whose radio is UDP.
///
/// `netrom` says whether it broadcasts NODES.  A station LinBPQ has
/// heard in a NODES broadcast is a node to it, and a link from a node
/// is an inter-node link where it expects NET/ROM rather than a user
/// at its node prompt, so the AX.25 tests here are quiet.
fn ukza_config(modem: &str, sessions: u16, callsign: &str, netrom: Option<&str>) -> String {
    let netrom = match netrom {
        Some(neighbor) => format!(
            r#"
netrom {{
    quality 200
    broadcast-interval 1
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
    route "{neighbor}" port="udp" quality=200
}}
"#
        ),
        None => String::new(),
    };
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

sessions {{
    address tcp "127.0.0.1" {sessions}
}}

modem "tw" {{
    address url "{modem}"
}}

port "udp" {{
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}
{netrom}"#
    )
}

/// Both stations, wired to each other by UDP: LinBPQ, ukza, and the
/// `axudp` that is ukza's radio.
struct Pair {
    dir: support::LogDir,
    sessions: String,
    telnet: u16,
    /// The processes, held so they die with the pair.
    _children: Vec<support::ChildGuard>,
}

fn pair(bin: &Path, ukza_call: &str, nodecall: &str, netrom: Option<&str>) -> Pair {
    pair_over(bin, ukza_call, nodecall, netrom, None)
}

/// The same, over a channel that loses the given share of what crosses
/// it and delays the rest by 20 ms.
///
/// LinBPQ speaks AXIP over UDP and cannot reach `ether` any other way,
/// so `ether --udp` relays between it and the modem, losing and
/// delaying as one of its own channels does.  Both stations' AXIP
/// addresses point at the relay, and each hears the other through it.
fn lossy_pair(bin: &Path, ukza_call: &str, nodecall: &str, loss: f64) -> Pair {
    pair_over(bin, ukza_call, nodecall, None, Some(loss))
}

fn pair_over(
    bin: &Path,
    ukza_call: &str,
    nodecall: &str,
    netrom: Option<&str>,
    loss: Option<f64>,
) -> Pair {
    let dir = log_dir();
    let [
        bpq_udp,
        ukza_udp,
        telnet,
        modem,
        sessions,
        ether_udp,
        ether_grpc,
    ] = free_ports::<7>();
    let mut children = Vec::new();

    // What each station sends to: the relay where there is one, and
    // each other where there is not.
    let (ukza_sends_to, bpq_sends_to) = match loss {
        Some(_) => (ether_udp, ether_udp),
        None => (bpq_udp, ukza_udp),
    };

    let cfg = bpq_config(
        nodecall,
        "BPQNOD",
        &[(ukza_call, bpq_sends_to)],
        bpq_udp,
        telnet,
        false,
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
        children.push(spawn(
            Path::new(env!("CARGO_BIN_EXE_ether")),
            &[
                "--listen",
                &format!("127.0.0.1:{ether_grpc}"),
                "--channel",
                "2m",
                "--loss",
                &format!("2m={share}"),
                "--delay",
                "20",
                "--udp",
                &format!("2m=127.0.0.1:{ether_udp},127.0.0.1:{ukza_udp},127.0.0.1:{bpq_udp}"),
            ],
            &dir.join("ether.log"),
        ));
        wait_for_port("ether", ether_grpc, Duration::from_secs(10));
    }

    children.push(spawn(
        Path::new(env!("CARGO_BIN_EXE_axudp")),
        &[
            "--listen",
            &format!("127.0.0.1:{modem}"),
            "--bind",
            &format!("127.0.0.1:{ukza_udp}"),
            "--peer",
            &format!("2m=127.0.0.1:{ukza_sends_to}"),
        ],
        &dir.join("axudp.log"),
    ));
    wait_for_port("axudp", modem, Duration::from_secs(10));

    let config = write_file(
        &dir,
        "ukza.kdl",
        &ukza_config(
            &format!("http://127.0.0.1:{modem}"),
            sessions,
            ukza_call,
            netrom,
        ),
    );
    children.push(spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[config.to_str().unwrap()],
        &dir.join("ukza.log"),
    ));
    wait_for_port("ukza", sessions, Duration::from_secs(20));

    Pair {
        dir,
        sessions: format!("http://127.0.0.1:{sessions}"),
        telnet,
        _children: children,
    }
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_from_ukza_reaches_linbpqs_node_and_its_answer_comes_back() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    // ukza calls LinBPQ's node and asks it something only LinBPQ can
    // answer: the ports it was configured with.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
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
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to G8BPQ-1") && stderr.contains("over PROTOCOL_AX25"),
        "no AX.25 link to LinBPQ:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        stdout.contains("AXIP") && stdout.contains("Telnet"),
        "LinBPQ's node did not answer the command:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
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
        let output = Command::new(env!("CARGO_BIN_EXE_call"))
            .args([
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
            ])
            .output()
            .expect("run call");
        String::from_utf8_lossy(&output.stderr).into_owned()
    };

    let first = ask();
    assert!(
        first.contains("CLOSE_REASON_NORMAL"),
        "the first call did not reach LinBPQ's node: {first}
linbpq:
{}
ukza:
{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.sessions));
    let second = ask();
    assert!(
        second.contains("CLOSE_REASON_NORMAL"),
        "the second call did not reach LinBPQ's node: {second}
linbpq:
{}
ukza:
{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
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
        .filter(|(kind, _)| *kind == protocol::ax25::UnnumberedKind::Xid)
        .count();
    assert!(
        xids > 0 && xids <= 2,
        "the XID is asked once and retried once, and no more: {u:?}"
    );
    assert!(
        u.iter()
            .any(|(kind, _)| *kind == protocol::ax25::UnnumberedKind::Sabm),
        "and the SABM that follows is what makes the link: {u:?}"
    );
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn linbpq_frmrs_our_xid_and_the_call_is_made_with_sabm() {
    // LinBPQ 6.0.25.39 answers an XID command with FRMR, reporting the
    // control field it rejected.  Section 4.3.3.2 says a station older
    // than v2.2 answers that way, and 6.3.2 says what follows: the
    // default set of parameters, modulo 8 among them, and a version 2.0
    // connection.  So the call is made with SABM and no SABME ever goes
    // out to be refused.  One exchange, as before, and no second
    // modulus in the session for a stale answer to complete.
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.sessions));

    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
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
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("Ports"),
        "LinBPQ did not answer PORTS:\nstdout: {stdout}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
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
        u.iter().take(4).copied().collect::<std::vec::Vec<_>>(),
        std::vec![
            (protocol::ax25::UnnumberedKind::Xid, true),
            (protocol::ax25::UnnumberedKind::Frmr, false),
            (protocol::ax25::UnnumberedKind::Sabm, true),
            (protocol::ax25::UnnumberedKind::Ua, false),
        ],
        "XID, FRMR, SABM, UA is what LinBPQ gives: {u:?}\nukza:\n{}",
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        !u.iter()
            .any(|(kind, _)| *kind == protocol::ax25::UnnumberedKind::Sabme),
        "nothing asked LinBPQ for modulo 128, so nothing had to refuse it: {u:?}"
    );
}

/// A call to LinBPQ over a channel that loses a fifth of what crosses
/// it and delays the rest.
///
/// Everything else here runs over a channel that never loses anything,
/// so AX.25's retransmission has only ever been put to another ukza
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
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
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
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to G8BPQ-1"),
        "the link never came up over the lossy channel:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("ether.log")),
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        stderr.contains("CLOSE_REASON_NORMAL"),
        "LinBPQ never acted on the frame and hung up:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("ether.log")),
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
}

/// Enough data in one direction to fill the window over and over.
///
/// Everything else here sends a line or two, which one I-frame holds,
/// so neither end's window has ever been put to the other: ukza may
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
    let bulk: String = (0..LINES)
        .map(|n| format!("line {n:04} {}\r", "-".repeat(40)))
        .collect();
    let greeting = format!("{bulk}END OF BULK\r");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &pair.sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, greeting.leak()));
    let mut frames = runtime.block_on(watch(&pair.sessions));

    let mut node = Node::login(pair.telnet);
    node.say("C 1 N7LEM");
    let seen = node.wait_for("END OF BULK", Duration::from_secs(120));

    for n in [0, 1, LINES / 2, LINES - 2, LINES - 1] {
        assert!(
            seen.contains(&format!("line {n:04}")),
            "line {n} never arrived out of {LINES}:\nlinbpq:\n{}\nukza:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("ukza.log"))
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
        assert!(
            !seen[at..].contains(&marker),
            "line {n} arrived more than once"
        );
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
    // The window is ukza's configured seven rather than the four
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
    let read = support::parsed(&air, protocol::ax25::Modulus::Mod8);
    let i_frames = read
        .iter()
        .filter(|f| matches!(f.control(), protocol::ax25::ControlField::I { .. }))
        .count();
    let acks = read
        .iter()
        .filter(|f| matches!(f.control(), protocol::ax25::ControlField::S { .. }))
        .count();
    const WINDOW: usize = 7;
    assert!(
        i_frames >= 35,
        "{LINES} lines cannot cross in {i_frames} I-frames"
    );
    assert!(
        acks >= i_frames / WINDOW,
        "a window of {WINDOW} cannot pass {i_frames} frames on {acks} acknowledgments"
    );
    assert!(
        acks > 1,
        "the sender never had to stop and wait, so nothing was flow controlled"
    );
}

/// Two links to LinBPQ at once, one each way.
///
/// A port holds as many links as there are stations on it, and the
/// two directions share nothing but the channel: ukza's call to
/// LinBPQ's node and LinBPQ's call to ukza's listener are separate
/// links with separate windows, sequence numbers and timers, and
/// neither end may confuse them.  Both are up at the same time here,
/// and each must answer for itself.
#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn two_links_to_linbpq_at_once_do_not_disturb_each_other() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-1", None);

    // ukza's side of the inbound link: a listener that greets and
    // holds, so it is still up while the outbound link runs.  Hanging
    // up here would end LinBPQ's session and, with DisconnectOnClose,
    // the operator's socket with it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &pair.sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let held = runtime.spawn(greet_and_wait(listener, "ukza answering LinBPQ"));

    // LinBPQ calls in.  Its operator stays on the session.
    let mut node = Node::login(pair.telnet);
    let answered = node.ask("C 1 N7LEM", Duration::from_secs(20));
    assert!(
        answered.contains("ukza answering LinBPQ"),
        "the inbound link never reached the listener: {answered:?}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );

    // With that one up, ukza calls out on the same port.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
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
            "30",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to G8BPQ-1"),
        "the outbound link did not come up beside the inbound one:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        stdout.contains("AXIP"),
        "the outbound link's answer did not come back:\nstdout: {stdout}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );

    // The inbound link was up throughout -- the outbound call ran
    // while the operator's session was open -- and ends when the
    // operator goes.
    drop(node);
    let closed = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), held)
            .await
            .expect("the inbound session should end with the operator")
            .unwrap()
    });
    assert!(
        closed,
        "the inbound session outlived the outbound call and then closed:\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
}

/// LinBPQ hangs up first, and ukza's session hears it as a close.
///
/// Every other test here has ukza end the link, so `Connected::on_disc`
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
    let listener = runtime.block_on(listening(
        &pair.sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    // A listener that greets and then waits to be hung up on.
    let held = runtime.spawn(greet_and_wait(listener, "ukza waiting to be hung up on"));

    let mut node = Node::login(pair.telnet);
    let answered = node.ask("C 1 N7LEM", Duration::from_secs(20));
    assert!(
        answered.contains("ukza waiting to be hung up on"),
        "the link never reached the listener: {answered:?}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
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
        "the session should have ended by the peer's disconnect, not by a timeout:\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_from_linbpq_reaches_a_listener_on_ukza() {
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-2", None);

    // ukza listens for its own callsign and greets whoever calls,
    // without waiting to be spoken to first: a caller expects the
    // banner on connect, and LinBPQ's operator is one (ukza-7fy.14).
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &pair.sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "ukza answering LinBPQ"));

    // LinBPQ's operator calls it from the node prompt.
    let mut node = Node::login(pair.telnet);
    node.say("C 1 N7LEM");
    let heard = node.wait_for("ukza answering LinBPQ", Duration::from_secs(30));
    assert!(
        heard.contains("Connected to N7LEM"),
        "LinBPQ did not report the link:\n{heard}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        heard.contains("ukza answering LinBPQ"),
        "the listener's answer did not reach LinBPQ:\n{heard}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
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
    // read the other's: ukza every second, LinBPQ every minute.
    let mut node = Node::login(pair.telnet);
    let deadline = Instant::now() + Duration::from_secs(180);
    let heard = loop {
        let heard = node.ask("NODES", Duration::from_secs(2));
        if heard.contains("NODEA") || heard.contains("N7LEM") {
            break heard;
        }
        assert!(
            Instant::now() < deadline,
            "LinBPQ never learned ukza's node: {heard}\nlinbpq:\n{}\nukza:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("ukza.log"))
        );
    };
    assert!(
        heard.contains("NODEA"),
        "LinBPQ learned the station but not its alias: {heard}"
    );

    // ukza is given the route to LinBPQ rather than waiting on its
    // NODES broadcasts, which come once a minute at the shortest BPQ
    // allows; that it reads them is worth its own test.  What matters
    // here is that a circuit crosses.
    runtime.block_on(async {
        let mut client = support::client_at(&pair.sessions).await;
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let routes = client
                .routes(usession::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            if routes
                .destinations
                .iter()
                .any(|d| d.station == Some(station("G8BPQ-3")))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "ukza never learned LinBPQ's node: {routes:?}\nlinbpq:\n{}\nukza:\n{}",
                tail(&pair.dir.join("linbpq.log")),
                tail(&pair.dir.join("ukza.log"))
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });

    // A NET/ROM circuit from ukza to LinBPQ's node, which greets it
    // and answers what is asked down it.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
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
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to G8BPQ-3") && stderr.contains("over PROTOCOL_NETROM"),
        "no NET/ROM circuit to LinBPQ:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        stdout.contains("LinBPQ node here"),
        "LinBPQ's greeting did not come down the circuit:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        stdout.contains("AXIP"),
        "LinBPQ did not answer the command down the circuit:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
}

/// Two ukza either side of LinBPQ, which repeats for them.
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
    let [
        bpq_udp,
        telnet,
        a_udp,
        a_modem,
        a_sessions,
        b_udp,
        b_modem,
        b_sessions,
    ] = free_ports::<8>();
    let mut children = Vec::new();

    let cfg = bpq_config(
        digi,
        "BPQNOD",
        &[("N7LEM", a_udp), ("VK2DOT", b_udp)],
        bpq_udp,
        telnet,
        true,
    );
    write_file(&dir, "bpq32.cfg", &cfg);
    let at = dir.to_str().unwrap();
    children.push(spawn(
        &bin.join("linbpq"),
        &["-c", at, "-l", at, "-d", at],
        &dir.join("linbpq.log"),
    ));
    wait_for_port("linbpq", telnet, Duration::from_secs(20));

    for (call, udp, modem, sessions, name) in [
        ("N7LEM", a_udp, a_modem, a_sessions, "a"),
        ("VK2DOT", b_udp, b_modem, b_sessions, "b"),
    ] {
        children.push(spawn(
            Path::new(env!("CARGO_BIN_EXE_axudp")),
            &[
                "--listen",
                &format!("127.0.0.1:{modem}"),
                "--bind",
                &format!("127.0.0.1:{udp}"),
                "--peer",
                &format!("2m=127.0.0.1:{bpq_udp}"),
            ],
            &dir.join(format!("axudp-{name}.log")),
        ));
        wait_for_port("axudp", modem, Duration::from_secs(10));
        let config = write_file(
            &dir,
            &format!("{name}.kdl"),
            &ukza_config(
                &format!("http://127.0.0.1:{modem}"),
                sessions,
                call,
                if name == "b" { netrom_answerer } else { None },
            ),
        );
        children.push(spawn(
            Path::new(env!("CARGO_BIN_EXE_ukza")),
            &[config.to_str().unwrap()],
            &dir.join(format!("ukza-{name}.log")),
        ));
        wait_for_port("ukza", sessions, Duration::from_secs(20));
    }

    Trio {
        dir,
        caller: format!("http://127.0.0.1:{a_sessions}"),
        answerer: format!("http://127.0.0.1:{b_sessions}"),
        _children: children,
    }
}

/// LinBPQ digipeats here because AXIP resolves each destination
/// callsign to its own peer, so one port of its reaches both
/// stations.  ukza between two of them is the other way round: two
/// ports, each with the other named as where a repeat goes.
#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_linbpq_digipeats_reaches_a_node_behind_it() {
    // The same geometry as the digipeat above, with the station behind
    // the digipeater a NET/ROM node, which every LinBPQ test but this
    // one has switched off.  It is a different path through ukza: a
    // link dialled to the callsign a node answers on is admitted for
    // the layer above the link rather than offered a session at once,
    // since that is how a neighbor's link arrives, and it is the
    // caller's first text frame that finds the listener.  Digipeated,
    // that path was never put to a real repeater.
    let bin = linbpq_bin();
    let trio = trio_with(&bin, "G8BPQ-4", Some("G8BPQ-4"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &trio.answerer,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("VK2DOT")),
            ports: std::vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "the node behind the digi"));

    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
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
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let logs = || {
        format!(
            "linbpq:\n{}\nA:\n{}\nB:\n{}",
            tail(&trio.dir.join("linbpq.log")),
            tail(&trio.dir.join("ukza-a.log")),
            tail(&trio.dir.join("ukza-b.log"))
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
fn a_netrom_circuit_from_linbpq_reaches_a_listener_on_ukza() {
    // The other way about from the circuit ukza places: LinBPQ's
    // operator types the connect, its node is the one that asks, and
    // what answers is a listener on ukza that never heard of LinBPQ
    // until the circuit arrived.
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-3", Some("G8BPQ-3"));

    // ukza listens over NET/ROM for its own node and greets whoever
    // calls, and says so in its broadcasts.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.sessions, netrom_listen("N7LEM", "NODEA")));
    let server = runtime.spawn(serve_netrom(
        listener,
        "hello from N7LEM",
        "hello from the caller",
        "udp",
        "VK3XX-1",
    ));

    // LinBPQ must learn ukza's node before it can be asked for it.
    let mut node = Node::login(pair.telnet);
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let heard = node.ask("NODES", Duration::from_secs(2));
        if heard.contains("NODEA") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "LinBPQ never learned ukza's node: {heard}\nlinbpq:\n{}\nukza:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("ukza.log"))
        );
    }

    // The operator connects to the alias, and the greeting comes back
    // up the circuit to the telnet session.
    let answer = node.ask("C NODEA", Duration::from_secs(30));
    assert!(
        answer.contains("Connected to NODEA:N7LEM"),
        "LinBPQ did not place the circuit: {answer}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        answer.contains("hello from N7LEM"),
        "the listener's greeting did not come up the circuit: {answer}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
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
    let listener = runtime.block_on(listening(
        &trio.answerer,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("VK2DOT")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT behind the digi"));

    // The caller names LinBPQ as the digipeater, and speaks first so
    // that a session is offered on the other side (ukza-7fy.14).
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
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
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let logs = || {
        format!(
            "linbpq:\n{}\nA:\n{}\nB:\n{}",
            tail(&trio.dir.join("linbpq.log")),
            tail(&trio.dir.join("ukza-a.log")),
            tail(&trio.dir.join("ukza-b.log"))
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
    // L4Code.c:466).  ukza does not speak it -- a service here is
    // addressed by the callsign it answers at -- but it does name it,
    // so the sysop sees who asked and for what rather than nothing
    // (usrv-vpx.5).
    let bin = linbpq_bin();
    let pair = pair(&bin, "N7LEM", "G8BPQ-3", Some("G8BPQ-3"));

    // A listener is up at ukza's node, so a request that did reach the
    // router would be answered rather than refused for want of one.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&pair.sessions, netrom_listen("N7LEM", "NODEA")));
    let _server = runtime.spawn(serve_netrom(
        listener,
        "hello from N7LEM",
        "hello from the caller",
        "udp",
        "VK3XX-1",
    ));

    // LinBPQ must learn ukza's node before it can be asked for it.
    let mut node = Node::login(pair.telnet);
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let heard = node.ask("NODES", Duration::from_secs(2));
        if heard.contains("NODEA") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "LinBPQ never learned ukza's node: {heard}\nlinbpq:\n{}\nukza:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("ukza.log"))
        );
    }

    let answer = node.ask("C NTTY@NODEA", Duration::from_secs(60));
    assert!(
        !answer.contains("not found"),
        "LinBPQ did not know the node to ask, so nothing was sent: {answer}\nlinbpq:\n{}",
        tail(&pair.dir.join("linbpq.log"))
    );
    assert!(
        !answer.contains("Connected to"),
        "a service asked for by number must not get a session: {answer}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );

    // What the sysop sees: who asked, on which port, and for which
    // service.  NTTY is 87 (Cmd.c:244, after NOS's IPPORT_TTYLINK).
    let log = plain(&std::fs::read_to_string(pair.dir.join("ukza.log")).unwrap());
    assert!(
        log.contains("a neighbor asked for a NET/ROM service by number"),
        "ukza dropped the request without saying why:\nukza:\n{}",
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        log.contains("service=87"),
        "the refusal did not name the service asked for:\nukza:\n{}",
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        log.contains("from=G8BPQ-3"),
        "the refusal did not name who asked:\nukza:\n{}",
        tail(&pair.dir.join("ukza.log"))
    );
}
