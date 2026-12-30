// SPDX-License-Identifier: ISC

use super::*;
use crate::test_util::{
    FIVE_MINUTES, config_with_every_network, flexnet_destinations, state_limited_to, test_state,
    within_an_hour,
};
use bytes::Bytes;
use urf::packet::Handle;
use urf::packet::calls::Figures;
use urf::packet::double::example::{
    ax25_established, netrom_established, node_identity, rose_established,
};
use urf::packet::double::{Double, Recorder, channel};
use urf::packet::wire::Bounded;
use urf::station::wire::{Identity, Routes};
use urf_term::Typed;
use userd_client::auth::Role;

fn id(s: &str) -> station::Id {
    s.parse().unwrap()
}

#[tokio::test]
async fn prompt_format() {
    let session = State::new(
        id("N7LEM"),
        Proven::Callsign(Role::Sysop.into()),
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    assert_eq!(session.prompt(), "N7LEM > ");
}

#[tokio::test]
async fn idle_timeout_fresh() {
    let session = State::new(
        id("N7LEM"),
        Proven::Callsign(Role::Sysop.into()),
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    assert!(!session.idle_timeout());
}

#[tokio::test(start_paused = true)]
async fn a_session_goes_idle_at_its_limit_and_activity_starts_the_count_again() {
    let mut session = State::new(
        id("N7LEM"),
        Proven::Callsign(Role::Sysop.into()),
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    session.idle_limit = IdleLimit::After(Duration::from_secs(10));
    tokio::time::advance(Duration::from_secs(9)).await;
    assert!(!session.idle_timeout());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(session.idle_timeout());
    session.touch();
    assert!(!session.idle_timeout());
}

#[tokio::test]
async fn touch_resets_activity() {
    let mut session = State::new(
        id("N7LEM"),
        Proven::Callsign(Role::Sysop.into()),
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    session.touch();
    assert!(!session.idle_timeout());
}

#[tokio::test]
async fn apply_listen_mask_sets_field() {
    let mut session = State::new(
        id("N7LEM"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    assert!(session.listen.is_empty());
    let text =
        session.apply_listen(PortSet::default().with(port(1)).unwrap().with(port(3)).unwrap());
    assert_eq!(session.listen.ports().collect::<Vec<_>>(), [port(1), port(3)]);
    assert!(session.listen.contains(port(3)));
    assert!(!session.listen.contains(port(17)), "a set holds ports 1 to 16");
    assert_eq!(PortSet::default().with(port(17)), None);
    assert_eq!(text, "Listen mode ON for port(s): 1, 3\n");
}

#[test]
fn every_set_holds_a_port_from_1_to_16_exactly_when_its_bit_is_set_and_takes_it_by_that_bit() {
    for set in 0..=u16::MAX {
        for n in 1..=16 {
            let bit = 1 << (n - 1);
            assert_eq!(PortSet(set).with(port(n)), Some(PortSet(set | bit)), "{set:#06x} {n}");
            assert_eq!(PortSet(set).contains(port(n)), set & bit != 0, "{set:#06x} {n}");
        }
        assert_eq!(PortSet(set).is_empty(), set == 0, "{set:#06x}");
    }
}

#[test]
fn no_port_past_16_joins_a_set_or_is_in_one() {
    for n in 17..=u16::MAX {
        for set in [0, 0x5a5a, u16::MAX] {
            assert_eq!(PortSet(set).with(port(n)), None, "{set:#06x} {n}");
            assert!(!PortSet(set).contains(port(n)), "{set:#06x} {n}");
        }
    }
}

#[test]
fn a_set_names_its_ports_in_order() {
    assert_eq!(
        PortSet(0b1000_0000_0010_0101).ports().map(port::Num::get).collect::<Vec<_>>(),
        [1, 3, 6, 16]
    );
}

#[tokio::test]
async fn apply_listen_mask_off() {
    let mut session = State::new(
        id("N7LEM"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    session.listen = PortSet::default().with(port(8)).unwrap();
    let text = session.apply_listen(PortSet::default());
    assert!(session.listen.is_empty());
    assert_eq!(text, "Listen mode OFF\n");
}

#[tokio::test]
async fn apply_paclen_sets_field() {
    let mut session = State::new(
        id("N7LEM"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    let text = session.apply_paclen(NonZeroU16::new(236).unwrap());
    assert_eq!(session.paclen, NonZeroU16::new(236));
    assert_eq!(text, "Paclen: 236 (largest frame of calls placed from now on)\n");
}

fn port(n: u16) -> urf::port::Num {
    urf::port::Num::new(n).unwrap()
}

#[tokio::test]
async fn apply_idletime_sets_field() {
    let mut session = test_state();
    let text = session.apply_idletime(IdleTime::After(Duration::from_secs(600)));
    assert_eq!(session.idle_limit, IdleLimit::After(Duration::from_secs(600)));
    assert_eq!(text, "Idle timeout: 600 seconds\n");
}

#[tokio::test]
async fn apply_idletime_zero_goes_back_to_the_stations_limit() {
    let half_an_hour = IdleLimit::After(Duration::from_secs(1800));
    let mut session = state_limited_to(half_an_hour);
    session.apply_idletime(IdleTime::After(Duration::from_secs(500)));
    let text = session.apply_idletime(IdleTime::Station);
    assert_eq!(session.idle_limit, half_an_hour);
    assert_eq!(text, "Idle timeout: default (1800s)\n");
}

#[tokio::test]
async fn apply_idletime_zero_goes_back_to_no_limit_at_a_station_that_has_none() {
    let mut session = state_limited_to(IdleLimit::Never);
    assert_eq!(session.idletime_status(), "Idle timeout: never\n");
    session.apply_idletime(IdleTime::After(Duration::from_secs(500)));
    assert_eq!(session.idletime_status(), "Idle timeout: 500 seconds\n");
    let text = session.apply_idletime(IdleTime::Station);
    assert_eq!(session.idle_limit, IdleLimit::Never);
    assert_eq!(text, "Idle timeout: default (never)\n");
}

#[tokio::test]
async fn apply_idletime_never_leaves_the_session_with_no_limit_until_another_is_set() {
    let mut session = test_state();
    let text = session.apply_idletime(IdleTime::Never);
    assert_eq!(session.idle_limit, IdleLimit::Never);
    assert_eq!(text, "Idle timeout: never\n");
    let text = session.apply_idletime(IdleTime::Station);
    assert_eq!(session.idle_limit, FIVE_MINUTES);
    assert_eq!(text, "Idle timeout: default (300s)\n");
}

#[tokio::test]
async fn defaults_are_zero() {
    let session = State::new(
        id("N7LEM"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    assert!(session.listen.is_empty());
    assert_eq!(session.paclen, None);
    assert_eq!(session.idle_limit, IdleLimit::After(Duration::from_secs(300)));
}

use super::mock_io::MockIo;
use super::mode;
use super::mode::convers::Entry;
use crate::test_util::spawn_station;
use userd_client::sessions::Number;

fn make_session_parts(io: &mut MockIo) -> Session {
    let (mut ts, _cancel) = spawn_station();
    ts.packet = std::sync::Arc::new(urf::packetd::Protocol::none());
    let state = State::new(
        id("VK2DOT"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    Session::new(io.take_tty(), state, ts.maker(), ts.app_modes(), mode::Next::Node)
}

#[tokio::test]
async fn the_modes_of_a_session_start_at_once_while_userd_does_not_answer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd");
    let _silent = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let sessions = Sessions::at(&urf::dial::Address::Unix(path));
    let seat = sessions.seat(Number::new(1).unwrap());
    let mut io = MockIo::with_input(vec!["C G8BPQ", "BYE"]);
    let mut session = make_session_parts(&mut io);
    session.state = State::new(id("VK2DOT"), Proven::Nothing, id("N7LEM"), sessions, FIVE_MINUTES)
        .seated(Some(seat));
    let ended = tokio::time::timeout(Duration::from_secs(4), session.run()).await;
    assert_eq!(ended, Ok(()), "userd has five seconds to answer each request");
    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "Connecting to G8BPQ...\n",
            "Connect failed: no packetd configured\n",
            "N7LEM > ",
            "73 de N7LEM\n"
        ]
    );
}

async fn until_doing(sessions: &Sessions, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let doing = sessions.list().await.unwrap().remove(0).doing;
        if doing.as_deref() == Some(expected) {
            return;
        }
        assert!(Instant::now() < deadline, "{doing:?}, not {expected:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_userd_that_answers_late_ends_with_the_newest_of_what_a_session_did_meanwhile() {
    let (connections, incoming) = tokio::sync::mpsc::channel(2);
    let incoming = tokio_stream::wrappers::ReceiverStream::new(incoming);
    tokio::spawn(userd::test_util::router().serve_with_incoming(incoming));
    let (near, far) = tokio::net::UnixStream::pair().unwrap();
    connections.send(Ok::<_, std::io::Error>(near)).await.unwrap();
    let sessions = Sessions::over(urf::dial::over(far));
    let opened = sessions.open(&crate::test_util::opening("VK2DOT", None)).await.unwrap();

    let (late, far) = tokio::net::UnixStream::pair().unwrap();
    let seat = Sessions::over(urf::dial::over(far)).seat(opened.seat.number());
    let state =
        State::new(id("VK2DOT"), Proven::Nothing, id("N7LEM"), sessions.clone(), FIVE_MINUTES)
            .seated(Some(seat));
    state.doing("node", Lines::Shown);
    late.readable().await.unwrap();
    state.doing("BBS", Lines::Shown);
    state.doing("chat", Lines::Shown);
    connections.send(Ok(late)).await.unwrap();
    until_doing(&sessions, "chat").await;
}

/// A clone of the writer can write to the session while the session is
/// blocked reading, as an offered call has to.
#[tokio::test]
async fn a_writer_clone_reaches_a_session_that_is_blocked_reading() {
    let mut io = MockIo::new();
    let interrupt = io.tty().writer();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();

    let read = tty.read_line();
    tokio::pin!(read);

    // The read is pending: nothing has been typed.
    tokio::select! {
        _ = &mut read => panic!("nothing was typed, so the read cannot be done"),
        () = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
    }

    // The clone writes anyway, as an offered call would.
    interrupt.write_str("*** W1AW wants to talk\n").await.unwrap();
    interrupt.flush().await.unwrap();

    // And the read is still waiting for its line, undisturbed.
    feed.send(bytes::Bytes::from_static(b"yes\r")).await.unwrap();
    assert_eq!(read.await, Ok(Typed::Line(Bytes::from_static(b"yes"))));

    let said = written.lock().unwrap().concat();
    assert_eq!(String::from_utf8_lossy(&said), "*** W1AW wants to talk\n");
}

#[tokio::test]
async fn run_empty_line_shows_prompt() {
    let mut io = MockIo::with_input(vec![""]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(io.take_output().await, ["N7LEM > ", "N7LEM > "]);
}

#[tokio::test]
async fn run_parse_error_shows_error() {
    let mut io = MockIo::with_input(vec!["XYZNOTACMD"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(
        io.take_output().await,
        ["N7LEM > ", "*** Unknown command: XYZNOTACMD\n", "N7LEM > "]
    );
}

#[tokio::test]
async fn run_nodes_command() {
    let mut io = MockIo::with_input(vec!["NODES"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(
        io.take_output().await,
        ["N7LEM > ", "No nodes \u{2014} packetd not attached\n", "N7LEM > "]
    );
}

#[tokio::test]
async fn run_ports_command() {
    let mut io = MockIo::with_input(vec!["PORTS"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(
        io.take_output().await,
        ["N7LEM > ", "No ports \u{2014} packetd not attached\n", "N7LEM > "]
    );
}

#[tokio::test]
async fn run_disconnect_command() {
    let mut io = MockIo::with_input(vec!["BYE"]);
    let mut session = make_session_parts(&mut io);
    session.run().await;
    assert_eq!(io.take_output().await, ["N7LEM > ", "73 de N7LEM\n"]);
}

#[tokio::test]
async fn run_listen_updates_session() {
    let mut io = MockIo::with_input(vec!["LISTEN 1 2"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert!(!session.state.listen.is_empty());
}

#[tokio::test]
async fn run_paclen_updates_session() {
    let mut io = MockIo::with_input(vec!["PACLEN 236"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(session.state.paclen, NonZeroU16::new(236));
}

#[tokio::test]
async fn run_idletime_updates_session() {
    let mut io = MockIo::with_input(vec!["IDLETIME 600"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(session.state.idle_limit, IdleLimit::After(Duration::from_secs(600)));
}

#[tokio::test]
async fn run_multiple_commands() {
    let mut io = MockIo::with_input(vec!["PORTS", "NODES", "BYE"]);
    let mut session = make_session_parts(&mut io);
    session.run().await;
    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "No ports \u{2014} packetd not attached\n",
            "N7LEM > ",
            "No nodes \u{2014} packetd not attached\n",
            "N7LEM > ",
            "73 de N7LEM\n"
        ]
    );
}

use crate::bbs::BbsConfig;
use crate::test_util::{TestStation, config_with_w1aw, spawn_station_with_config};
use messagesd_client::message::Requester;
use urf_mail::message;

fn make_bbs_session(io: &mut MockIo) -> Session {
    let (ts, _cancel) = spawn_station_with_config(config_with_w1aw());
    session_of_w1aw(&ts, io, Protocol::Ax25, Proven::Nothing)
}

fn session_of_w1aw(
    ts: &TestStation,
    io: &mut MockIo,
    protocol: Protocol,
    proven: Proven,
) -> Session {
    let state =
        State::new(id("W1AW"), proven, id("N7LEM"), userd::test_util::sessions(), FIVE_MINUTES)
            .called_over(protocol);
    let services =
        mode::ServiceHandles { bbs_config: Some(BbsConfig::default()), ..Default::default() };
    let app_modes = ts.app_modes_with(&services, Entry::Node);
    Session::new(io.take_tty(), state, ts.maker(), app_modes, mode::Next::Node)
}

#[tokio::test]
async fn bbs_normal_command_after_welcome() {
    // Enter BBS, send a HELP command (not a SID).
    let mut io = MockIo::with_input(vec!["BBS", "H", "B"]);
    let mut session = make_bbs_session(&mut io);
    let () = session.run().await;
    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ".to_owned(),
            format!(
                "[ubb-{}-FHB$]\nWelcome to the BBS, W1AW.\n0 messages, 0 new for you.\n",
                env!("CARGO_PKG_VERSION")
            ),
            "W1AW BBS>\n".to_owned(),
            concat!(
                "BBS:\n",
                "  B[YE]        Disconnect\n",
                "  CH[AT]       Go to chat\n",
                "  EX[IT]       Disconnect\n",
                "  H[ELP]       Show this help\n",
                "  NODE         Return to the node\n",
                "  O[PERATOR]   Ask for a person\n",
                "  QUI[T]       Disconnect\n",
                "  U[SERS]      Active sessions\n",
                "  V[ERSION]    Software version\n",
                "Mail:\n",
                "  AR[EA]       Show or change the current area\n",
                "  COPY         Copy messages to another station\n",
                "  FILE         File messages in an area of yours as well\n",
                "  K[ILL]       Kill messages\n",
                "  LC           List the bulletin categories and the areas you made, with how many messages each has and how many are new\n",
                "  L[IST]       List messages\n",
                "  MARK         Add messages to a sequence of yours, or take them out\n",
                "  MKAREA       Make an area under your own\n",
                "  MOVE         Move messages from one area of yours to another\n",
                "  REPLY        Reply to a message\n",
                "  RMAREA       Remove an area that you made, when it is empty\n",
                "  R[EAD]       Read messages, by number or by the #serial that the beacon gives\n",
                "  S[END]       Send a message: personal to a station, a bulletin to a category, or traffic\n",
                "  UNFILE       Take messages out of an area of yours\n",
                "  UNK[ILL]     Restore killed messages\n",
                "Traffic:\n",
                "  CL[AIM]      Claim radiograms, so that nobody else takes them\n",
                "  DELIV[ERED]  Note that radiograms were delivered, and how\n",
                "  DONE         Mark radiograms done, when they have a disposition\n",
                "  FORW[ARDED]  Note that radiograms were passed on by hand, and to whom\n",
                "  LT           List the radiograms that wait here for a handler\n",
                "  RADIOGRAM    Tag messages as radiograms\n",
                "  REJ[ECTED]   Note that radiograms will not be carried further, and why\n",
                "  REPORT       Count the radiograms of this month, or of the days given\n",
                "  RET[URNED]   Note that radiograms could not be delivered, and why\n",
                "  UNC[LAIM]    Give back radiograms that you claimed\n",
                "  UNRADIOGRAM  Take the tag off messages that are not radiograms\n",
                "Selections:\n",
                "  ALL          Every message you may see\n",
                "  AND          Messages in both selections\n",
                "  AT           Messages for a BBS\n",
                "  BUL[LETINS]  Bulletins, of one category when given\n",
                "  DATE         Today, or so many days from it\n",
                "  FROM         Messages from a station\n",
                "  LAST         The last so many of a selection\n",
                "  MINE         Messages to you\n",
                "  NEW          Messages you have not read\n",
                "  NOT          Messages outside a selection\n",
                "  OLDER        Messages older than so many days\n",
                "  OR           Messages in either selection\n",
                "  PERSONAL     Personal messages\n",
                "  SEQ[UENCE]   Messages in your sequences of one name\n",
                "  SINCE        Messages on or after a date\n",
                "  STATUS       Messages in a status: N unread, Y read, F forwarded, H held, K killed, D done\n",
                "  TO           Messages to a station\n",
                "  TRAFFIC      Traffic\n",
                "  WITHIN       Messages in an area\n",
                "Profile:\n",
                "  HO[MEBBS]    Show or set your home BBS\n",
                "  I[NFO]       Look a station up in the White Pages\n",
                "  N[AME]       Show or set your name\n",
                "  PA[SSWORD]   Set your password\n",
                "  PR[OFILE]    View your profile\n",
                "  Q[TH]        Show or set your QTH\n",
                "  Z[IP]        Show or set your postal code\n",
                "Files:\n",
                "  DD           DIDADIT download\n",
                "  DDU          DIDADIT upload\n",
                "Abbreviations:\n",
                "  ?            help\n",
                "  I@           info /at\n",
                "  IH           info /home\n",
                "  IZ           info /zip\n",
                "  KM           kill [and [mine] [status Y]]\n",
                "  L<           list /from\n",
                "  L>           list /to\n",
                "  L@           list /at\n",
                "  LB           list /bulletin\n",
                "  LD           list [status D]\n",
                "  LF           list [status F]\n",
                "  LH           list [status H]\n",
                "  LK           list [status K]\n",
                "  LL           list /last\n",
                "  LM           list [mine]\n",
                "  LN           list [status N]\n",
                "  LP           list /personal\n",
                "  LR           list /reverse\n",
                "  LY           list [status Y]\n",
                "  RM           read [and [mine] [status N]]\n",
                "  SB           send /bulletin\n",
                "  SC           copy\n",
                "  SP           send /personal\n",
                "  SR           reply\n",
                "  ST           send /traffic\n",
            )
            .to_owned(),
            "W1AW BBS>\n".to_owned(),
            "73 de N7LEM\n".to_owned(),
        ]
    );
}

async fn composing(lines: Vec<&str>) -> (Vec<String>, TestStation) {
    let mut io = MockIo::with_input(lines);
    let (ts, _cancel) = spawn_station();
    let state = State::new(
        id("N7LEM"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    let services =
        mode::ServiceHandles { bbs_config: Some(BbsConfig::default()), ..Default::default() };
    let app_modes = ts.app_modes_with(&services, Entry::Node);
    Session::new(io.take_tty(), state, ts.maker(), app_modes, mode::Next::Bbs).run().await;
    let output = io.take_output().await;
    let composing = output.iter().position(|said| said == "Subject:\n").unwrap();
    (output[composing + 1..].to_vec(), ts)
}

async fn sent(ts: &TestStation) -> (message::Header, Bytes) {
    let sent = urf_mail::message::testing::name("N7LEM/SENT/1");
    let requester = || Requester::User(*id("N7LEM").operator());
    let header = ts.messagesd.messages.get_named(&sent, requester()).await.unwrap();
    let body = ts.messagesd.messages.read_body(sent, requester()).await.unwrap();
    (header, body)
}

#[tokio::test]
async fn a_message_being_composed_keeps_a_line_longer_than_a_command_may_be() {
    let long = "x".repeat(5000);
    let (output, ts) =
        composing(vec!["S VK2DOT", "Hello there", "Line 1", &long, "Line 2", "/EX"]).await;
    assert_eq!(
        output[..2],
        ["Enter message body. /EX to send, /ABORT to cancel.\n", "Message /N7LEM/SENT/1 saved.\n",]
    );
    assert_eq!(sent(&ts).await.1, format!("Line 1\n{long}\nLine 2"));
}

#[tokio::test]
async fn a_message_with_a_line_longer_than_a_body_may_be_is_aborted() {
    let long = "x".repeat(crate::bbs::MAX_BODY_BYTES + 1);
    let (output, ts) = composing(vec!["S VK2DOT", "Hello there", "Line 1", &long]).await;
    assert_eq!(
        output[..3],
        [
            "Enter message body. /EX to send, /ABORT to cancel.\n",
            "Message too large — aborted.\n",
            "N7LEM BBS> ",
        ]
    );
    assert_eq!(ts.messagesd.messages.message_count().await.unwrap(), 0);
}

#[tokio::test]
async fn a_subject_longer_than_a_command_may_be_is_not_taken_and_the_next_one_is() {
    let long = "x".repeat(5000);
    let (output, ts) = composing(vec!["S VK2DOT", &long, "Hello there", "Line 1", "/EX"]).await;
    assert_eq!(
        output[..3],
        [
            "*** That line is too long and was not taken.\n",
            "Enter message body. /EX to send, /ABORT to cancel.\n",
            "Message /N7LEM/SENT/1 saved.\n",
        ]
    );
    let (header, body) = sent(&ts).await;
    assert_eq!((header.subject, body), ("Hello there".into(), Bytes::from_static(b"Line 1")));
}

#[tokio::test]
async fn a_sid_at_the_bbs_enters_the_forwarding_protocol() {
    // A partner announces itself with a SID instead of a command,
    // and the BBS hands the session to the forwarding protocol.
    // The caller proposes first, after our SID and prompt; this
    // one has nothing and says FF, so we say FQ and the session
    // is over.
    let mut io = MockIo::with_input(vec![
        "BBS",
        "[FBB-7.00-FHB$]", // the partner's SID
        "FF\r",            // nothing to propose, as a raw wire line
    ]);
    let mut session = make_bbs_session(&mut io);
    session.run().await;

    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ".to_owned(),
            format!(
                "[ubb-{}-FHB$]\nWelcome to the BBS, W1AW.\n0 messages, 0 new for you.\n",
                env!("CARGO_PKG_VERSION")
            ),
            "W1AW BBS>\n".to_owned(),
            "FQ\r".to_owned(),
        ],
        "our SID, then the prompt, then nothing until the partner's FF, then FQ"
    );
}

fn message_waiting_for_w1aw(ts: &TestStation) -> message::Id {
    let new = message::New {
        dst: message::testing::station("K1ABC", "GB7XYZ"),
        ..message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            "K1ABC",
            "Hello",
            message::testing::NOW,
        )
    };
    let waiting = ts.store.messages.create_message(new, "body").unwrap();
    let w1aw = vec![id("W1AW")];
    ts.store.messages.enqueue_for_remotes(waiting, w1aw, message::testing::NOW).unwrap();
    waiting
}

#[tokio::test]
async fn a_telnet_caller_who_proved_nothing_is_served_as_no_partner_under_a_partners_callsign() {
    let (ts, _cancel) = spawn_station_with_config(config_with_w1aw());
    let waiting = message_waiting_for_w1aw(&ts);
    let mut io = MockIo::with_input(vec!["BBS", "[FBB-7.00-FHB$]", "FF\r"]);
    session_of_w1aw(&ts, &mut io, Protocol::Telnet, Proven::Nothing).run().await;

    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "[ubb-0.1.0-FHB$]\nWelcome to the BBS, W1AW.\n1 message, 0 new for you.\n",
            "W1AW BBS> ",
            "FQ\r",
        ]
    );
    assert_eq!(ts.store.messages.pending_for_remote(&id("W1AW")).unwrap(), [waiting]);
}

#[tokio::test]
async fn a_telnet_caller_who_proved_a_partners_callsign_is_sent_what_waits_for_the_partner() {
    let (ts, _cancel) = spawn_station_with_config(config_with_w1aw());
    message_waiting_for_w1aw(&ts);
    let mut io = MockIo::with_input(vec!["BBS", "[FBB-7.00-FHB$]", "FF\r", "FS -\r"]);
    let proven = Proven::Callsign(Roles::default());
    session_of_w1aw(&ts, &mut io, Protocol::Telnet, proven).run().await;

    assert_eq!(
        io.take_output().await[1..3],
        ["[ubb-0.1.0-FHB$]\nWelcome to the BBS, W1AW.\n1 message, 0 new for you.\n", "W1AW BBS>\n",]
    );
    assert_eq!(
        ts.store.messages.pending_for_remote(&id("W1AW")).unwrap(),
        [],
        "the partner was offered the message and refused it"
    );
}

#[tokio::test]
async fn maint_requires_sysop_auth() {
    // Only the sysop's definitions have MAINT, so for anyone else it is an
    // unknown command.
    let mut io = MockIo::with_input(vec!["MAINT"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(
        io.take_output().await,
        ["N7LEM > ", "*** Unknown command: MAINT\n", "N7LEM > "],
        "a non-sysop session has no MAINT"
    );
}

/// A session survives a gateway connect when there is no packetd.
///
/// The connect is refused before the user's `/B` is read, so the node reads
/// `/B` as a command, and `BYE` then ends the session.
#[tokio::test]
async fn session_survives_gateway_abort() {
    let mut io = MockIo::with_input(vec!["C G8BPQ", "/B", "BYE"]);
    let mut session = make_session_parts(&mut io);
    session.run().await;

    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "Connecting to G8BPQ...\n",
            "Connect failed: no packetd configured\n",
            "N7LEM > ",
            "*** Unknown command: /B\n",
            "N7LEM > ",
            "73 de N7LEM\n"
        ],
        "the session survives the gateway abort and reaches BYE"
    );
}

/// A session survives a failed connect, and runs further commands
/// afterwards.
#[tokio::test]
async fn session_survives_gateway_abort_then_commands() {
    let mut io = MockIo::with_input(vec!["C G8BPQ", "PORTS", "BYE"]);
    let mut session = make_session_parts(&mut io);
    session.run().await;

    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "Connecting to G8BPQ...\n",
            "Connect failed: no packetd configured\n",
            "N7LEM > ",
            "No ports \u{2014} packetd not attached\n",
            "N7LEM > ",
            "73 de N7LEM\n"
        ],
        "the refused connect, then PORTS, then BYE"
    );
}

async fn session_on_every_network(io: &mut MockIo) -> (Session, Recorder) {
    let config = config_with_every_network();
    let (double, packetd) = Double::recording();
    let rose = config.rose.as_ref().map(|rose| rose.node.clone());
    packetd.identity_as(Identity { rose, ..node_identity() });
    packetd.circuits_as(Some(ax25_established()));
    packetd.netrom_circuits_as(Some(netrom_established()));
    packetd.rose_circuits_as(Some(rose_established()));
    packetd.routes_as(Routes { flexnet: flexnet_destinations(), ..Routes::default() });
    packetd.neighbors_as(Vec::new());
    packetd.figures_as(Some(Figures::default()));
    let client = Handle::register(channel(double)).await.unwrap();
    let (mut ts, _cancel) = spawn_station_with_config(config);
    ts.packet = Arc::new(urf::packetd::Protocol::over(client, ts.monitor_tx.clone()).await);
    let session =
        Session::new(io.take_tty(), test_state(), ts.maker(), ts.app_modes(), mode::Next::Node);
    (session, packetd)
}

async fn calls_placed_by(typed: Vec<&str>) -> Recorder {
    let mut io = MockIo::with_input(typed);
    let (mut session, packetd) = session_on_every_network(&mut io).await;
    within_an_hour(session.run()).await;
    packetd
}

fn octets(n: u32) -> Bounded<1, 65_535> {
    Bounded::new(n).unwrap()
}

#[tokio::test]
async fn ax25_calls_placed_after_paclen_have_it_as_their_paclen() {
    use urf::ax25::wire::Setting;
    let typed = vec!["PACLEN 64", "C 1 W1AW", "/B", "AC 1 W1AW", "/B", "BYE"];
    let placed = calls_placed_by(typed).await.connects();
    assert_eq!(placed.len(), 2);
    for call in placed {
        assert_eq!(
            call.dial.unwrap().options,
            [Setting::Stream(true).into(), Setting::Paclen(octets(64)).into()]
        );
    }
}

#[tokio::test]
async fn flexnet_calls_placed_after_paclen_have_it_as_their_paclen() {
    use urf::ax25::wire::Setting;
    let typed = vec!["PACLEN 64", "C *DB0FHN-3", "/B", "FC DB0FHN-3", "/B", "BYE"];
    let placed = calls_placed_by(typed).await.connects();
    assert_eq!(placed.len(), 2);
    for call in placed {
        assert_eq!(
            call.dial.unwrap().options,
            [Setting::Stream(true).into(), Setting::Paclen(octets(64)).into()]
        );
    }
}

#[tokio::test]
async fn netrom_calls_have_the_paclen_that_is_set_when_each_is_placed() {
    use urf::netrom::wire::Setting;
    let typed = vec!["PACLEN 64", "C VK2DOT", "/B", "PACLEN 128", "NC VK2DOT", "/B", "BYE"];
    let mut placed = calls_placed_by(typed).await.netrom_connects();
    assert_eq!(placed.len(), 2);
    assert_eq!(
        placed.remove(0).dial.unwrap().options,
        [Setting::Stream(true).into(), Setting::Paclen(octets(64)).into()]
    );
    assert_eq!(
        placed.remove(0).dial.unwrap().options,
        [Setting::Stream(true).into(), Setting::Paclen(octets(128)).into()]
    );
}

#[tokio::test]
async fn rose_calls_placed_after_paclen_have_it_as_their_paclen() {
    use urf::rose::wire::Setting;
    let typed = vec!["PACLEN 64", "C 2043651001 W1AW", "/B", "RC 2043651001 W1AW", "/B", "BYE"];
    let placed = calls_placed_by(typed).await.rose_connects();
    assert_eq!(placed.len(), 2);
    for call in placed {
        let sixty_four = Setting::Paclen(Bounded::new(64).unwrap());
        assert_eq!(call.dial.unwrap().options, [Setting::Stream(true).into(), sixty_four.into()]);
    }
}

#[tokio::test]
async fn calls_placed_with_no_paclen_set_name_none() {
    let typed = vec!["C 1 W1AW", "/B", "C VK2DOT", "/B", "C 2043651001 W1AW", "/B", "BYE"];
    let packetd = calls_placed_by(typed).await;
    let ax25 = packetd.connects().remove(0).dial.unwrap().options;
    assert_eq!(ax25, [urf::ax25::wire::Setting::Stream(true).into()]);
    let netrom = packetd.netrom_connects().remove(0).dial.unwrap().options;
    assert_eq!(netrom, [urf::netrom::wire::Setting::Stream(true).into()]);
    let rose = packetd.rose_connects().remove(0).dial.unwrap().options;
    assert_eq!(rose, [urf::rose::wire::Setting::Stream(true).into()]);
}

#[tokio::test]
async fn a_line_longer_than_the_paclen_reaches_packetd_as_one_write() {
    let line = "x".repeat(200);
    let packetd = calls_placed_by(vec!["PACLEN 64", "C VK2DOT", &line, "/B", "BYE"]).await;
    assert_eq!(packetd.written(0), [line + "\r"]);
}

#[tokio::test]
async fn a_paclen_that_a_rose_call_cannot_have_is_told_to_the_user_who_places_it() {
    let mut io = MockIo::with_input(vec!["PACLEN 40000", "C 2043651001", "BYE"]);
    let (mut session, packetd) = session_on_every_network(&mut io).await;
    within_an_hour(session.run()).await;
    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "Paclen: 40000 (largest frame of calls placed from now on)\n",
            "N7LEM > ",
            "Connecting to 2043651001...\n",
            "Connect failed: paclen: 40000 is not 1 to 32639\n",
            "N7LEM > ",
            "73 de N7LEM\n"
        ]
    );
    assert_eq!(packetd.rose_connects(), []);
}

async fn talking_session(io: &mut MockIo, initial: mode::Next) -> Session {
    let mut config = urf_config::testing::config();
    let services = config.services.get_or_insert_with(Default::default);
    services.chat = Some(urf_config::ChatConfig::default());
    services.convers = Some(urf_config::ConversConfig::default());
    let (ts, _cancel) = crate::test_util::spawn_station_with_config(config);
    let (conferences, fake) = chatd_client::test_util::fake_conferences().await;
    fake.members(vec![mode::conference_tests::here("W1AW", "")]);
    tokio::spawn(async move {
        let mut fake = fake;
        while fake.asked.recv().await.is_some() {}
    });
    let services = mode::ServiceHandles { conferences: Some(conferences), ..Default::default() };
    let modes = ts.app_modes_with(&services, Entry::of(&initial));
    let state = State::new(
        id("W1AW"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    Session::new(io.take_tty(), state, ts.maker(), modes, initial)
}

#[tokio::test]
async fn a_caller_who_came_from_the_node_leaves_chat_for_the_node() {
    let mut io = MockIo::with_input(vec!["CHAT", "/B", "BYE"]);
    let mut session = talking_session(&mut io, mode::Next::Node).await;
    session.run().await;
    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "Hello W1AW, welcome to N7LEM chat\nType /H for help\nUsers:\n  W1AW\n",
            "N7LEM > ",
            "73 de N7LEM\n"
        ]
    );
}

async fn dialed(initial: mode::Next, lines: &[&str]) -> Vec<String> {
    let mut io = MockIo::new();
    for line in lines {
        io.push_input(line);
    }
    let mut session = talking_session(&mut io, initial).await;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(30), session.run()).await;
    let said = io.take_output().await;
    assert_eq!(ended, Ok(()), "the session hangs up: {said:?}");
    said
}

#[tokio::test]
async fn a_caller_who_dialed_chat_and_leaves_is_hung_up() {
    assert_eq!(
        dialed(mode::Next::Chat, &["/B"]).await,
        ["Hello W1AW, welcome to N7LEM chat\nType /H for help\nUsers:\n  W1AW\n"]
    );
}

#[tokio::test]
async fn a_caller_who_dialed_convers_and_quits_is_hung_up() {
    assert_eq!(
        dialed(mode::Next::Convers, &["/name W1AW", "/quit"]).await,
        [
            "CONVERS.  Type /name <yours> before you speak, /? for help.\n",
            "*** You are W1AW on channel 0.\n"
        ]
    );
}

#[test]
fn going_back_retraces_the_modes_the_caller_came_through() {
    let mut trail = Trail::default();
    trail.went(&mode::Next::Node, &mode::Next::Bbs);
    trail.went(&mode::Next::Bbs, &mode::Next::Chat);
    assert_eq!(trail.back(), Some(mode::Next::Bbs));
    assert_eq!(trail.back(), Some(mode::Next::Node));
    assert_eq!(trail.back(), None);
}

#[test]
fn going_to_a_mode_already_on_the_trail_is_going_back_to_it() {
    let mut trail = Trail::default();
    trail.went(&mode::Next::Node, &mode::Next::Bbs);
    trail.went(&mode::Next::Bbs, &mode::Next::Node);
    assert_eq!(trail.back(), None);
}

#[test]
fn a_call_goes_back_to_the_mode_that_placed_it_and_is_not_itself_returned_to() {
    let mut trail = Trail::default();
    let call = mode::Next::Call(urf::transport::Called::Netrom { dst: id("VK2DOT") });
    trail.went(&mode::Next::Node, &call);
    trail.went(&call, &mode::Next::Bbs);
    assert_eq!(trail.back(), Some(mode::Next::Node));
    assert_eq!(trail.back(), None);
}
