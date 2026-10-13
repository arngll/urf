// SPDX-License-Identifier: ISC

//! Interop against JNOS2, KA9Q NOS's descendant, with VE4KLM's AX.25
//! 2.2 work of 2026 in it.
//!
//! JNOS2's network interfaces reach only its own TCP/IP stack, so on a
//! host without a tun device a serial port is its one way out: it
//! attaches a pseudo-terminal as a KISS TNC, whose master
//! [`SerialLine`] joins to `axudp`'s KISS channel over TCP, and packetd
//! is on the other side of that.  JNOS2 is driven through its mailbox,
//! which answers a call and whose `C` command places one, as an
//! operator on the air would drive it; it has no console here.
//!
//! JNOS2 is not in this repository.  JNOS2_BIN names a built `jnos`,
//! as LINBPQ_BIN names LinBPQ's directory, and `tools/interop.sh`
//! builds one as the design document says.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::path::PathBuf;
use std::time::Duration;

use protocol::ax25::{CommandResponse, Frame};
use urf_protocol::ax25::{ControlField, Modulus, UnnumberedKind};

mod support;
use support::{
    Address, Packetd, SerialLine, Station, bins, free_ports, listening, log_dir, netrom_listen,
    parsed, spawn, station, tail, until, until_async, wait_for_port, watch, write_file,
};

/// JNOS2's callsign, and so its NET/ROM node's.
const JNOS2: &str = "VE4JN";

/// Where a built JNOS2 is.  Unset or wrong is a failure, not a reason
/// to pass quietly: these tests are `#[ignore]`d, so reaching here
/// means somebody asked for them (usrv-861).
fn jnos2_bin() -> PathBuf {
    let bin = PathBuf::from(
        std::env::var_os("JNOS2_BIN")
            .unwrap_or_else(|| panic!("JNOS2_BIN is not set; run these through tools/interop.sh")),
    );
    assert!(
        bin.is_file(),
        "JNOS2_BIN={} is no built jnos; run tools/interop.sh",
        bin.display()
    );
    bin
}

/// JNOS2 and packetd stations, each on a KISS link of its own to one of
/// JNOS2's serial ports, `kiss0` on.
struct Net {
    dir: support::LogDir,
    /// Each station's session interface, in the order they were named.
    sessions: Vec<String>,
    /// The serial lines and the short root JNOS2 runs from, held for
    /// as long as it runs.
    _lines: Vec<SerialLine>,
    _root: tempfile::TempDir,
    _children: Vec<support::ChildGuard>,
}

impl Net {
    /// The last of each log, for a failure to show.
    fn logs(&self) -> String {
        let jnos: String = std::fs::read_dir(self.dir.join("jnos/logs"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|log| std::fs::read_to_string(log.path()).unwrap_or_default())
            .collect();
        let ours: String = std::fs::read_dir(&*self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|e| e == "log"))
            .map(|log| format!("{}:\n{}\n", log.file_name().display(), tail(&log.path())))
            .collect();
        format!("jnos logs:\n{jnos}\n{ours}")
    }
}

/// JNOS2's `autoexec.nos` for a TNC at each of `devices`, with its
/// NET/ROM node up when `netrom` says.
///
/// A link is v2.0's as JNOS2 runs one, 256 octets and seven frames
/// out.  Its `ax25 window` is what it receives before RNR, and the
/// default of 2048 is what its XID would send as PI 6.
fn autoexec(devices: &[String], netrom: bool) -> String {
    let ports: String = devices
        .iter()
        .enumerate()
        .map(|(n, device)| {
            format!(
                "attach asy {device} - ax25 kiss{n} 4096 1024 9600\nifconfig kiss{n} ax25 paclen 256\nifconfig kiss{n} ax25 maxframe 7\n"
            )
        })
        .collect();
    let netrom = if netrom {
        let interfaces: String = (0..devices.len())
            .map(|n| format!("netrom interface kiss{n} 192\n"))
            .collect();
        format!(
            "attach netrom\nnetrom alias JNODE\n{interfaces}netrom nodetimer 5\nnetrom minquality 10\nstart netrom\n"
        )
    } else {
        String::new()
    };
    format!(
        "hostname jnos2.test\nip address 44.128.0.1\nax25 mycall {JNOS2}\n{ports}{netrom}log on\nstart ax25\n"
    )
}

/// Who may do what at JNOS2's mailbox: anyone may use its gateway.
/// An AX.25 caller's rights are read from `varaperm` rather than
/// `ax25perm`, since its mailbox falls from the AX.25 case into the
/// VARA one (mailbox.c), so both say the same.
const FTPUSERS: &str = "ax25perm * / 0x3f\nvaraperm * / 0x3f\nnrperm * / 0x3f\n";

/// JNOS2 and one packetd, N7LEM.
fn pair(netrom: bool) -> Net {
    net(&["N7LEM"], netrom)
}

/// JNOS2 and a packetd for each of `callsigns`, on its ports in order,
/// each told JNOS2's node as its NET/ROM neighbor when `netrom` says.
fn net(callsigns: &[&str], netrom: bool) -> Net {
    let bin = jnos2_bin();
    let dir = log_dir();
    let bins = bins();
    let mut children = Vec::new();
    let mut lines = Vec::new();
    let mut modems = Vec::new();
    for call in callsigns {
        let [kiss, modem] = free_ports::<2>();
        children.push(spawn(
            &bins.bin("axudp"),
            &[
                "--listen",
                &format!("127.0.0.1:{modem}"),
                "--kiss-listen",
                &format!("link=127.0.0.1:{kiss}"),
            ],
            &dir.join(format!("axudp-{call}.log")),
        ));
        wait_for_port("axudp", modem, Duration::from_secs(10));
        lines.push(SerialLine::to_port(kiss, Duration::from_secs(10)));
        modems.push(modem);
    }

    // JNOS2 names a serial device from /dev, and overruns a 128-octet
    // buffer building its log's path from a root much longer than 100
    // (main.c, nos_logfile), so it runs from a short link to its
    // directory.
    let jnos = dir.join("jnos");
    std::fs::create_dir_all(&jnos).unwrap();
    let devices: Vec<String> = lines
        .iter()
        .map(|line| {
            line.slave()
                .strip_prefix("/dev/")
                .unwrap()
                .display()
                .to_string()
        })
        .collect();
    write_file(&jnos, "autoexec.nos", &autoexec(&devices, netrom));
    write_file(&jnos, "ftpusers", FTPUSERS);
    let root = tempfile::Builder::new()
        .prefix("jnos2-")
        .tempdir_in("/tmp")
        .unwrap();
    let at = root.path().join("r");
    std::os::unix::fs::symlink(&jnos, &at).unwrap();
    children.push(spawn(
        &bin,
        &["-d", at.to_str().unwrap()],
        &dir.join("jnos.log"),
    ));

    let mut sessions = Vec::new();
    for (call, modem) in callsigns.iter().zip(modems) {
        let station = Station::new(
            call,
            &Address::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], modem))),
        )
        .port("kiss", "link");
        let station = if netrom {
            station.block(&format!(
                "netrom {{\n    quality 200\n    broadcast-interval 1\n    ttl 7\n    min-quality 10\n    max-destinations 200\n    obsolescence-init 6\n    window-size 4\n    route \"{JNOS2}\" port=\"kiss\" quality=200\n}}\n"
            ))
        } else {
            station
        };
        let packetd = Packetd::start(&bins, &dir, &format!("packetd-{call}"), &station);
        sessions.push(packetd.sessions.url());
        children.push(packetd.child);
    }
    Net {
        dir,
        sessions,
        _lines: lines,
        _root: root,
        _children: children,
    }
}
/// An AX.25 call placed through the session interface and held, for a
/// conversation of more than one line.
struct Dialed {
    circuit: tonic::Streaming<packet_api::FromEngine>,
    to_engine: tokio::sync::mpsc::Sender<packet_api::Outbound>,
    heard: String,
}

impl Dialed {
    /// Call `dst` from `src` on the port, and wait for the link.
    async fn to(sessions: &str, dst: &str, src: &str) -> Self {
        let mut client = support::client_at(sessions).await;
        let (to_engine, from_us) = tokio::sync::mpsc::channel(8);
        to_engine
            .send(packet_api::Outbound {
                message: Some(packet_api::outbound::Message::Endpoint(
                    packet_api::Endpoint {
                        endpoint: Some(packet_api::endpoint::Endpoint::Ax25(
                            packet_api::Ax25Endpoint {
                                dst: Some(station(dst)),
                                src: Some(station(src)),
                                via: vec![],
                                port: Some("kiss".into()),
                                paclen: None,
                                report_outstanding: false,
                            },
                        )),
                    },
                )),
            })
            .await
            .unwrap();
        let mut circuit = client
            .dial(tokio_stream::wrappers::ReceiverStream::new(from_us))
            .await
            .unwrap()
            .into_inner();
        let first = circuit.message().await.unwrap().expect("Established");
        assert!(
            matches!(
                first.message,
                Some(packet_api::from_engine::Message::Established(_))
            ),
            "the call to {dst} did not come up: {:?}",
            first.message
        );
        Self {
            circuit,
            to_engine,
            heard: String::new(),
        }
    }

    /// A line, as an operator types it.
    async fn say(&self, line: &str) {
        self.to_engine
            .send(packet_api::Outbound {
                message: Some(packet_api::outbound::Message::Data(
                    format!("{line}\r").into_bytes(),
                )),
            })
            .await
            .unwrap();
    }

    /// What arrives until `needle` does, or why it did not.
    async fn hear(&mut self, needle: &str, within: Duration) -> Result<String, String> {
        let deadline = tokio::time::Instant::now() + within;
        while !self.heard.contains(needle) {
            match tokio::time::timeout_at(deadline, self.circuit.message()).await {
                Ok(Ok(Some(msg))) => {
                    if let Some(packet_api::from_engine::Message::Data(data)) = msg.message {
                        self.heard.push_str(&String::from_utf8_lossy(&data));
                    }
                }
                other => return Err(format!("{other:?} before {needle:?}: {}", self.heard)),
            }
        }
        Ok(std::mem::take(&mut self.heard))
    }
}

/// Answer the first link `listening` takes with `greeting`, read until
/// `hears` and a return have come, then hang up and wait for the link
/// to go, and say what came.  Hanging up first, before the far end
/// does, keeps the two ends' DISCs from crossing.
async fn say_then_hear(listening: support::Listening, greeting: String, hears: String) -> String {
    let mut taken = listening.accept().await;
    taken
        .to_engine
        .send(packet_api::Inbound {
            message: Some(packet_api::inbound::Message::Data(greeting.into_bytes())),
        })
        .await
        .unwrap();
    let wanted = format!("{hears}\r");
    let mut heard = Vec::new();
    while let Some(Ok(msg)) = tokio_stream::StreamExt::next(&mut taken.circuit).await {
        if let Some(packet_api::from_engine::Message::Data(data)) = msg.message {
            heard.extend(data);
            if heard.ends_with(wanted.as_bytes()) {
                break;
            }
        }
    }
    drop(taken.to_engine);
    while let Some(Ok(_)) = tokio_stream::StreamExt::next(&mut taken.circuit).await {}
    String::from_utf8_lossy(&heard).into_owned()
}

/// Every frame the monitor reports until it has been quiet for two
/// seconds, parsed at `modulus`, the link's.
fn drain(
    runtime: &tokio::runtime::Runtime,
    frames: &mut tokio::sync::mpsc::Receiver<packet_api::MonitoredFrame>,
    modulus: Modulus,
) -> Vec<Frame> {
    let mut seen = Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            seen.push(frame);
        }
    });
    parsed(&seen, modulus)
}

/// Whether `frame` went from `src` to `dst`.
fn from_to(frame: &Frame, src: &str, dst: &str) -> bool {
    frame.src_id().to_string() == src && frame.dst_id().to_string() == dst
}

/// The unnumbered frames of the link between `a` and `b`, both ways,
/// in order, each with whether it was a command.
fn link_unnumbered(frames: &[Frame], a: &str, b: &str) -> Vec<(UnnumberedKind, bool)> {
    frames
        .iter()
        .filter(|f| from_to(f, a, b) || from_to(f, b, a))
        .filter_map(|f| match f.control() {
            ControlField::U { kind, .. } => {
                Some((kind, f.command_response() == CommandResponse::Command))
            }
            _ => None,
        })
        .collect()
}

/// The length of each I field `src` sent `dst`, in order.
fn i_fields(frames: &[Frame], src: &str, dst: &str) -> Vec<usize> {
    frames
        .iter()
        .filter(|f| from_to(f, src, dst) && matches!(f.control(), ControlField::I { .. }))
        .map(|f| f.info().len())
        .collect()
}

/// Twenty numbered lines of 33 octets, 660 in all: two I fields of our
/// 256 and a third of 148.
fn greeting() -> String {
    (0..20)
        .map(|n| format!("greeting {n:02} {}\r", "=".repeat(20)))
        .collect()
}

/// One line of 600 octets, 601 with its return: two I fields of 256
/// and a third of 89.
fn long_line() -> String {
    (0..20)
        .map(|n| format!("{n:02}{}", "-".repeat(28)))
        .collect()
}

/// What JNOS2's mailbox says to a caller it has not met, down to its
/// prompt.
fn mailbox_banner(area: &str) -> String {
    format!(
        "[JNOS-2.0q.1-B1FHIM$]\r\rYou have 0 messages.\r\r\u{7}Please type 'REGISTER' at the > prompt.\r{}",
        mailbox_prompt(area)
    )
}

/// JNOS2's mailbox prompt, which an empty line draws again.
fn mailbox_prompt(area: &str) -> String {
    format!(
        "Area: {area} Current msg# 0.\r?,A,B,C,CONV,D,E,F,H,I,IH,IP,J,K,L,M,N,NR,O,P,PI,R,S,T,U,V,W,X,Z >\r"
    )
}

/// A call from packetd to JNOS2's mailbox.
///
/// JNOS2 answers XID only on a link it already has (lapb.c, the
/// LAPB_CONNECTED case); to a station it has none with, an XID is one
/// more frame with P set, and that draws DM.  A DM says the station
/// has no link, not that it has no v2.2, so the call goes on with a
/// tentative SABME, which JNOS2 takes, and the link is up at modulo
/// 128 (ukza-831.105).
#[test]
#[ignore = "stands a real JNOS2 up: tools/interop.sh"]
fn a_call_from_packetd_has_its_xid_refused_with_dm_and_comes_up_at_v2_2_with_sabme() {
    let pair = pair(false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut frames = runtime.block_on(watch(&pair.sessions[0]));

    let heard = runtime.block_on(async {
        let mut caller = Dialed::to(&pair.sessions[0], JNOS2, "N7LEM").await;
        // Its mailbox waits for the caller to speak first.
        caller.say("").await;
        caller.hear(">\r", Duration::from_secs(20)).await
    });
    assert_eq!(
        heard.as_deref(),
        Ok(mailbox_banner("n7lem").as_str()),
        "{}",
        pair.logs()
    );

    let seen = drain(&runtime, &mut frames, Modulus::Mod128);
    assert_eq!(
        link_unnumbered(&seen, "N7LEM", JNOS2),
        vec![
            (UnnumberedKind::Xid, true),
            (UnnumberedKind::Dm, false),
            (UnnumberedKind::Sabme, true),
            (UnnumberedKind::Ua, false),
            (UnnumberedKind::Disc, true),
            (UnnumberedKind::Ua, false),
        ],
        "XID, DM, SABME, UA is what JNOS2 gives, and UA to the caller's DISC\n{}",
        pair.logs()
    );
    assert_eq!(
        (
            i_fields(&seen, "N7LEM", JNOS2),
            i_fields(&seen, JNOS2, "N7LEM")
        ),
        (vec![1], vec![mailbox_banner("n7lem").len()]),
        "the caller's return one way and the mailbox's banner the other"
    );
}

/// JNOS2 calls packetd, placed by its mailbox's gateway for a caller of
/// its own, and data crosses both ways at our N1.
///
/// JNOS2 places a call as v2.0 does, SABM with no XID before it
/// (lapb.c, est_link), and packetd, called, sends none either.  The
/// gateway joins the caller's link, N7LEM-2 to JNOS2, to the one it
/// places, which goes out from the caller's callsign with its SSID
/// inverted, N7LEM-13, to the listener at N7LEM.  What the listener
/// says crosses both links to the caller, and what the caller says
/// crosses both to the listener, each whole and in order.
#[test]
#[ignore = "stands a real JNOS2 up: tools/interop.sh"]
fn a_call_from_jnos2_comes_up_at_v2_0_and_data_crosses_both_ways() {
    let pair = pair(false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &pair.sessions[0],
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_then_hear(listener, greeting(), long_line()));
    let mut frames = runtime.block_on(watch(&pair.sessions[0]));

    let (at_caller, at_listener) = runtime
        .block_on(async {
            let mut caller = Dialed::to(&pair.sessions[0], JNOS2, "N7LEM-2").await;
            caller.say("").await;
            caller.hear(">\r", Duration::from_secs(20)).await?;
            caller.say("C kiss0 N7LEM").await;
            let heard = caller.hear("greeting 19", Duration::from_secs(30)).await?;
            caller.say(&long_line()).await;
            // The caller stays on until the listener has its line: a
            // caller gone at once takes the link down under it.
            let at_listener = tokio::time::timeout(Duration::from_secs(30), server)
                .await
                .map_err(|_| "the caller's line never reached the listener".to_owned())?
                .unwrap();
            Ok::<_, String>((heard, at_listener))
        })
        .unwrap_or_else(|why| panic!("{why}\n{}", pair.logs()));
    assert_eq!(
        at_caller,
        format!(
            "Trying...  The escape character is: CTRL-T\r*** connected to N7LEM\r{}",
            greeting()
        ),
        "{}",
        pair.logs()
    );
    assert_eq!(at_listener, format!("{}\r", long_line()), "{}", pair.logs());

    let seen = drain(&runtime, &mut frames, Modulus::Mod8);
    assert_eq!(
        link_unnumbered(&seen, "N7LEM-13", "N7LEM"),
        [
            (UnnumberedKind::Sabm, true),
            (UnnumberedKind::Ua, false),
            (UnnumberedKind::Disc, true),
            (UnnumberedKind::Ua, false),
        ],
        "SABM, UA and no XID is how JNOS2 calls\n{}",
        pair.logs()
    );
    assert_eq!(
        (
            i_fields(&seen, "N7LEM", "N7LEM-13"),
            i_fields(&seen, "N7LEM-13", "N7LEM")
        ),
        (vec![256, 256, 148], vec![256, 256, 89]),
        "each way on JNOS2's link, full I fields and the rest"
    );
}

/// Our frames to JNOS2 are our N1 however much it says it takes.
///
/// JNOS2 would say 2048 octets as its PI 6, its receive buffer, but it
/// says it only in answer to an XID on a link it already has, which
/// packetd never sends; `xid/tests.rs` holds what packetd makes of it if it
/// ever did, min(ours, 2048).  Either way N1 settles at packetd's own
/// 256.  The caller's link to JNOS2 is at modulo 128, JNOS2 having
/// taken our tentative SABME, so the long line goes as segments
/// (6.6), each with its segment header, two octets on the first and
/// one on each after: two I fields of 256 and one of 93, 601 octets
/// and four of headers, and nothing longer.
#[test]
#[ignore = "stands a real JNOS2 up: tools/interop.sh"]
fn jnos2s_receive_buffer_does_not_raise_our_n1() {
    let pair = pair(false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &pair.sessions[0],
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_then_hear(listener, "ready\r".into(), long_line()));
    let mut frames = runtime.block_on(watch(&pair.sessions[0]));

    runtime
        .block_on(async {
            let mut caller = Dialed::to(&pair.sessions[0], JNOS2, "N7LEM-2").await;
            caller.say("").await;
            caller.hear(">\r", Duration::from_secs(20)).await?;
            caller.say("C kiss0 N7LEM").await;
            caller.hear("ready\r", Duration::from_secs(30)).await?;
            caller.say(&long_line()).await;
            tokio::time::timeout(Duration::from_secs(30), server)
                .await
                .map_err(|_| "the caller's line never reached the listener".to_owned())?
                .unwrap();
            Ok::<_, String>(())
        })
        .unwrap_or_else(|why| panic!("{why}\n{}", pair.logs()));

    let seen = drain(&runtime, &mut frames, Modulus::Mod128);
    assert_eq!(
        i_fields(&seen, "N7LEM-2", JNOS2),
        vec![1, 14, 256, 256, 93],
        "the return, the gateway command, then the line in segments at our N1\n{}",
        pair.logs()
    );
}

/// A NET/ROM circuit from packetd to JNOS2's node, answered by its
/// mailbox.
///
/// packetd is told the route to JNOS2's node; JNOS2 learns packetd's from its
/// NODES broadcasts, every second, and until it has, the circuit it
/// would answer cannot be routed back and the call is tried again.
///
/// Over NET/ROM its mailbox greets a circuit at once, where over AX.25
/// it waits to be spoken to, so the caller's empty line draws the
/// prompt a second time.
#[test]
#[ignore = "stands a real JNOS2 up: tools/interop.sh"]
fn a_netrom_circuit_to_jnos2s_node_reaches_its_mailbox() {
    let pair = pair(true);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _named = runtime.block_on(listening(
        &pair.sessions[0],
        netrom_listen("N7LEM", "NODEA"),
    ));
    runtime.block_on(routed(&pair.sessions[0], JNOS2));

    let heard = until(
        Duration::from_secs(120),
        |heard| format!("no NET/ROM circuit to JNOS2: {heard}\n{}", pair.logs()),
        || {
            let (_, stdout, stderr) = bins().place_call(&[
                JNOS2,
                "--from",
                "N7LEM",
                "--protocol",
                "netrom",
                "--sessions",
                &pair.sessions[0],
                "--send",
                "",
                "--seconds",
                "10",
            ]);
            (stderr.contains("over PROTOCOL_NETROM") && stdout.contains(">\r"))
                .then(|| stdout.clone())
                .ok_or(format!("stdout: {stdout}\nstderr: {stderr}"))
        },
    );
    assert_eq!(
        heard,
        mailbox_banner("n7lem") + &mailbox_prompt("n7lem"),
        "{}",
        pair.logs()
    );
}

/// Wait until the station at `sessions` has a route to `node`.
async fn routed(sessions: &str, node: &str) {
    let mut client = support::client_at(sessions).await;
    until_async(
        Duration::from_secs(120),
        |routes| format!("no route to {node}: {routes:?}"),
        async || {
            let routes = client
                .routes(packet_api::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            routes
                .destinations
                .iter()
                .any(|d| d.station == Some(station(node)))
                .then_some(())
                .ok_or(routes)
        },
    )
    .await;
}

/// A NET/ROM circuit through JNOS2's node, from one packetd to another.
///
/// Each packetd is on a serial port of its own, so neither hears the
/// other, and each is told only JNOS2's node as its neighbor.  JNOS2
/// learns both from their NODES broadcasts and says each to the other
/// in its own, every five seconds, and the circuit N7LEM places to
/// VK2DOT's node crosses JNOS2, which routes it as any node between
/// two others does.  The listener's greeting comes back, and the
/// caller's line reaches the listener.
#[test]
#[ignore = "stands a real JNOS2 up: tools/interop.sh"]
fn a_netrom_circuit_crosses_jnos2s_node_between_two_packetd() {
    let net = net(&["N7LEM", "VK2DOT"], true);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _named = runtime.block_on(listening(&net.sessions[0], netrom_listen("N7LEM", "NODEA")));
    let listener = runtime.block_on(listening(
        &net.sessions[1],
        netrom_listen("VK2DOT", "NODEB"),
    ));
    let server = runtime.spawn(support::serve_netrom(
        listener,
        "VK2DOT behind JNOS2",
        "hello through JNOS2",
        "kiss",
        "N7LEM",
    ));
    runtime.block_on(routed(&net.sessions[0], "VK2DOT"));

    let (_, stdout, stderr) = bins().place_call(&[
        "VK2DOT",
        "--from",
        "N7LEM",
        "--protocol",
        "netrom",
        "--sessions",
        &net.sessions[0],
        "--send",
        "hello through JNOS2",
        "--seconds",
        "20",
    ]);
    assert!(
        stderr.contains("connected to VK2DOT") && stderr.contains("over PROTOCOL_NETROM"),
        "no NET/ROM circuit through JNOS2:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        net.logs()
    );
    assert_eq!(stdout, "VK2DOT behind JNOS2\r", "{}", net.logs());
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener hears the caller and the circuit ends")
            .unwrap();
    });
}
