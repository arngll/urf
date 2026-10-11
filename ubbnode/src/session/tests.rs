// SPDX-License-Identifier: ISC

use super::*;

fn id(s: &str) -> station::Id {
    station::Id::parse(s).unwrap()
}

#[test]
fn a_caller_off_the_air_calls_on_as_themselves_with_the_ssid_flipped() {
    use urf::transport::Protocol;
    assert_eq!(
        calling_as(Some(Origin::Engine(Protocol::Ax25)), &id("W1AW-1"), &id("KZ2X"), None),
        id("W1AW-14")
    );
}

#[test]
fn a_caller_who_logged_in_calls_on_as_themselves() {
    assert_eq!(calling_as(Some(Origin::Terminal), &id("W1AW"), &id("KZ2X"), None), id("W1AW"));
    assert_eq!(
        calling_as(Some(Origin::Terminal), &id("W1AW"), &id("KZ2X"), Some(&id("KZ2X-7"))),
        id("W1AW"),
        "the station's own calling address is not theirs to borrow"
    );
}

#[test]
fn the_station_calling_as_itself_uses_the_callsign_it_is_configured_to_call_on() {
    assert_eq!(
        calling_as(Some(Origin::Terminal), &id("KZ2X"), &id("KZ2X"), Some(&id("KZ2X-7"))),
        id("KZ2X-7")
    );
    assert_eq!(calling_as(Some(Origin::Terminal), &id("KZ2X"), &id("KZ2X"), None), id("KZ2X"));
}

#[test]
fn prompt_format() {
    let session = State::new(id("N7LEM"), Proven::Sysop, id("N7LEM"));
    assert_eq!(session.prompt(), "N7LEM > ");
}

#[test]
fn idle_timeout_fresh() {
    let session = State::new(id("N7LEM"), Proven::Sysop, id("N7LEM"));
    assert!(!session.idle_timeout());
}

#[tokio::test(start_paused = true)]
async fn a_session_goes_idle_at_its_limit_and_activity_starts_the_count_again() {
    let mut session = State::new(id("N7LEM"), Proven::Sysop, id("N7LEM"));
    session.idle_timeout = Duration::from_secs(10);
    tokio::time::advance(Duration::from_secs(9)).await;
    assert!(!session.idle_timeout());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(session.idle_timeout());
    session.touch();
    assert!(!session.idle_timeout());
}

#[test]
fn touch_resets_activity() {
    let mut session = State::new(id("N7LEM"), Proven::Sysop, id("N7LEM"));
    session.touch();
    assert!(!session.idle_timeout());
}

#[test]
fn new_has_no_session_key() {
    let session = State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"));
    assert!(session.session_key().is_none());
}

#[test]
fn a_session_row_goes_when_the_session_is_dropped() {
    let sessions = Sessions::new();
    let view = sessions.view();
    let session = State::open(id("N7LEM"), Proven::Nothing, id("N7LEM"), &sessions);
    assert_eq!(view.len(), 1, "the session is registered while it lives");
    drop(session);
    assert_eq!(view.len(), 0, "and gone once it is dropped");
}

#[test]
fn a_session_row_goes_when_its_task_panics() {
    let sessions = Sessions::new();
    let view = sessions.view();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _session = State::open(id("N7LEM"), Proven::Nothing, id("N7LEM"), &sessions);
        assert_eq!(view.len(), 1);
        panic!("the session task fell over");
    }));
    assert!(caught.is_err(), "the panic should have been caught");
    assert_eq!(view.len(), 0, "a panicked session leaves no row");
}

#[test]
fn a_row_registered_elsewhere_is_owned_by_the_session_it_is_given_to() {
    let sessions = Sessions::new();
    let view = sessions.view();
    let key = sessions.insert(SessionRecord::new(
        id("N7LEM"),
        id("N7LEM"),
        Origin::Terminal,
        std::time::Instant::now(),
    ));
    let session = State::from_key(id("N7LEM"), Proven::Nothing, id("N7LEM"), key, &sessions);
    assert_eq!(view.len(), 1);
    drop(session);
    assert_eq!(view.len(), 0, "the session it was given to removed it");
}

#[test]
fn apply_listen_mask_sets_field() {
    let mut session = State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"));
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

#[test]
fn apply_listen_mask_off() {
    let mut session = State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"));
    session.listen = PortSet::default().with(port(8)).unwrap();
    let text = session.apply_listen(PortSet::default());
    assert!(session.listen.is_empty());
    assert_eq!(text, "Listen mode OFF\n");
}

#[test]
fn apply_paclen_sets_field() {
    let session = State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"));
    let text = session.apply_paclen(NonZeroU16::new(236).unwrap());
    assert_eq!(session.paclen.get(), NonZeroU16::new(236));
    assert_eq!(text, "Paclen: 236\n");
}

fn port(n: u16) -> urf::types::port::Num {
    urf::types::port::Num::new(n).unwrap()
}

#[test]
fn apply_idletime_sets_field() {
    let mut session = State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"));
    let text = session.apply_idletime(IdleLimit::After(Duration::from_secs(600)));
    assert_eq!(session.idle_timeout, Duration::from_secs(600));
    assert_eq!(text, "Idle timeout: 600 seconds\n");
}

#[test]
fn apply_idletime_zero_shows_default() {
    let mut session = State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"));
    session.idle_timeout = Duration::from_secs(500);
    let text = session.apply_idletime(IdleLimit::Default);
    assert_eq!(session.idle_timeout, Duration::from_secs(300));
    assert_eq!(text, "Idle timeout: default (300s)\n");
}

#[test]
fn defaults_are_zero() {
    let session = State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"));
    assert!(session.listen.is_empty());
    assert_eq!(session.paclen.get(), None);
    assert_eq!(session.idle_timeout, Duration::from_secs(300));
}

// ── Session tests ──────────────────────────────────────

use super::mock_io::MockIo;
use super::mode;
use crate::test_helpers::spawn_station;

fn make_session_parts(io: &mut MockIo) -> Session {
    let (mut ts, _cancel) = spawn_station();
    ts.connector = std::sync::Arc::new(urf::transport::Unattached);
    let state = State::new(id("VK2DOT"), Proven::Nothing, id("N7LEM"));
    Session::new(io.take_tty(), state, ts.maker(), ts.app_modes(), mode::Next::Node)
}

/// The property the split exists for, which `Tty` could not
/// have: a clone of the writer reaches the session while the
/// session is blocked reading.  An offered call needs it
/// (usrv-vpx.4).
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

    // The clone writes anyway, which is what an offer does.
    interrupt.write_str("*** W1AW wants to talk\n").await.unwrap();
    interrupt.flush().await.unwrap();

    // And the read is still waiting for its line, undisturbed.
    feed.send(bytes::Bytes::from_static(b"yes\r")).await.unwrap();
    let line = read.await.expect("the line the operator then typed");
    assert_eq!(&line[..], b"yes");

    let said = written.lock().unwrap().concat();
    assert_eq!(String::from_utf8_lossy(&said), "*** W1AW wants to talk\n");
}

/// The same, reached by session key rather than by holding the
/// writer: what a caller has is a number from `USERS`.
///
/// Proven on both transports, because their line endings and echo
/// differ and the notice goes through the same conversion as any
/// other write (usrv-vpx.4).
#[tokio::test]
async fn a_session_is_told_something_by_key_while_it_waits_in_a_read() {
    use urf::sessions::Origin;
    use urf::sessions::SessionRecord;
    use urf::sessions::Sessions;
    use urf::transport::Protocol;
    use urf::tty::Charset;
    use urf::tty::Config;
    use urf::tty::EchoPolicy;
    use urf::tty::LineEnding;
    use urf::tty::Mode;

    for (what, config, expected) in [
        (
            "a terminal",
            Config {
                echo: Some(EchoPolicy::Character),
                line_ending: LineEnding::CrLf,
                mode: Mode::Cooked,
                charset: Charset::Ascii,
            },
            "\r\n*** KZ2X: call from VK2DOT?\r\n",
        ),
        (
            "a radio circuit",
            Config {
                echo: None,
                line_ending: LineEnding::Cr,
                mode: Mode::Cooked,
                charset: Charset::Ascii,
            },
            "\r*** KZ2X: call from VK2DOT?\r",
        ),
    ] {
        let mut io = MockIo::shaped(config);
        let feed = io.feed();
        let written = io.output_handle();

        // The session registers the write half, as a live one does.
        let sessions = Sessions::new();
        let id = station::Id::parse("W1AW").unwrap();
        let key = sessions.insert(SessionRecord::new(
            id,
            id,
            Origin::Engine(Protocol::Ax25),
            std::time::Instant::now(),
        ));
        sessions.tell_through(key, std::sync::Arc::new(io.tty().writer()));

        let mut tty = io.take_tty();
        let read = tty.read_line();
        tokio::pin!(read);
        tokio::select! {
            _ = &mut read => panic!("{what}: nothing was typed, so the read cannot be done"),
            () = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
        }

        // A caller with only the key says something anyway.
        assert_eq!(
            sessions.view().tell(key, "\n*** KZ2X: call from VK2DOT?\n").await,
            Some(true),
            "{what}: the session is there to be told"
        );

        feed.send(bytes::Bytes::from_static(b"yes\r")).await.unwrap();
        let line = read.await.expect("the line the operator then typed");
        assert_eq!(&line[..], b"yes", "{what}: the read was undisturbed");

        let said = String::from_utf8_lossy(&written.lock().unwrap().concat()).into_owned();
        assert!(said.contains(expected), "{what}: expected {expected:?} in {said:?}");
    }
}

/// There is nothing to tell a session that has no terminal of its
/// own, or that has ended.
#[tokio::test]
async fn a_session_with_no_terminal_is_not_told_anything() {
    use urf::sessions::Origin;
    use urf::sessions::SessionRecord;
    use urf::sessions::Sessions;
    use urf::transport::Protocol;

    let sessions = Sessions::new();
    let id = station::Id::parse("W1AW").unwrap();
    let key = sessions.insert(SessionRecord::new(
        id,
        id,
        Origin::Engine(Protocol::Ax25),
        std::time::Instant::now(),
    ));

    // Registered, but nothing registered a way to reach it.
    assert_eq!(sessions.view().tell(key, "hello\n").await, None);
    assert!(sessions.view().tellable().is_empty(), "so it is not one to number");

    let mut io = MockIo::new();
    sessions.tell_through(key, std::sync::Arc::new(io.tty().writer()));
    assert_eq!(sessions.view().tellable().len(), 1, "now it is");

    // And a session that has ended is no longer there to tell.
    sessions.remove(key);
    assert_eq!(sessions.view().tell(key, "hello\n").await, None);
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
        ["N7LEM > ", "No nodes \u{2014} protocol engine not attached\n", "N7LEM > "]
    );
}

#[tokio::test]
async fn run_ports_command() {
    let mut io = MockIo::with_input(vec!["PORTS"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(
        io.take_output().await,
        ["N7LEM > ", "No ports \u{2014} protocol engine not attached\n", "N7LEM > "]
    );
}

#[tokio::test]
async fn run_disconnect_command() {
    let mut io = MockIo::with_input(vec!["BYE"]);
    let mut session = make_session_parts(&mut io);
    session.run().await;
    assert_eq!(io.take_output().await, ["N7LEM > ", "73 de unode\n"]);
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
    assert_eq!(session.state.paclen.get(), NonZeroU16::new(236));
}

#[tokio::test]
async fn run_idletime_updates_session() {
    let mut io = MockIo::with_input(vec!["IDLETIME 600"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(session.state.idle_timeout, Duration::from_secs(600));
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
            "No ports \u{2014} protocol engine not attached\n",
            "N7LEM > ",
            "No nodes \u{2014} protocol engine not attached\n",
            "N7LEM > ",
            "73 de unode\n"
        ]
    );
}

// ── BBS mode tests ──────────────────────────────────────────────

use crate::mail::BbsConfig;
use crate::test_helpers::spawn_station_with_config;

fn make_bbs_config() -> BbsConfig {
    BbsConfig { data_dir: std::path::PathBuf::from(":memory:"), ..Default::default() }
}

fn make_bbs_session(io: &mut MockIo) -> Session {
    let config = urf::test_util::test_config_with_bbs();
    let (ts, _cancel) = spawn_station_with_config(config);
    let state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
    let stores = ts.store_handles();
    let services = crate::services::ServiceHandles {
        forward: Some(crate::bbs::controller::tests_support::forward_for(
            &stores.messages,
            &stores.profiles,
            &stores.wp,
            &stores.hadr,
        )),
        bbs_config: Some(make_bbs_config()),
        ..Default::default()
    };
    let app_modes = Arc::new(crate::wiring::app_modes(
        &ts.station_view(),
        &ts.engine_handles(),
        &stores,
        &services,
        &ts.auth,
    ));
    // A Maker with mail, so a partner's SID reaches the
    // forwarding protocol rather than a refusal.
    let maker = mode::Maker::with_mail(
        ts.station_view(),
        ts.engine_handles(),
        mode::MailHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            messages: stores.messages.clone(),
            profiles: stores.profiles.clone(),
            forward: services.forward.clone().expect("just built one"),
            identity: ts.identity.clone(),
        },
    );
    Session::new(io.take_tty(), state, maker, app_modes, mode::Next::Node)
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
                "[ubb-{}-FHBD$]\nWelcome to the BBS, W1AW.\n0 messages, 0 new for you.\n",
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
                "  COPY         Copy messages to another station\n",
                "  DELIV[ERED]  Mark traffic delivered\n",
                "  K[ILL]       Kill messages\n",
                "  LC           List the bulletin categories on offer\n",
                "  L[IST]       List messages\n",
                "  REPLY        Reply to a message\n",
                "  R[EAD]       Read messages\n",
                "  S[END]       Send a message: personal to a station, a bulletin to a category, or traffic\n",
                "  UNK[ILL]     Restore killed messages\n",
                "Selections:\n",
                "  ALL          Every message you may see\n",
                "  AND          Messages in both selections\n",
                "  AT           Messages for a BBS\n",
                "  BUL[LETINS]  Bulletins, of one category when given\n",
                "  DATE         Today, or so many days from it\n",
                "  FROM         Messages from a station\n",
                "  LAST         The last so many of a selection\n",
                "  MINE         Messages to you\n",
                "  NEW          Messages since the last listing\n",
                "  NOT          Messages outside a selection\n",
                "  OLDER        Messages older than so many days\n",
                "  OR           Messages in either selection\n",
                "  PERSONAL     Personal messages\n",
                "  SINCE        Messages on or after a date\n",
                "  STATUS       Messages in a status: N unread, Y read, F forwarded, H held, K killed, D delivered\n",
                "  TO           Messages to a station\n",
                "  TRAFFIC      Traffic\n",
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
                "  LT           list /traffic\n",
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
            "73 de unode\n".to_owned(),
        ]
    );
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
                "[ubb-{}-FHBD$]\nWelcome to the BBS, W1AW.\n0 messages, 0 new for you.\n",
                env!("CARGO_PKG_VERSION")
            ),
            "W1AW BBS>\n".to_owned(),
            "FQ\r".to_owned(),
        ],
        "our SID, then the prompt, then nothing until the partner's FF, then FQ"
    );
}

#[tokio::test]
async fn maint_requires_sysop_auth() {
    // MAINT is a sysop-only command — unauthenticated users get
    // "Unknown command" (structural enforcement via SysopParser).
    let mut io = MockIo::with_input(vec!["MAINT"]);
    let mut session = make_session_parts(&mut io);
    let () = session.run().await;
    assert_eq!(
        io.take_output().await,
        ["N7LEM > ", "*** Unknown command: MAINT\n", "N7LEM > "],
        "a non-sysop session has no MAINT"
    );
}

// ── Gateway survival tests ──────────────────────────────────

/// Session survives a gateway connect the engine refuses.
///
/// The user types `C G8BPQ` → the unattached engine refuses it before
/// the user's `/B` arrives, so the node reads `/B` as a command →
/// user types `BYE` → clean disconnect.  The session must NOT die
/// during the gateway transition.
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
            "No protocol engine attached\n",
            "N7LEM > ",
            "*** Unknown command: /B\n",
            "N7LEM > ",
            "73 de unode\n"
        ],
        "the session survives the gateway abort and reaches BYE"
    );
}

/// Session survives a failed connect and issues multiple
/// commands afterwards.
///
/// Verifies the full lifecycle: Node → Gateway (refused by the
/// unattached engine) → Node → commands → clean disconnect.
/// The session must not die during or after the transition.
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
            "No protocol engine attached\n",
            "N7LEM > ",
            "No ports \u{2014} protocol engine not attached\n",
            "N7LEM > ",
            "73 de unode\n"
        ],
        "the refused connect, then PORTS, then BYE"
    );
}

fn talking_session(io: &mut MockIo, initial: mode::Next) -> Session {
    use crate::services::chat as chat_service;
    use crate::services::convers as convers_service;
    let (ts, cancel) = spawn_station();
    let connector: std::sync::Arc<dyn urf::transport::Connector> =
        std::sync::Arc::new(urf::transport::Unattached);
    let chat = chat_service::spawn_chat_task(
        crate::chat::Config {
            enabled: true,
            node_id: id("N7LEM"),
            node_alias: None,
            welcome_msg: String::new(),
            links: Vec::new(),
        },
        connector.clone(),
        cancel.clone(),
    );
    let convers = convers_service::spawn(
        &urf::types::config::ConversConfig::default(),
        &id("N7LEM"),
        &connector,
        cancel,
    );
    let services = crate::services::ServiceHandles {
        chat: Some(chat),
        convers: Some(convers),
        ..Default::default()
    };
    let modes = std::sync::Arc::new(crate::wiring::app_modes(
        &ts.station_view(),
        &ts.engine_handles(),
        &ts.store_handles(),
        &services,
        &ts.auth,
    ));
    let state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
    Session::new(io.take_tty(), state, ts.maker(), modes, initial)
}

#[tokio::test]
async fn a_caller_who_came_from_the_node_leaves_chat_for_the_node() {
    let mut io = MockIo::with_input(vec!["CHAT", "/B", "BYE"]);
    let mut session = talking_session(&mut io, mode::Next::Node);
    session.run().await;
    assert_eq!(
        io.take_output().await,
        [
            "N7LEM > ",
            "Hello W1AW, welcome to N7LEM chat\nType /H for help\nUsers:\n  W1AW\n",
            "N7LEM > ",
            "73 de unode\n"
        ]
    );
}

async fn dialed(initial: mode::Next, lines: &[&str]) -> Vec<String> {
    let mut io = MockIo::new();
    for line in lines {
        io.push_input(line);
    }
    let mut session = talking_session(&mut io, initial);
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
        dialed(mode::Next::ConversAddress, &["/name W1AW", "/quit"]).await,
        [
            "CONVERS.  Type /name <yours> before you speak, /? for help.\r\n",
            "*** You are W1AW on channel 0.\r\n"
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
    let call =
        mode::Next::Call(urf::transport::Endpoint::Netrom { dst: id("VK2DOT"), user: id("W1AW") });
    trail.went(&mode::Next::Node, &call);
    trail.went(&call, &mode::Next::Bbs);
    assert_eq!(trail.back(), Some(mode::Next::Node));
    assert_eq!(trail.back(), None);
}
