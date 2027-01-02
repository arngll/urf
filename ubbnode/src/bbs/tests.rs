// SPDX-License-Identifier: ISC

use bstr::ByteVec as _;
use messagesd::store::Stores;
use messagesd::test_util::{Served, make_places_unreadable, served_as, served_in, stores};
use messagesd_client::message::Requester;
use urf::station;
use urf::transport::Protocol;
use urf_mail::{Caller, Gateway, message};

use super::*;
use crate::command::line::LineMode;
use crate::session::Proven;
use crate::session::mock_io::MockIo;
use crate::session::mode::MailHandles;
use crate::session::mode::Mode as _;
use crate::test_util::{FIVE_MINUTES, mail_with_w1aw, w1aw};
use userd_client::auth::{Role, Roles};

mod areas;
mod filing;
mod forwarded;
mod octets;
mod refusals;
mod session;
mod traffic;

fn who(text: &str) -> station::Callsign {
    station::Callsign::of(text).unwrap()
}

pub(super) struct TestBbs {
    messages: messagesd_client::message::Handle,
    stores: Stores,
    traffic: messagesd_client::traffic::Handle,
    forward: messagesd_client::forward::Handle,
    users: userd_client::Client,
    config: BbsConfig,
    now: jiff::Timestamp,
}

impl TestBbs {
    pub(super) fn new() -> Self {
        Self::beside(None)
    }

    fn beside(gateway: Option<Gateway>) -> Self {
        let users = userd::test_util::served().client;
        let station = messagesd::Station {
            mail: mail_with_w1aw(),
            gateway,
            users: users.clone(),
            ..messagesd::test_util::station(&urf::station::testing::id("N7LEM"))
        };
        Self::with(served_as(stores(), station), users)
    }

    fn over(messagesd: Served) -> Self {
        Self::with(messagesd, userd::test_util::served().client)
    }

    fn with(Served { client, stores }: Served, users: userd_client::Client) -> Self {
        Self {
            forward: client.forward(),
            messages: client.messages,
            stores,
            traffic: client.traffic,
            users,
            config: BbsConfig::default(),
            now: urf_mail::message::testing::NOW,
        }
    }

    fn on(day: &str) -> Self {
        Self { now: format!("{day}T12:00:00Z").parse().unwrap(), ..Self::new() }
    }

    fn configured(config: BbsConfig) -> Self {
        Self { config, ..Self::new() }
    }

    fn mail(&self) -> MailHandles {
        MailHandles {
            clock: urf::time::Clock::fixed(self.now),
            messages: self.messages.clone(),
            profiles: self.users.profiles.clone(),
            forward: self.forward.clone(),
            auth: self.users.auth.clone(),
        }
    }

    fn bbs(&self, call: &str) -> Bbs {
        Bbs::new(who(call), self.mail(), self.traffic.clone(), self.config.clone())
    }

    pub(super) fn ui(&self, call: &str) -> TextUi {
        self.ui_for(call, None)
    }

    fn ui_for(&self, call: &str, partner: Option<Offer>) -> TextUi {
        TextUi::new(self.bbs(call), partner)
    }
}

fn make_text_ui() -> TextUi {
    TestBbs::new().ui("N7LEM")
}

async fn say(ui: &mut TextUi, line: impl AsRef<[u8]>) -> Vec<Response> {
    say_as(ui, "N7LEM", line).await
}

async fn say_as(ui: &mut TextUi, caller: &str, line: impl AsRef<[u8]>) -> Vec<Response> {
    say_in(ui, &mut session_of(caller, Proven::Nothing), line).await
}

async fn say_in(ui: &mut TextUi, state: &mut State, line: impl AsRef<[u8]>) -> Vec<Response> {
    let responses = ui.process_line(line, state).await;
    if !responses.iter().any(|response| matches!(response, Response::Message(..))) {
        return responses;
    }
    let mut all = BString::default();
    for response in responses {
        match response {
            Response::Message(name, text) => {
                all.push_str(&text);
                ui.shown(&name, state).await;
            }
            Response::Output(text) => all.push_str(&text),
            other => panic!("{other:?}"),
        }
    }
    said(all)
}

async fn say_as_proven(ui: &mut TextUi, caller: &str, line: impl AsRef<[u8]>) -> Vec<Response> {
    say_in(ui, &mut session_of(caller, Proven::Callsign(Roles::default())), line).await
}

async fn say_as_sysop(ui: &mut TextUi, caller: &str, line: impl AsRef<[u8]>) -> Vec<Response> {
    say_in(ui, &mut session_of(caller, Proven::Callsign(Role::Sysop.into())), line).await
}

fn session_of(caller: &str, proven: Proven) -> State {
    session_over(Protocol::Ax25, caller, proven)
}

fn session_over(protocol: Protocol, caller: &str, proven: Proven) -> State {
    let id = caller.parse::<urf::station::Id>().unwrap();
    State::new(id, proven, id, userd::test_util::sessions(), FIVE_MINUTES).called_over(protocol)
}

fn said(text: impl Into<BString>) -> Vec<Response> {
    vec![Response::Output(text.into())]
}

fn left_to_compose(ui: &mut TextUi) -> Composition {
    match ui.to_collect() {
        Some(Composer { message: Incoming::Composed(composition), .. }) => composition,
        _ => panic!("the command left no message to collect"),
    }
}

async fn compose(ui: &mut TextUi, name: &str, to: &str, subject: &str, body: &str) {
    say(ui, &format!("S {to}")).await;
    let composition = left_to_compose(ui);
    let sent = ui.store_message(&composition, subject, body.to_owned(), Caller::OverTheAir).await;
    assert_eq!(sent, said(format!("Message {name} saved.\n")));
}

#[test]
fn the_definitions_name_the_fbb_set_with_its_abbreviations() {
    let bbs = Definitions::parse(BBS).unwrap();
    let names: Vec<&str> = bbs.commands().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "BYE",
            "QUIT",
            "EXIT",
            "NODE",
            "CHAT",
            "OPERATOR",
            "VERSION",
            "USERS",
            "SEND",
            "REPLY",
            "COPY",
            "READ",
            "KILL",
            "UNKILL",
            "MARK",
            "LIST",
            "LC",
            "AREA",
            "ALL",
            "NEW",
            "SEQUENCE",
            "WITHIN",
            "MINE",
            "LAST",
            "OLDER",
            "SINCE",
            "DATE",
            "FROM",
            "TO",
            "AT",
            "PERSONAL",
            "TRAFFIC",
            "STATUS",
            "BULLETINS",
            "AND",
            "OR",
            "NOT",
            "NAME",
            "HOMEBBS",
            "QTH",
            "ZIP",
            "PASSWORD",
            "PROFILE",
            "INFO",
            "DD",
            "DDU",
            "MKAREA",
            "RMAREA",
            "FILE",
            "MOVE",
            "UNFILE"
        ]
    );
    assert_eq!(bbs.abbrev("lm").unwrap().expansion, "list [mine]");
    assert_eq!(bbs.abbrev("LN").unwrap().expansion, "list [status N]");
    assert_eq!(
        bbs.command("l").unwrap().usage(),
        "L[IST] [which] [/R[EVERSE]] [/L[AST]=int] [/TO=station] [/F[ROM]=station] \
             [/A[T]=word] [/P[ERSONAL]] [/B[ULLETIN]=word] [/T[RAFFIC]]"
    );
    assert_eq!(bbs.abbrev("lb").unwrap().expansion, "list /bulletin");
    assert_eq!(bbs.abbrev("l>").unwrap().expansion, "list /to");
    assert_eq!(bbs.abbrev("lp").unwrap().expansion, "list /personal");
    assert_eq!(bbs.abbrev("sr").unwrap().expansion, "reply");
    assert_eq!(bbs.abbrev("sc").unwrap().expansion, "copy");
    assert_eq!(bbs.abbrev("rm").unwrap().expansion, "read [and [mine] [status N]]");
    assert_eq!(bbs.abbrev("km").unwrap().expansion, "kill [and [mine] [status Y]]");
    assert_eq!(bbs.abbrev("ln").unwrap().expansion, "list [status N]");
    assert_eq!(bbs.command("r").unwrap().usage(), "R[EAD] which...");
    assert_eq!(bbs.command("and").unwrap().usage(), "AND a b");
    assert_eq!(bbs.command("older").unwrap().usage(), "OLDER days");
    assert_eq!(bbs.command("pa").unwrap().usage(), "PA[SSWORD] password");
    assert_eq!(bbs.command("dd").unwrap().name, "DD");
    assert_eq!(bbs.command("ddu").unwrap().name, "DDU");
    let own = Definitions::parse(OWN).unwrap();
    let names: Vec<&str> = own.commands().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["HELP"]);
    assert_eq!(own.binds(), Some("BbsUiCommands"));
    assert_eq!(own.aligned_with(BbsUiCommands::signatures()), Ok(()));
    assert_eq!(own.abbrev("?").unwrap().expansion, "help");
    assert_eq!(bbs.command("mark").unwrap().usage(), "MARK [name] [which...] [/D[ELETE]]");
    assert_eq!(bbs.abbrev("sp").unwrap().expansion, "send /personal");
    assert_eq!(bbs.abbrev("SB").unwrap().expansion, "send /bulletin");
    assert_eq!(bbs.abbrev("ST").unwrap().expansion, "send /traffic");
    assert_eq!(
        bbs.command("s").unwrap().usage(),
        "S[END] to [route] [/P[ERSONAL]] [/B[ULLETIN]] [/T[RAFFIC]]"
    );
}

#[tokio::test]
async fn an_empty_line_says_nothing_and_is_prompted_again() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "").await, vec![], "the loop's next turn prompts");
}

#[tokio::test]
async fn bye_and_quit_disconnect() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "B").await, vec![Response::Disconnect]);
    assert_eq!(say(&mut ui, "BYE").await, vec![Response::Disconnect]);
    assert_eq!(say(&mut ui, "quit").await, vec![Response::Disconnect]);
    assert_eq!(say(&mut ui, "q").await, said("QTH is not set\n"));
}

#[tokio::test]
async fn version_names_the_program() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "V").await, said(format!("ubbnode {}\n", env!("CARGO_PKG_VERSION"))));
}

#[tokio::test]
async fn slash_b_goes_back() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "/B").await, vec![Response::Back]);
    assert_eq!(say(&mut ui, "/bye").await, vec![Response::Back]);
}

#[tokio::test]
async fn users_counts_the_sessions_userd_has() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "USERS").await, said("Sessions: 0\n"));
}

#[tokio::test]
async fn help_lists_the_definitions_and_the_abbreviations() {
    let mut ui = make_text_ui();
    let help = say(&mut ui, "H").await;
    let [Response::Output(text)] = &help[..] else { panic!("{help:?}") };
    assert!(text.contains_str("Mail:\n"), "{text}");
    assert!(text.contains_str("  S[END]"), "{text}");
    assert!(text.contains_str("  R[EAD]"), "{text}");
    assert!(text.contains_str("  L[IST]"), "{text}");
    assert!(text.contains_str("  N[AME]"), "{text}");
    assert!(text.contains_str("Abbreviations:\n"), "{text}");
    assert!(text.contains_str("  LM "), "{text}");
    assert!(text.contains_str("  SP "), "{text}");
    assert_eq!(say(&mut ui, "?").await, help);
    assert_eq!(say(&mut ui, "help").await, help);
}

#[tokio::test]
async fn send_settles_the_header_and_leaves_the_message_to_collect() {
    let mut ui = make_text_ui();
    assert!(say(&mut ui, "S VK2DOT").await.is_empty());
    let composition = left_to_compose(&mut ui);
    assert_eq!(
        (composition.kind, &composition.dst),
        (message::Type::Personal, &urf_mail::message::testing::station("VK2DOT", ""))
    );
    assert_eq!(composition.subject, None, "SEND knows no subject; it is asked for");

    let sent =
        ui.store_message(&composition, "Hello there", "Line 1\nLine 2", Caller::OverTheAir).await;
    assert_eq!(sent, said("Message /N7LEM/SENT/1 saved.\n"));
}

#[tokio::test]
async fn the_send_abbreviations_choose_the_kind_and_the_route_follows_at() {
    let header = |c: &Composition| (c.kind, c.dst.clone());
    let mut ui = make_text_ui();
    say(&mut ui, "SB WX @ NOAM").await;
    assert_eq!(
        header(&left_to_compose(&mut ui)),
        (message::Type::Bulletin, urf_mail::message::testing::station("WX", "NOAM"))
    );
    say(&mut ui, "st w1aw @noam").await;
    assert_eq!(
        header(&left_to_compose(&mut ui)),
        (message::Type::Traffic, urf_mail::message::testing::station("W1AW", "NOAM"))
    );
    say(&mut ui, "SP VK2DOT").await;
    assert_eq!(left_to_compose(&mut ui).kind, message::Type::Personal);
    say(&mut ui, "send /bulletin WX").await;
    assert_eq!(left_to_compose(&mut ui).kind, message::Type::Bulletin);
}

async fn placed_by_the_white_pages(t: &TestBbs, call: &str, homebbs: &str) {
    t.users
        .wp
        .update(
            &who(call),
            userd_client::wp::Type::User,
            &userd_client::wp::UpdateInfo {
                homebbs: message::At::new(homebbs),
                ..Default::default()
            },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn send_to_a_station_the_white_pages_place_takes_their_home_bbs() {
    let t = TestBbs::new();
    placed_by_the_white_pages(&t, "VK2DOT", "VK2AAA").await;
    let mut ui = t.ui("N7LEM");
    assert_eq!(say(&mut ui, "SP VK2DOT").await, said("Address @VK2AAA added from WP\n"));
    assert_eq!(
        left_to_compose(&mut ui).dst,
        urf_mail::message::testing::station("VK2DOT", "VK2AAA")
    );
    say(&mut ui, "SP VK2DOT @ VK2BBB").await;
    assert_eq!(
        left_to_compose(&mut ui).dst,
        urf_mail::message::testing::station("VK2DOT", "VK2BBB"),
        "an @ the sender gave stands"
    );
}

#[tokio::test]
async fn send_to_a_user_here_takes_the_home_bbs_they_gave() {
    let mut ui = make_text_ui();
    say(&mut ui, "HOMEBBS KZ2X").await;
    assert_eq!(say(&mut ui, "SP N7LEM").await, said("Address @KZ2X added from HomeBBS\n"));
    assert_eq!(left_to_compose(&mut ui).dst, urf_mail::message::testing::station("N7LEM", "KZ2X"));
}

#[tokio::test]
async fn a_reply_takes_the_home_bbs_the_white_pages_give_the_sender() {
    let t = TestBbs::new();
    placed_by_the_white_pages(&t, "VK2DOT", "VK2AAA").await;
    t.stores
        .messages
        .create_message(
            message::New {
                msg_type: message::Type::Personal,
                from: urf_mail::message::testing::originator("VK2DOT"),
                dst: urf_mail::message::testing::station("N7LEM", ""),
                bid: None,
                subject: "Hello".into(),
                created: jiff::Timestamp::UNIX_EPOCH,
                attachments: Vec::new(),
                held: false,
            },
            "Hi",
        )
        .unwrap();
    let mut ui = t.ui("N7LEM");
    assert_eq!(
        say(&mut ui, "SR 1").await,
        said("Address @VK2AAA added from WP\nReply to VK2DOT -- Subject: Re: Hello\n")
    );
    assert_eq!(
        left_to_compose(&mut ui).dst,
        urf_mail::message::testing::station("VK2DOT", "VK2AAA")
    );
}

#[tokio::test]
async fn send_without_a_station_or_with_a_route_not_after_at_is_usage() {
    let usage = said("*** Usage: S[END] to [route] [/P[ERSONAL]] [/B[ULLETIN]] [/T[RAFFIC]]\n");
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "S").await, usage);
    assert_eq!(say(&mut ui, "S VK2DOT NOAM").await, usage);
    assert_eq!(
        say(&mut ui, "S /bulletin /traffic VK2DOT").await,
        said("*** SEND: only one of /PERSONAL, /BULLETIN, /TRAFFIC\n")
    );
    assert!(ui.to_collect().is_none(), "a refused SEND leaves nothing to collect");
}

#[tokio::test]
async fn send_refuses_a_route_that_names_no_bbs() {
    let t = TestBbs::new();
    let mut ui = t.ui("N7LEM");
    for (line, refused) in [
        ("S W1AW @", "*** SEND: \"@\" does not name a BBS\n"),
        ("SP W1AW @ no am", "*** SEND: \"@ no am\" does not name a BBS\n"),
        ("SB WX @NOAM USA", "*** SEND: \"@NOAM USA\" does not name a BBS\n"),
    ] {
        assert_eq!(say(&mut ui, line).await, said(refused), "{line}");
        assert!(ui.to_collect().is_none(), "{line} leaves nothing to collect");
    }
    assert_eq!(t.messages.message_count().await.unwrap(), 0);
}

#[tokio::test]
async fn read_and_kill_by_selection() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "R 42").await, said("Message /N7LEM/42 not found.\n"));
    assert_eq!(say(&mut ui, "R").await, said("*** Usage: R[EAD] which...\n"));
    assert_eq!(
        say(&mut ui, "R x").await,
        said("*** READ: which takes a message list, not \"x\"\n")
    );
    compose(&mut ui, "/N7LEM/SENT/1", "N7LEM", "Test subject", "Test body").await;
    let read = say(&mut ui, "R 1").await;
    let [Response::Output(text)] = &read[..] else { panic!("{read:?}") };
    assert!(text.contains_str("Test subject") && text.contains_str("Test body"), "{text}");
    assert_eq!(say(&mut ui, "K 1").await, said("Message /N7LEM/1 killed.\n"));
    assert_eq!(say(&mut ui, "k").await, said("*** Usage: K[ILL] which...\n"));
    compose(&mut ui, "/N7LEM/SENT/2", "N7LEM", "Second", "body").await;
    compose(&mut ui, "/N7LEM/SENT/3", "N7LEM", "Third", "body").await;
    let both = say(&mut ui, "r [list [mine]]").await;
    let [Response::Output(text)] = &both[..] else { panic!("{both:?}") };
    assert!(text.contains_str("Second") && text.contains_str("Third"), "{text}");
    let killed = say(&mut ui, "k [mine]").await;
    let [Response::Output(text)] = &killed[..] else { panic!("{killed:?}") };
    assert_eq!(text, "Message /N7LEM/2 killed.\nMessage /N7LEM/3 killed.\n");
    assert_eq!(say(&mut ui, "k [mine]").await, said("No messages.\n"));
}

#[tokio::test]
async fn read_gives_each_message_by_itself_and_marks_none_until_it_is_shown() {
    let mut ui = make_text_ui();
    compose(&mut ui, "/N7LEM/SENT/1", "N7LEM", "One", "a").await;
    compose(&mut ui, "/N7LEM/SENT/2", "N7LEM", "Two", "b").await;
    say(&mut ui, "K 1").await;
    compose(&mut ui, "/N7LEM/SENT/3", "N7LEM", "Three", "c").await;
    let mut state = session_of("N7LEM", Proven::Nothing);

    let read = ui.process_line("R 1 2 3 4", &mut state).await;
    let [
        Response::Output(killed),
        Response::Message(second, two),
        Response::Message(third, three),
        Response::Output(absent),
    ] = &read[..]
    else {
        panic!("{read:?}")
    };
    assert_eq!(killed, "Message /N7LEM/1 has been killed.\n");
    assert_eq!((second.to_string(), third.to_string()), ("/N7LEM/2".into(), "/N7LEM/3".into()));
    assert!(two.contains_str("Subject: Two\n") && !two.contains_str("Three"), "{two}");
    assert!(three.contains_str("Subject: Three\n"), "{three}");
    assert_eq!(absent, "Message /N7LEM/4 not found.\n");

    let area = async |ui: &mut TextUi| say(ui, "AREA").await;
    assert_eq!(area(&mut ui).await, said("Area /N7LEM: 2 messages, 2 new.\n"));
    ui.shown(second, &state).await;
    assert_eq!(area(&mut ui).await, said("Area /N7LEM: 2 messages, 1 new.\n"));
}

#[tokio::test]
async fn read_kill_and_unkill_take_numbers_apart_as_linbpq_does() {
    let mut ui = make_text_ui();
    compose(&mut ui, "/N7LEM/SENT/1", "VK2DOT", "One", "a").await;
    compose(&mut ui, "/N7LEM/SENT/2", "VK2DOT", "Two", "b").await;
    compose(&mut ui, "/N7LEM/SENT/3", "VK2DOT", "Three", "c").await;
    let read = say(&mut ui, "R VK2DOT/2").await;
    let [Response::Output(two)] = &read[..] else { panic!("{read:?}") };
    assert_eq!(
        say(&mut ui, "K VK2DOT/1 VK2DOT/3").await,
        said("Message /VK2DOT/1 killed.\nMessage /VK2DOT/3 killed.\n")
    );
    assert_eq!(
        say(&mut ui, "R VK2DOT/1 VK2DOT/2 VK2DOT/3").await,
        said(format!(
            "Message /VK2DOT/1 has been killed.\n{two}Message /VK2DOT/3 has been killed.\n"
        ))
    );
    assert_eq!(
        say(&mut ui, "UNK VK2DOT/1 VK2DOT/3").await,
        said("Message /VK2DOT/1 restored.\nMessage /VK2DOT/3 restored.\n")
    );
}

#[tokio::test]
async fn a_listing_lines_its_columns_up_under_the_header() {
    let mut ui = make_text_ui();
    compose(&mut ui, "/N7LEM/SENT/1", "VK2DOT", "Test", "body").await;
    compose(&mut ui, "/N7LEM/SENT/2", "KZ2X", "Another", "body").await;
    assert_eq!(
        say(&mut ui, "L [all]").await,
        said(concat!(
            "   ID Typ Stat From       To         Subject\n",
            "    1 P   N    N7LEM      VK2DOT     Test\n",
            "    1 P   N    N7LEM      KZ2X       Another\n",
        ))
    );
}

#[tokio::test]
async fn date_is_today_or_so_many_days_from_it_and_a_selection_takes_it() {
    let mut ui = make_text_ui();
    let today = urf_mail::message::testing::NOW.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
    use jiff::ToSpan;
    let shown = |date: jiff::civil::Date| said(format!("{}\n", date.strftime("%Y%m%d")));
    assert_eq!(say(&mut ui, "date").await, shown(today));
    assert_eq!(say(&mut ui, "date -7").await, shown(today.checked_sub(7.days()).unwrap()));
    assert_eq!(say(&mut ui, "date 2").await, shown(today.checked_add(2.days()).unwrap()));

    compose(&mut ui, "/N7LEM/SENT/1", "VK2DOT", "Test", "body").await;
    assert_eq!(say(&mut ui, "l [since [date -1]]").await, say(&mut ui, "l [all]").await);
    assert_eq!(say(&mut ui, "l [since [date 1]]").await, said("No messages.\n"));
}

#[tokio::test]
async fn since_christmas_lists_in_january_the_messages_since_last_christmas() {
    let t = TestBbs::on("2024-01-10");
    for (subject, created) in [
        ("Advent", "2023-12-24T12:00:00Z"),
        ("Christmas", "2023-12-25T12:00:00Z"),
        ("New Year", "2024-01-01T12:00:00Z"),
    ] {
        let created = created.parse().unwrap();
        let new =
            message::testing::new_message(message::Type::Bulletin, "W1AW", "ALL", subject, created);
        t.stores.messages.create_message(new, "body").unwrap();
    }
    let mut ui = t.ui("N7LEM");
    let header = "   ID Typ Stat From       To         Subject\n";
    let christmas = "    2 B   N    W1AW       ALL        Christmas\n";
    let new_year = "    3 B   N    W1AW       ALL        New Year\n";
    assert_eq!(say(&mut ui, "L [SINCE 1225]").await, said([header, christmas, new_year].concat()));
    assert_eq!(say(&mut ui, "L [SINCE 0101]").await, said([header, new_year].concat()));
    assert_eq!(say(&mut ui, "L [SINCE 20241225]").await, said("No messages.\n"));
}

#[tokio::test]
async fn list_commands() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "L").await, said("No messages.\n"));
    compose(&mut ui, "/N7LEM/SENT/1", "N7LEM", "Test", "body").await;
    let listed = say(&mut ui, "L").await;
    assert_eq!(
        listed,
        said(concat!(
            "   ID Typ Stat From       To         Subject\n",
            "    1 P   N    N7LEM      N7LEM      Test\n",
        ))
    );
    assert_eq!(say(&mut ui, "L 1").await, listed);
    assert_eq!(say(&mut ui, "l [last 1]").await, listed);
    assert_eq!(say(&mut ui, "l [from n7lem]").await, listed);
    assert_eq!(say(&mut ui, "l [mine]").await, listed);
    assert_eq!(say(&mut ui, "L 5").await, said("No messages.\n"));
    for line in [
        "LM",
        "LN",
        "LB",
        "LB WX",
        "L> N7LEM",
        "L< N7LEM",
        "L@ NOAM",
        "LT",
        "LP",
        "LL 3",
        "LY",
        "LF",
        "l [and [mine] [older 30]]",
        "l [not [bulletins]]",
    ] {
        let responses = say(&mut ui, line).await;
        assert!(matches!(&responses[..], [Response::Output(_)]), "{line}: {responses:?}");
    }
    assert_eq!(
        say(&mut ui, "L>").await,
        said(
            "*** Usage: L[IST] [which] [/R[EVERSE]] [/L[AST]=int] [/TO=station] \
                 [/F[ROM]=station] [/A[T]=word] [/P[ERSONAL]] [/B[ULLETIN]=word] [/T[RAFFIC]]\n"
        )
    );
    assert_eq!(
        say(&mut ui, "l x").await,
        said("*** LIST: which takes a message list, not \"x\"\n")
    );
}

async fn as_if_unread(ui: &mut TextUi) {
    say(ui, "MARK SEEN [all] /DELETE").await;
    say(ui, "MARK SEEN SENT/1-9 /DELETE").await;
}

async fn three_bulletins(ui: &mut TextUi) {
    compose(ui, "/N7LEM/SENT/1", "/bulletin WX", "Rain", "wx").await;
    compose(ui, "/N7LEM/SENT/2", "/bulletin ALL", "Field Day", "all").await;
    compose(ui, "/N7LEM/SENT/3", "/bulletin WX", "Snow", "wx").await;
    as_if_unread(ui).await;
}

const RAIN: &str = "    1 B   N    N7LEM      WX         Rain\n";
const FIELD_DAY: &str = "    1 B   N    N7LEM      ALL        Field Day\n";
const SNOW: &str = "    2 B   N    N7LEM      WX         Snow\n";

fn listing(lines: &[&str]) -> Vec<Response> {
    let header = "   ID Typ Stat From       To         Subject\n";
    said(format!("{header}{}", lines.concat()))
}

#[tokio::test]
async fn a_bare_listing_is_what_is_new_in_the_current_area_until_it_is_read() {
    let mut ui = make_text_ui();
    three_bulletins(&mut ui).await;
    assert_eq!(say(&mut ui, "L").await, said("No messages.\n"), "the area is one's own");
    say(&mut ui, "AREA WX").await;
    assert_eq!(say(&mut ui, "L").await, listing(&[RAIN, SNOW]));
    assert_eq!(say(&mut ui, "L").await, listing(&[RAIN, SNOW]), "a listing marks nothing");
    assert_eq!(say(&mut ui, "L [new]").await, listing(&[RAIN, FIELD_DAY, SNOW]));

    say(&mut ui, "R 1").await;
    assert_eq!(say(&mut ui, "L").await, listing(&[SNOW]));
    say(&mut ui, "R [new]").await;
    assert_eq!(say(&mut ui, "L").await, said("No messages.\n"));
}

#[tokio::test]
async fn a_command_takes_the_messages_of_a_listing_in_the_order_the_listing_shows_them() {
    let mut ui = make_text_ui();
    three_bulletins(&mut ui).await;
    say(&mut ui, "AREA WX").await;
    say(&mut ui, "R 1 2").await;
    let read = async |ui: &mut TextUi, line: &str| {
        let answer = say(ui, line).await;
        let [Response::Output(text)] = &answer[..] else { panic!("{line}: {answer:?}") };
        text.clone()
    };
    let rain = read(&mut ui, "R 1").await;
    let snow = read(&mut ui, "R 2").await;
    let oldest_first = bstr::concat([&rain, &snow]);
    let newest_first = bstr::concat([&snow, &rain]);
    for (line, shown) in [
        ("R [L 1-2]", &oldest_first),
        ("R [LR]", &newest_first),
        ("R [LIST /LAST=2 /REVERSE]", &newest_first),
        ("R [LIST [LR]]", &newest_first),
        ("R [LAST 2 [LR]]", &newest_first),
        ("R [LAST 1 [LR]]", &rain),
        ("R [LIST [LR] /LAST=1]", &rain),
        ("R [LIST [LR] /REVERSE]", &oldest_first),
        ("R [AND [LR] [BULLETINS]]", &newest_first),
        ("R [AND [BULLETINS] [LR]]", &newest_first),
        ("R [AND [LAST 1 [LR]] [ALL]]", &rain),
        ("R [AND [LR] [NOT [LAST 1 [LR]]]]", &snow),
    ] {
        assert_eq!(read(&mut ui, line).await, shown.as_bstr(), "{line}");
    }
    assert_eq!(say(&mut ui, "MARK TODO [LAST 1 [LR]]").await, said("1 added to todo.\n"));
    assert_eq!(read(&mut ui, "R [SEQUENCE TODO]").await, rain);
    let listed = say(&mut ui, "LR").await;
    assert_eq!(say(&mut ui, "L [LR]").await, listed);
    assert_eq!(
        say(&mut ui, "K [LR]").await,
        said("Message /WX/2 killed.\nMessage /WX/1 killed.\n")
    );
}

#[tokio::test]
async fn no_other_listing_changes_what_a_bare_one_shows() {
    let mut ui = make_text_ui();
    three_bulletins(&mut ui).await;
    say(&mut ui, "AREA WX").await;
    say(&mut ui, "R 1").await;
    for (line, shown) in [
        ("LR", listing(&[SNOW, RAIN])),
        ("L 1-2", listing(&[RAIN, SNOW])),
        ("LM", said("No messages.\n")),
    ] {
        assert_eq!(say(&mut ui, line).await, shown, "{line}");
        assert_eq!(say(&mut ui, "L").await, listing(&[SNOW]), "after {line}");
    }
}

#[tokio::test]
async fn mark_adds_messages_to_a_sequence_and_takes_them_out() {
    let mut ui = make_text_ui();
    three_bulletins(&mut ui).await;
    assert_eq!(say(&mut ui, "MARK").await, said("No sequences.\n"));
    assert_eq!(say(&mut ui, "MARK TODO WX/1-2").await, said("2 added to todo.\n"));
    assert_eq!(say(&mut ui, "MARK todo ALL/1 WX/2").await, said("1 added to todo.\n"));
    assert_eq!(say(&mut ui, "MARK SEEN WX/2").await, said("1 added to seen.\n"));
    assert_eq!(
        say(&mut ui, "MARK").await,
        said(concat!(
            "/ALL         todo           1\n",
            "/WX          seen           1\n",
            "/WX          todo           2\n"
        ))
    );
    assert_eq!(say(&mut ui, "MARK TODO WX/2 /DELETE").await, said("1 taken from todo.\n"));
    assert_eq!(say(&mut ui, "MARK TODO WX/2 /D").await, said("0 taken from todo.\n"));
    assert_eq!(say(&mut ui, "L [sequence todo]").await, listing(&[RAIN, FIELD_DAY]));
    assert_eq!(say(&mut ui, "L [and [seq todo] [bulletins WX]]").await, listing(&[RAIN]));
    assert_eq!(say(&mut ui, "MARK TODO [seq todo] /D").await, said("2 taken from todo.\n"));
    assert_eq!(say(&mut ui, "MARK").await, said("/WX          seen           1\n"));
}

#[tokio::test]
async fn a_message_marked_seen_is_not_new_until_it_is_taken_out() {
    let mut ui = make_text_ui();
    three_bulletins(&mut ui).await;
    say(&mut ui, "AREA WX").await;
    assert_eq!(say(&mut ui, "MARK SEEN [bulletins WX]").await, said("2 added to seen.\n"));
    assert_eq!(say(&mut ui, "L [new]").await, listing(&[FIELD_DAY]));
    assert_eq!(say(&mut ui, "MARK SEEN [all]").await, said("1 added to seen.\n"));
    assert_eq!(say(&mut ui, "L [new]").await, said("No messages.\n"));
    assert_eq!(say(&mut ui, "MARK SEEN 2 /DELETE").await, said("1 taken from seen.\n"));
    assert_eq!(say(&mut ui, "L").await, listing(&[SNOW]));
}

#[tokio::test]
async fn a_mark_without_messages_or_a_name_that_can_be_one_is_refused() {
    const NOT_A_NAME: &str = "a sequence's name is a letter followed by letters and digits, not";
    let mut ui = make_text_ui();
    three_bulletins(&mut ui).await;
    let usage = said("*** Usage: MARK [name] [which...] [/D[ELETE]]\n");
    assert_eq!(say(&mut ui, "MARK TODO").await, usage);
    assert_eq!(say(&mut ui, "MARK TODO /DELETE").await, usage);
    assert_eq!(say(&mut ui, "MARK /DELETE").await, usage);
    assert_eq!(say(&mut ui, "MARK 1 3").await, said(format!("*** MARK: {NOT_A_NAME} \"1\"\n")));
    assert_eq!(
        say(&mut ui, "MARK NEW 3").await,
        said("*** MARK: new is every message not in seen, and cannot name a sequence\n")
    );
    assert_eq!(
        say(&mut ui, "L [sequence to-do]").await,
        said(format!("*** SEQUENCE: {NOT_A_NAME} \"to-do\"\n"))
    );
    assert_eq!(say(&mut ui, "MARK").await, said("No sequences.\n"));
}

#[tokio::test]
async fn the_categories_say_how_many_messages_are_in_each_and_how_many_are_new() {
    let mut ui = make_text_ui();
    three_bulletins(&mut ui).await;
    say(&mut ui, "R WX/1 ALL/1").await;
    assert_eq!(
        say(&mut ui, "LC").await,
        said(concat!("/ALL           1     0\n", "/WX            2     1\n"))
    );
}

#[tokio::test]
async fn unknown_command() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "XYZZY").await, said("*** Unknown command: XYZZY\n"));
}

#[tokio::test]
async fn a_profile_command_with_no_value_says_the_current_one() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "N").await, said("Name is not set\n"));
    assert_eq!(say(&mut ui, "Q").await, said("QTH is not set\n"));
    assert_eq!(
        say(&mut ui, "HO").await,
        said("HomeBBS is not set\nHierarchical address is not set\n")
    );
    assert_eq!(say(&mut ui, "Z").await, said("ZIP is not set\n"));
    say(&mut ui, "N Dan Cross").await;
    say(&mut ui, "Q Sydney, NSW").await;
    say(&mut ui, "HO VK2DOT").await;
    say(&mut ui, "Z 2000").await;
    assert_eq!(say(&mut ui, "NAME").await, said("Name is Dan Cross\n"));
    assert_eq!(say(&mut ui, "QTH").await, said("QTH is Sydney, NSW\n"));
    assert_eq!(
        say(&mut ui, "HOMEBBS").await,
        said("HomeBBS is VK2DOT\nHierarchical address is not set\n")
    );
    assert_eq!(say(&mut ui, "ZIP").await, said("ZIP is 2000\n"));
}

#[tokio::test]
async fn the_profile_commands_store_what_they_are_given() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "NAME John Smith").await, said("Name updated.\n"));
    assert_eq!(say(&mut ui, "NA Test").await, said("Name updated.\n"));
    assert_eq!(
        say(&mut ui, "HO W1AW").await,
        said("Profile updated.\nHomeBBS is W1AW\nHierarchical address is not set\n")
    );
    assert_eq!(say(&mut ui, "QTH New York City").await, said("QTH updated.\n"));
    assert_eq!(say(&mut ui, "ZIP 10001").await, said("ZIP updated.\n"));
    for line in ["PR", "PROFILE"] {
        let profile = say(&mut ui, line).await;
        assert!(
            matches!(&profile[..], [Response::Output(text)] if text.contains_str("Call:")),
            "{profile:?}"
        );
    }

    let looked_up = say(&mut ui, "INFO N7LEM").await;
    let [Response::Output(shown)] = &looked_up[..] else { panic!("{looked_up:?}") };
    assert!(shown.contains_str("N7LEM"), "{shown}");
    assert!(shown.contains_str("Test"), "the name it was given: {shown}");
    assert!(shown.contains_str("W1AW"), "the home BBS it was given: {shown}");
    assert!(shown.contains_str("New York City"), "the QTH it was given: {shown}");
    assert!(shown.contains_str("10001"), "the zip it was given: {shown}");
}

const BOTH: &str = "HOMEBBS KZ2X.AMPR.ORG /HIER=KZ2X.#EMA.MA.USA.NOAM";

#[tokio::test]
async fn homebbs_takes_a_home_bbs_and_a_hierarchical_address_and_shows_both() {
    let mut ui = make_text_ui();
    assert_eq!(
        say(&mut ui, BOTH).await,
        said(
            "Profile updated.\nHomeBBS is KZ2X.AMPR.ORG\n\
             Hierarchical address is KZ2X.#EMA.MA.USA.NOAM\n"
        )
    );
    assert_eq!(
        say(&mut ui, "HOMEBBS").await,
        said("HomeBBS is KZ2X.AMPR.ORG\nHierarchical address is KZ2X.#EMA.MA.USA.NOAM\n")
    );
}

#[tokio::test]
async fn homebbs_with_a_hierarchical_address_alone_leaves_the_home_bbs_as_it_is() {
    let mut ui = make_text_ui();
    say(&mut ui, "HOMEBBS KZ2X.AMPR.ORG").await;
    assert_eq!(
        say(&mut ui, "HOMEBBS /HIER=KZ2X.#EMA.MA.USA.NOAM").await,
        said(
            "Profile updated.\nHomeBBS is KZ2X.AMPR.ORG\n\
             Hierarchical address is KZ2X.#EMA.MA.USA.NOAM\n"
        )
    );
}

#[tokio::test]
async fn a_home_bbs_that_is_a_hierarchical_address_is_taken_for_both() {
    let mut ui = make_text_ui();
    assert_eq!(
        say(&mut ui, "HOMEBBS KZ2X.#EMA.MA.USA.NOAM").await,
        said(
            "Profile updated.\nHomeBBS is KZ2X.#EMA.MA.USA.NOAM\n\
             Hierarchical address is KZ2X.#EMA.MA.USA.NOAM\n"
        )
    );
    assert_eq!(
        say(&mut ui, "HOMEBBS KZ2X.EU").await,
        said("Profile updated.\nHomeBBS is KZ2X.EU\nHierarchical address is KZ2X.EU\n"),
        "a hostname in the domain of a continent reads as an address"
    );
}

#[tokio::test]
async fn a_home_bbs_in_a_domain_that_is_no_area_is_not_taken_for_a_hierarchical_address() {
    let mut ui = make_text_ui();
    assert_eq!(
        say(&mut ui, "HOMEBBS KZ2X.AMPR.ORG").await,
        said("Profile updated.\nHomeBBS is KZ2X.AMPR.ORG\nHierarchical address is not set\n")
    );
}

#[tokio::test]
async fn the_qualifier_is_used_when_the_home_bbs_is_a_hierarchical_address_too() {
    let mut ui = make_text_ui();
    assert_eq!(
        say(&mut ui, "HOMEBBS KZ2X.EU /HIER=KZ2X.#EMA.MA.USA.NOAM").await,
        said(
            "Profile updated.\nHomeBBS is KZ2X.EU\n\
             Hierarchical address is KZ2X.#EMA.MA.USA.NOAM\n"
        )
    );
    assert_eq!(
        say(&mut ui, "HOMEBBS KZ2X.EU /HIER=").await,
        said("Profile updated.\nHomeBBS is KZ2X.EU\nHierarchical address is not set\n")
    );
}

#[tokio::test]
async fn a_new_home_bbs_leaves_the_hierarchical_address_and_shows_it() {
    let mut ui = make_text_ui();
    say(&mut ui, BOTH).await;
    assert_eq!(
        say(&mut ui, "HOMEBBS W1AW.AMPR.ORG").await,
        said(
            "Profile updated.\nHomeBBS is W1AW.AMPR.ORG\n\
             Hierarchical address is KZ2X.#EMA.MA.USA.NOAM\n"
        )
    );
}

#[tokio::test]
async fn nothing_after_the_sign_removes_the_hierarchical_address() {
    let mut ui = make_text_ui();
    say(&mut ui, BOTH).await;
    assert_eq!(
        say(&mut ui, "HOMEBBS /HIER=").await,
        said("Profile updated.\nHomeBBS is KZ2X.AMPR.ORG\nHierarchical address is not set\n")
    );
}

#[tokio::test]
async fn a_qualifier_that_is_no_hierarchical_address_is_refused_and_changes_nothing() {
    let mut ui = make_text_ui();
    say(&mut ui, BOTH).await;
    assert_eq!(
        say(&mut ui, "HOMEBBS W1AW /HIER=W1AW.AMPR.ORG").await,
        said(
            "*** HOMEBBS: /HIER takes a hierarchical address such as KZ2X.#EMA.MA.USA.NOAM, \
             not \"W1AW.AMPR.ORG\"\n"
        )
    );
    assert_eq!(
        say(&mut ui, "HOMEBBS /HIER").await,
        said("*** Usage: HO[MEBBS] [bbs] [/H[IER]=word]\n"),
        "without the sign it does not remove the address"
    );
    assert_eq!(
        say(&mut ui, "HOMEBBS").await,
        said("HomeBBS is KZ2X.AMPR.ORG\nHierarchical address is KZ2X.#EMA.MA.USA.NOAM\n")
    );
}

#[tokio::test]
async fn a_home_bbs_that_was_changed_is_said_to_be_when_the_profile_cannot_be_read_back() {
    let (users, mut asked) = userd::test_util::client_withholding(&["Get"]);
    let mut ui = TestBbs::with(messagesd::test_util::served(), users).ui("N7LEM");
    let reaches_userd = async {
        assert_eq!(asked.recv().await.as_deref(), Some("Change"));
        assert_eq!(asked.recv().await.as_deref(), Some("Get"));
        tokio::time::pause();
    };
    let (responses, ()) = tokio::join!(say(&mut ui, "HOMEBBS KZ2X"), reaches_userd);
    assert_eq!(
        responses,
        [
            Response::Output("Profile updated.\n".into()),
            Response::Output("*** BBS: system error, please try again\n".into()),
        ]
    );
}

#[tokio::test]
async fn profile_and_info_show_the_home_bbs_and_the_hierarchical_address() {
    let mut ui = make_text_ui();
    say(&mut ui, "NAME Dan").await;
    say(&mut ui, BOTH).await;
    assert_eq!(
        say(&mut ui, "PROFILE").await,
        said(
            "Call: N7LEM\nName: Dan\nHomeBBS: KZ2X.AMPR.ORG\nHier: KZ2X.#EMA.MA.USA.NOAM\n\
             QTH: (not set)\nZIP: (not set)\n"
        )
    );
    for line in ["INFO N7LEM", "I@ KZ2X", "I@ KZ2X.AMPR.ORG", "IH MA.USA.NOAM", "IH AMPR.ORG"] {
        assert_eq!(
            say(&mut ui, line).await,
            said(concat!(
                "Callsign   Name             Home BBS         QTH              Zip\n",
                "N7LEM      Dan              KZ2X.AMPR.ORG    -                -\n",
                "           Hier: KZ2X.#EMA.MA.USA.NOAM\n",
            )),
            "{line}"
        );
    }
}

#[tokio::test]
async fn a_message_to_a_user_is_sent_to_the_hierarchical_address_they_gave() {
    let mut ui = make_text_ui();
    say(&mut ui, BOTH).await;
    assert_eq!(
        say(&mut ui, "SP N7LEM").await,
        said("Address @KZ2X.#EMA.MA.USA.NOAM added from HomeBBS\n")
    );
    assert_eq!(
        left_to_compose(&mut ui).dst,
        urf_mail::message::testing::station("N7LEM", "KZ2X.#EMA.MA.USA.NOAM")
    );
}

#[tokio::test]
async fn the_home_bbs_a_station_gave_answers_info_at() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "NAME Dan").await, said("Name updated.\n"));
    say(&mut ui, "HOMEBBS KZ2X").await;
    assert_eq!(
        say(&mut ui, "I@ KZ2X").await,
        said(
            "Callsign   Name             Home BBS         QTH              Zip\n\
                 N7LEM      Dan              KZ2X             -                -\n"
        ),
        "the White Pages is off; the profile is what this node knows"
    );
}

#[tokio::test]
async fn info_and_send_agree_on_a_home_bbs_that_only_the_white_pages_have() {
    let t = TestBbs::new();
    placed_by_the_white_pages(&t, "N7LEM", "W1AW").await;
    let mut ui = t.ui("N7LEM");
    assert_eq!(say(&mut ui, "NAME Dan").await, said("Name updated.\n"));
    assert_eq!(
        say(&mut ui, "INFO N7LEM").await,
        said(
            "Callsign   Name             Home BBS         QTH              Zip\n\
                 N7LEM      Dan              W1AW             -                -\n"
        )
    );
    assert_eq!(say(&mut ui, "SP N7LEM").await, said("Address @W1AW added from WP\n"));
}

#[tokio::test]
async fn a_station_this_node_knows_nothing_of_is_said_to_be_unknown() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "INFO VK2DOT").await, said("Nobody here by that name.\n"));
}

#[tokio::test]
async fn only_a_caller_who_has_proved_the_callsign_sets_its_password() {
    use tokio::sync::mpsc::error::TryRecvError;
    let (users, mut asked) = userd::test_util::client_withholding(&[]);
    let mut ui = TestBbs::with(messagesd::test_util::served(), users).ui("N7LEM");

    assert_eq!(
        say(&mut ui, "PASSWORD secret123").await,
        said(
            "*** PASSWORD: first prove your callsign with PASSWORD at the node, or log in by SSH\n"
        )
    );
    assert_eq!(asked.try_recv(), Err(TryRecvError::Empty));

    assert_eq!(say_as_proven(&mut ui, "N7LEM", "PA secret123").await, said("Password updated.\n"));
    assert_eq!(asked.try_recv(), Ok("SetPassword".to_owned()));
    assert_eq!(asked.try_recv(), Err(TryRecvError::Empty));
}

async fn said_when_userd_withholds(
    withheld: &'static [&'static str],
    line: &str,
) -> (Vec<Response>, u64) {
    let (users, mut asked) = userd::test_util::client_withholding(withheld);
    let mut ui = TestBbs::with(messagesd::test_util::served(), users).ui("N7LEM");
    let typed = tokio::time::Instant::now();
    let reaches_userd = async {
        assert_eq!(asked.recv().await.as_deref(), Some(withheld[0]));
        tokio::time::pause();
    };
    let (responses, ()) = tokio::join!(say_as_proven(&mut ui, "N7LEM", line), reaches_userd);
    (responses, typed.elapsed().as_secs())
}

#[tokio::test]
async fn a_password_that_userd_does_not_answer_within_thirty_seconds_may_still_be_set() {
    let (responses, seconds) =
        said_when_userd_withholds(&["SetPassword"], "PASSWORD secret123").await;
    assert_eq!(
        responses,
        said(
            "*** PASSWORD: userd did not answer; the change may still be made. \
             Check before trying again.\n"
        )
    );
    assert_eq!(seconds, 30);
}

#[tokio::test]
async fn a_name_that_userd_does_not_answer_within_thirty_seconds_may_still_be_changed() {
    let (responses, seconds) = said_when_userd_withholds(&["Change"], "NAME Hiram").await;
    assert_eq!(
        responses,
        said(
            "*** BBS: userd did not answer; the change may still be made. \
             Check before trying again.\n"
        )
    );
    assert_eq!(seconds, 30);
}

#[tokio::test]
async fn a_password_is_the_rest_of_the_line_as_typed() {
    let t = TestBbs::new();
    let auth = t.users.auth.clone();
    let mut ui = t.ui("N7LEM");

    assert_eq!(
        say_as_proven(&mut ui, "N7LEM", "PASSWORD The quick fox, 2 hops!").await,
        said("Password updated.\n")
    );
    use userd_client::auth::{Login, Refused};
    let operator = who("N7LEM");
    assert_eq!(
        auth.log_in("TEST", &operator, "The quick fox, 2 hops!").await.unwrap(),
        Ok(Login::default())
    );
    assert_eq!(auth.log_in("TEST", &operator, "The").await.unwrap(), Err(Refused::WrongPassword));
    assert_eq!(
        auth.log_in("TEST", &operator, "the quick fox, 2 hops!").await.unwrap(),
        Err(Refused::WrongPassword)
    );

    assert_eq!(say(&mut ui, "PASSWORD").await, said("*** Usage: PA[SSWORD] password\n"));
}

#[tokio::test]
async fn reading_someone_elses_message_is_refused_in_words() {
    let t = TestBbs::new();
    let hdr = message::New {
        msg_type: message::Type::Personal,
        from: urf_mail::message::testing::originator("W1AW"),
        dst: urf_mail::message::testing::station("K1ABC", ""),
        bid: None,
        subject: "Theirs".into(),
        created: jiff::Timestamp::UNIX_EPOCH,
        attachments: Vec::new(),
        held: false,
    };
    t.stores.messages.create_message(hdr, "secret").unwrap();
    let mut ui = t.ui("N7LEM");

    assert_eq!(say(&mut ui, "R K1ABC/1").await, said("Not authorized to read this message.\n"));
    assert_eq!(say(&mut ui, "R K1ABC/2").await, said("Message /K1ABC/2 not found.\n"));
}

#[tokio::test]
async fn a_macro_composes_the_bbs_commands() {
    let mut ui = make_text_ui();
    compose(&mut ui, "/N7LEM/SENT/1", "N7LEM", "One", "body").await;
    compose(&mut ui, "/N7LEM/SENT/2", "N7LEM", "Two", "body").await;
    assert_eq!(
        say(&mut ui, "def sw*eep /d*ays:int=30").await,
        vec![Response::Output("Defining SWEEP; end ends it\n".into())]
    );
    for line in ["l [and [mine] [not [older [days]]]]", "k [mine]"] {
        assert_eq!(say(&mut ui, line).await, vec![], "{line} should want another line");
    }
    assert_eq!(say(&mut ui, "end").await, said("SWEEP defined\n"));
    let swept = say(&mut ui, "sweep /days=7").await;
    let [Response::Output(listing), Response::Output(killed)] = &swept[..] else {
        panic!("{swept:?}")
    };
    assert!(listing.contains_str("One") && listing.contains_str("Two"), "{listing}");
    assert_eq!(killed, "Message /N7LEM/1 killed.\nMessage /N7LEM/2 killed.\n");
    assert_eq!(say(&mut ui, "end").await, said("*** end outside a definition\n"));
    say(&mut ui, "def n*oop").await;
    assert_eq!(say(&mut ui, "/b").await, said("*** Unknown command: /b\n"), "a body line");
    assert_eq!(say(&mut ui, "lm").await, vec![], "a body line, not a listing");
    assert_eq!(say(&mut ui, "end").await, said("NOOP defined\n"));
    let help = say(&mut ui, "h").await;
    let [Response::Output(text)] = &help[..] else { panic!("{help:?}") };
    assert!(text.contains_str("Macros:\n") && text.contains_str("  SW[EEP]"), "{text}");
}

#[tokio::test]
async fn a_command_in_a_body_is_not_a_parameter_of_the_macro_that_called_it() {
    let mut ui = make_text_ui();
    for n in 1..=3 {
        compose(&mut ui, &format!("/N7LEM/SENT/{n}"), "N7LEM", "Test", "body").await;
    }
    for line in ["def cl*ean which:msglist", "kill [which]", "end"] {
        say(&mut ui, line).await;
    }
    for line in ["def ti*dy kill:msglist", "clean [kill]", "end"] {
        say(&mut ui, line).await;
    }
    assert_eq!(
        say(&mut ui, "tidy 1-3").await,
        said("Message /N7LEM/1 killed.\nMessage /N7LEM/2 killed.\nMessage /N7LEM/3 killed.\n")
    );
}

#[tokio::test]
async fn a_truncated_command_in_a_body_is_not_the_parameter_of_the_same_name() {
    let mut ui = make_text_ui();
    compose(&mut ui, "/N7LEM/SENT/1", "N7LEM", "Test", "body").await;
    for line in ["def ti*dy kill:msglist", "k [kill]", "end"] {
        say(&mut ui, line).await;
    }
    assert_eq!(say(&mut ui, "tidy 1").await, said("Message /N7LEM/1 killed.\n"));
}

#[tokio::test]
async fn a_macro_goes_on_after_send_and_leaves_the_message_to_collect() {
    let mut ui = make_text_ui();
    for line in ["def beg*in", "s VK2DOT", "version", "end"] {
        say(&mut ui, line).await;
    }
    assert_eq!(
        say(&mut ui, "begin").await,
        said(format!("ubbnode {}\n", env!("CARGO_PKG_VERSION")))
    );
    assert_eq!(left_to_compose(&mut ui).dst, urf_mail::message::testing::station("VK2DOT", ""));
}

#[tokio::test]
async fn a_message_that_a_macro_begins_as_an_argument_is_not_collected() {
    let mut ui = make_text_ui();
    for line in ["def beg*in", "s VK2DOT", "mine", "end"] {
        say(&mut ui, line).await;
    }
    assert_eq!(say(&mut ui, "k [begin]").await, said("No messages.\n"));
    assert!(ui.to_collect().is_none(), "KILL took the value of the macro's last line");
}

#[tokio::test]
async fn dd_and_ddu_hand_the_session_to_didadit() {
    use crate::session::mode::didadit::Transfer;
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "DD notes.txt").await, said("Message notes.txt not found.\n"));
    assert_eq!(
        say(&mut ui, "DDU").await,
        vec![
            Response::Output("Send your file over DIDADIT.\n".into()),
            Response::Transition(Next::Didadit(Box::new(Transfer::Upload))),
        ]
    );
    assert_eq!(say(&mut ui, "DD").await, said("*** Usage: DD file\n"));
}

#[tokio::test]
async fn the_welcome_counts_one_message_in_the_singular() {
    let mut ui = make_text_ui();
    let sid = format!("[ubb-{}-FHB$]", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        ui.welcome(Proven::Nothing).await,
        format!("{sid}\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n")
    );
    compose(&mut ui, "/N7LEM/SENT/1", "N7LEM", "One", "the first").await;
    assert_eq!(
        ui.welcome(Proven::Nothing).await,
        format!("{sid}\nWelcome to the BBS, N7LEM.\n1 message, 1 new for you.\n")
    );
    compose(&mut ui, "/N7LEM/SENT/2", "N7LEM", "Two", "the second").await;
    assert_eq!(
        ui.welcome(Proven::Nothing).await,
        format!("{sid}\nWelcome to the BBS, N7LEM.\n2 messages, 2 new for you.\n")
    );
}

#[tokio::test]
async fn sysop_welcome() {
    let ui = make_text_ui();
    assert_eq!(
        ui.welcome(Proven::Callsign(Role::Sysop.into())).await,
        format!(
            "[ubb-{}-FHB$]\nWelcome to the BBS, N7LEM [Sysop].\n0 messages, 0 new for you.\n",
            env!("CARGO_PKG_VERSION")
        )
    );
}

#[tokio::test]
async fn the_prompt_is_a_line_ending_in_the_angle_bracket_linbpq_waits_for_for_a_partner() {
    let t = TestBbs::new();
    assert_eq!(t.ui("N7LEM").prompt(), "N7LEM BBS> ");
    let partner = Some(Offer::to(None));
    assert_eq!(t.ui_for("N7LEM", partner).prompt(), "N7LEM BBS>\n");
}

#[tokio::test]
async fn a_forwarding_partners_welcome_opens_with_the_sid_it_is_offered() {
    let offer = urf_forward::fbb::sid::parse_sid("[ubb-0.1.0-FHB12$]").unwrap();
    let partner = Some(Offer { sid: offer, ..Offer::to(None) });
    let welcome = TestBbs::new().ui_for("N7LEM", partner).welcome(Proven::Nothing).await;
    let sid = format!("[ubb-{}-FHB12$]\n", env!("CARGO_PKG_VERSION"));
    assert!(welcome.starts_with(&sid), "got: {welcome}");
}

#[tokio::test]
async fn the_sid_a_forward_session_announces_is_one_we_recognize() {
    let session = urf_forward::session::LinePhase::AwaitingSid(
        urf_forward::session::AwaitingSid::new_outgoing(
            &urf_config::ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap()),
            Vec::new(),
        ),
    );
    let (_, next) = session.process_line(&urf_forward::fbb::Line::new("[FBB-7.0.10-FHB$]"));
    let urf_forward::session::Transition::Line(prompted) = next else {
        panic!("a SID leaves the session waiting for the prompt: {next:?}");
    };
    let (actions, _) = prompted.process_line(&urf_forward::fbb::Line::new("W1AW BBS>"));
    let urf_forward::session::FwdAction::Send(bytes) = &actions[0] else {
        panic!("the first thing a forward session does is announce itself: {actions:?}");
    };
    let sid = String::from_utf8_lossy(bytes);
    assert!(
        urf_forward::fbb::sid::parse_sid(sid.trim()).is_some(),
        "a peer would not know this for a SID: {sid:?}"
    );
}

#[tokio::test]
async fn operator_calls_the_talk_service_and_names_no_port() {
    let talk = urf::station::testing::id("N7LEM-6");
    let config = BbsConfig { operator: Some(talk) };
    let t = TestBbs::configured(config);
    let mut ui = t.ui("N7LEM");
    assert_eq!(
        say(&mut ui, "OPERATOR").await,
        [
            Response::Output("Asking for a person at N7LEM-6...\n".into()),
            Response::Transition(crate::session::mode::Next::Call(urf::transport::Called::Ax25 {
                port: None,
                dst: talk,
                via: Vec::new(),
            })),
        ]
    );
}

#[tokio::test]
async fn send_to_an_email_address_is_refused_without_an_isp_gateway() {
    let mut ui = make_text_ui();
    assert_eq!(
        say(&mut ui, "SP SMTP:John.Doe@Example.com").await,
        said("*** Internet mail is not configured on this BBS\n")
    );
    assert!(ui.to_collect().is_none(), "nothing is left to compose");
}

#[tokio::test]
async fn send_to_user_at_domain_is_a_station_at_a_bbs() {
    let mut ui = make_text_ui();
    say(&mut ui, "SP user@example.com").await;
    assert_eq!(
        left_to_compose(&mut ui).dst,
        urf_mail::message::testing::station("USER", "EXAMPLE.COM")
    );
}

#[tokio::test]
async fn send_to_an_email_address_composes_one_when_the_isp_gateway_runs() {
    let mut ui = with_isp_gateway().ui("N7LEM");
    assert!(say(&mut ui, "SP SMTP:John.Doe@Example.com").await.is_empty());
    assert_eq!(
        left_to_compose(&mut ui).dst,
        message::Destination::Email("John.Doe@Example.com".parse().unwrap())
    );
}

const NOT_PROVED: &str =
    "*** You have not proved who you are, so you may not send mail to the Internet\n";

fn with_isp_gateway() -> TestBbs {
    TestBbs::beside(Some(Gateway { bbs: message::At::new("ampr.org") }))
}

#[tokio::test]
async fn send_to_an_email_address_is_refused_to_a_telnet_caller_who_proved_nothing() {
    let mut ui = with_isp_gateway().ui("N7LEM");
    let mut state = session_over(Protocol::Telnet, "N7LEM", Proven::Nothing);
    assert_eq!(say_in(&mut ui, &mut state, "SP SMTP:ann@example.org").await, said(NOT_PROVED));
    assert!(ui.to_collect().is_none(), "nothing is left to compose");
}

#[tokio::test]
async fn mail_at_the_bbs_that_the_gateway_carries_is_refused_to_a_telnet_caller_who_proved_nothing()
{
    let mut ui = with_isp_gateway().ui("N7LEM");
    let mut state = session_over(Protocol::Telnet, "N7LEM", Proven::Nothing);
    assert_eq!(say_in(&mut ui, &mut state, "SP VK2DOT @ AMPR.ORG").await, said(NOT_PROVED));
    assert!(ui.to_collect().is_none(), "nothing is left to compose");
}

#[tokio::test]
async fn mail_to_a_user_whose_home_bbs_the_gateway_carries_is_refused_to_who_proved_nothing() {
    let t = with_isp_gateway();
    say(&mut t.ui("N7LEM"), "HOMEBBS AMPR.ORG").await;
    let lunch = urf_mail::message::testing::new_message(
        message::Type::Personal,
        "N7LEM",
        "N7LEM",
        "Lunch",
        urf_mail::message::testing::NOW,
    );
    t.stores.messages.create_message(lunch, "noon").unwrap();

    let mut ui = t.ui("N7LEM");
    let mut state = session_over(Protocol::Telnet, "N7LEM", Proven::Nothing);
    for line in ["SP N7LEM", "SR 1", "SC 1 N7LEM", "DDU"] {
        assert_eq!(say_in(&mut ui, &mut state, line).await, said(NOT_PROVED), "{line}");
        assert!(ui.to_collect().is_none(), "{line} leaves nothing to compose");
    }
    assert_eq!(t.messages.message_count().await.unwrap(), 1);

    assert_eq!(
        say(&mut ui, "SC 1 N7LEM").await,
        said("Address @AMPR.ORG added from HomeBBS\nMessage /N7LEM/SENT/2 saved.\n")
    );
    let copy = t.messages.get_header(message::Id(2), Requester::Station).await.unwrap();
    assert_eq!(copy.dst, urf_mail::message::testing::station("N7LEM", "AMPR.ORG"));
}

#[tokio::test]
async fn a_caller_over_the_air_may_send_to_the_bbs_that_the_gateway_carries() {
    let mut ui = with_isp_gateway().ui("N7LEM");
    assert!(say(&mut ui, "SP VK2DOT @ AMPR.ORG").await.is_empty());
    assert_eq!(
        left_to_compose(&mut ui).dst,
        urf_mail::message::testing::station("VK2DOT", "AMPR.ORG")
    );
}

#[tokio::test]
async fn a_telnet_caller_who_proves_the_callsign_in_the_session_may_send_to_an_email_address() {
    let mut ui = with_isp_gateway().ui("N7LEM");
    let mut state = session_over(Protocol::Telnet, "N7LEM", Proven::Nothing);
    state.proven = Proven::Callsign(Roles::default());
    assert!(say_in(&mut ui, &mut state, "SP SMTP:ann@example.org").await.is_empty());
    assert_eq!(left_to_compose(&mut ui).dst.to_bstring(), "SMTP:ann@example.org");
}

#[tokio::test]
async fn a_telnet_caller_who_proved_nothing_may_send_to_a_station() {
    let mut ui = with_isp_gateway().ui("N7LEM");
    let mut state = session_over(Protocol::Telnet, "N7LEM", Proven::Nothing);
    assert!(say_in(&mut ui, &mut state, "SP VK2DOT").await.is_empty());
    assert_eq!(left_to_compose(&mut ui).dst, urf_mail::message::testing::station("VK2DOT", ""));
}

fn email_arrives_for_n7lem(t: &TestBbs) {
    let email = urf_mail::message::testing::new_message(
        message::Type::Personal,
        "SMTP:ann@example.org",
        "N7LEM",
        "Hello",
        urf_mail::message::testing::NOW,
    );
    t.stores.messages.create_message(email, "body").unwrap();
}

#[tokio::test]
async fn a_reply_to_an_email_address_is_refused_without_an_isp_gateway() {
    let t = TestBbs::new();
    email_arrives_for_n7lem(&t);
    let mut ui = t.ui("N7LEM");
    assert_eq!(
        say(&mut ui, "REPLY 1").await,
        said("*** Internet mail is not configured on this BBS\n")
    );
    assert!(ui.to_collect().is_none(), "nothing is left to compose");
}

#[tokio::test]
async fn a_reply_to_an_email_address_is_refused_to_a_telnet_caller_who_proved_nothing() {
    let t = with_isp_gateway();
    email_arrives_for_n7lem(&t);
    let mut ui = t.ui("N7LEM");
    let mut state = session_over(Protocol::Telnet, "N7LEM", Proven::Nothing);
    assert_eq!(say_in(&mut ui, &mut state, "REPLY N7LEM/1").await, said(NOT_PROVED));
    assert!(ui.to_collect().is_none(), "nothing is left to compose");
}

#[tokio::test]
async fn a_sysop_holds_and_releases_messages_as_linbpq_answers() {
    let mut ui = make_text_ui();
    compose(&mut ui, "/N7LEM/SENT/1", "VK2DOT", "One", "body").await;
    compose(&mut ui, "/N7LEM/SENT/2", "VK2DOT", "Two", "body").await;
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "HOLD VK2DOT/1").await,
        said("Message /VK2DOT/1 held\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "HOLD VK2DOT/1,9").await,
        said("Message /VK2DOT/1 was already held\nMessage /VK2DOT/9 not found.\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "UH VK2DOT/1 VK2DOT/2").await,
        said("Message /VK2DOT/1 Unheld\nMessage /VK2DOT/2 was not held\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "HOLD VK2DOT/1-2").await,
        said("Message /VK2DOT/1 held\nMessage /VK2DOT/2 held\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "UH ALL").await,
        said("Message /VK2DOT/1 Unheld\nMessage /VK2DOT/2 Unheld\n")
    );
    assert_eq!(say_as_sysop(&mut ui, "N7LEM", "UH ALL").await, said("No messages.\n"));
}

#[tokio::test]
async fn a_user_who_is_not_the_sysop_has_no_hold_or_unhold() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "HOLD 1").await, said("*** Unknown command: HOLD\n"));
    assert_eq!(say(&mut ui, "UH 1").await, said("*** Unknown command: UH\n"));
}

#[tokio::test]
async fn a_sysop_starts_forwarding_to_a_partner_now_as_linbpq_answers() {
    let started = std::sync::Arc::new(messagesd::test_util::Started::default());
    let station = messagesd::Station {
        mail: mail_with_w1aw(),
        program: started.clone(),
        ..messagesd::test_util::station(&urf::station::testing::id("N7LEM"))
    };
    let t = TestBbs::over(served_as(stores(), station));
    let mut ui = t.ui("N7LEM");
    assert_eq!(say_as_sysop(&mut ui, "N7LEM", "FWD W1AW NOW").await, said("Forwarding Started\n"));
    assert_eq!(say_as_sysop(&mut ui, "N7LEM", "FWD W1AW NOW").await, said("Already Connected\n"));
    assert_eq!(started.partners(), [w1aw().id]);
    t.forward.stop_forwarding().await.unwrap();
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "FWD W1AW NOW").await,
        said("Start Forwarding failed: the station is shutting down\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "fwd k1abc now").await,
        said("BBS K1ABC not found\n")
    );
}

#[tokio::test]
async fn a_sysop_queues_messages_for_a_partner_by_hand() {
    let mut ui = make_text_ui();
    compose(&mut ui, "/N7LEM/SENT/1", "VK2DOT", "One", "body").await;
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "FWD W1AW SEND VK2DOT/1 VK2DOT/9").await,
        said("Message /VK2DOT/1 queued for W1AW\nMessage /VK2DOT/9 not found.\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "FWD K1ABC SEND 1").await,
        said("BBS K1ABC not found\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "FWD W1AW SEND").await,
        said("*** Usage: FWD partner action [which...]\n")
    );
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "FWD W1AW NOW 1").await,
        said("*** Usage: FWD partner action [which...]\n")
    );
}

#[tokio::test]
async fn a_sysop_is_told_why_a_message_is_not_queued_for_a_partner() {
    let t = TestBbs::new();
    let ann = message::Destination::Email("ann@example.org".parse().unwrap());
    let from_n7lem = |to, subject| {
        let now = urf_mail::message::testing::NOW;
        urf_mail::message::testing::new_message(message::Type::Personal, "N7LEM", to, subject, now)
    };
    let to_ann = message::New { dst: ann, ..from_n7lem("K1ABC", "Hello") };
    t.stores.messages.create_message(to_ann, "body").unwrap();
    let offer = message::New { held: true, ..from_n7lem("VK2DOT", "Offer") };
    t.stores.messages.create_message(offer, "body").unwrap();
    assert_eq!(
        say_as_sysop(&mut t.ui("N7LEM"), "N7LEM", "FWD W1AW SEND /N7LEM/SENT/1 /VK2DOT/1").await,
        said(
            "Message /N7LEM/SENT/1 is addressed to the Internet, so it is not queued for W1AW\n\
             Message /VK2DOT/1 is held, so it is not queued for W1AW\n"
        )
    );
}

#[tokio::test]
async fn a_sysop_reroutes_the_messages_not_yet_sent_as_linbpq_answers() {
    let mut ui = make_text_ui();
    assert_eq!(say_as_sysop(&mut ui, "N7LEM", "REROUTEMSGS").await, said("Ok\n"));
    assert_eq!(say_as_sysop(&mut ui, "N7LEM", "reroute").await, said("Ok\n"));
    let mut user = make_text_ui();
    assert_eq!(say(&mut user, "REROUTEMSGS").await, said("*** Unknown command: REROUTEMSGS\n"));
}

#[tokio::test]
async fn help_with_a_command_says_its_usage_and_help() {
    let mut ui = make_text_ui();
    assert_eq!(
        say(&mut ui, "? READ").await,
        said(
            "R[EAD] which...\n  Read messages, by number or by the #serial that the beacon gives\n"
        )
    );
    assert_eq!(say(&mut ui, "HELP SP").await, said("SP stands for send /personal\n"));
    assert_eq!(say(&mut ui, "HELP XYZZY").await, said("*** Unknown command: XYZZY\n"));
}

#[tokio::test]
async fn a_message_sent_from_the_bbs_is_in_messagesd_and_is_listed_read_and_killed_there() {
    let t = TestBbs::new();
    let messages = t.messages.clone();
    let mut ui = t.ui("N7LEM");
    compose(&mut ui, "/N7LEM/SENT/1", "VK2DOT", "Net tonight", "1900 local").await;

    let sent = messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!((sent.subject, sent.killed), ("Net tonight".into(), false));
    assert_eq!(sent.dst, urf_mail::message::testing::station("VK2DOT", ""));
    assert_eq!(messages.read_body(message::Id(1), Requester::Station).await.unwrap(), "1900 local");

    assert_eq!(
        say(&mut ui, "L VK2DOT/1").await,
        said(concat!(
            "   ID Typ Stat From       To         Subject\n",
            "    1 P   N    N7LEM      VK2DOT     Net tonight\n",
        ))
    );
    let read = say(&mut ui, "R VK2DOT/1").await;
    let [Response::Output(text)] = &read[..] else { panic!("{read:?}") };
    assert!(text.contains_str("1900 local"), "{text}");

    assert_eq!(say(&mut ui, "K VK2DOT/1").await, said("Message /VK2DOT/1 killed.\n"));
    assert!(messages.get_header(message::Id(1), Requester::Station).await.unwrap().killed);
}

fn without_messagesd() -> TestBbs {
    let dir = tempfile::tempdir().unwrap();
    let nowhere = urf::dial::Address::Unix(dir.path().join("messagesd.sock"));
    let client = messagesd_client::Client::at(&nowhere);
    TestBbs::over(Served { client, stores: stores() })
}

#[tokio::test]
async fn the_welcome_says_so_when_messagesd_cannot_be_reached() {
    let mut mode = LineMode::new(without_messagesd().ui("N7LEM"));
    let mut io = MockIo::with_input(vec!["/B"]);
    mode.run(io.tty(), &mut session_of("N7LEM", Proven::Nothing)).await;
    assert_eq!(
        io.take_output().await,
        [
            "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n\
             *** BBS: system error, please try again\n",
            "N7LEM BBS> "
        ]
    );
}

#[tokio::test]
async fn a_command_says_so_when_messagesd_cannot_be_reached() {
    let mut ui = without_messagesd().ui("N7LEM");

    assert_eq!(say(&mut ui, "L 1").await, said("*** BBS: system error, please try again\n"));
}

fn message_to_k1abc() -> Composition {
    let dst = urf_mail::message::testing::station("K1ABC", "");
    Composition { kind: message::Type::Personal, dst, subject: None }
}

#[tokio::test]
async fn a_message_that_is_not_stored_is_said_to_be_lost() {
    let mut ui = without_messagesd().ui("N7LEM");

    assert_eq!(
        ui.store_message(&message_to_k1abc(), "Hi", "Hello", Caller::OverTheAir).await,
        said("*** System error: the message was not stored and must be written again.\n")
    );
}

#[tokio::test]
async fn a_stored_message_is_said_to_be_stored_when_its_places_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let served = served_in(dir.path(), &urf::station::testing::id("N7LEM"));
    make_places_unreadable(dir.path());
    let stores = served.stores.clone();
    let mut ui = TestBbs::over(served).ui("N7LEM");

    let answer = ui.store_message(&message_to_k1abc(), "Hi", "Hello", Caller::OverTheAir).await;

    assert_eq!(answer, said("Message saved.\n"));
    let stored = stores.messages.get_header(message::Id(1)).unwrap().unwrap();
    assert_eq!(stored.subject.as_bstr(), "Hi");
}
