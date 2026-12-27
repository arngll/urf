// SPDX-License-Identifier: ISC

use jiff::SignedDuration;
use urf_mail::message::Type;
use urf_mail::message::testing::{NOW, new_message};
use userd_client::auth::Roles;

use super::*;
use crate::bbs::traffic::{DEFINITIONS, TrafficCommands};
use crate::session::State;

const LISTING: &str = "Radiogram     Age Claimed by  For Last      Subject\n";

async fn arrives(t: &TestBbs, kind: Type, subject: &str, hours_ago: i64) {
    let created = NOW - SignedDuration::from_hours(hours_ago);
    let new = new_message(kind, "KZ2X", "19147", subject, created);
    t.stores.messages.create_message(new, "GREETINGS X BOB").unwrap();
    t.forward.route_pending().await.unwrap();
}

async fn with_one() -> TestBbs {
    let t = TestBbs::new();
    arrives(&t, Type::Traffic, "PHILADELPHIA 215 555", 49).await;
    t
}

struct Session {
    ui: TextUi,
    state: State,
}

impl Session {
    fn new(t: &TestBbs, call: &str, roles: Roles) -> Self {
        Self { ui: t.ui(call), state: session_of(call, Proven::Callsign(roles)) }
    }

    fn handler(t: &TestBbs, call: &str) -> Self {
        Self::new(t, call, Role::TrafficHandler.into())
    }

    async fn says(&mut self, line: &str, answer: &str) {
        assert_eq!(say_in(&mut self.ui, &mut self.state, line).await, said(answer), "{line}");
    }
}

#[test]
fn the_definitions_are_held_to_the_command_set() {
    let defs = Definitions::parse(DEFINITIONS).unwrap();
    assert_eq!(defs.binds(), Some("TrafficCommands"));
    assert_eq!(defs.aligned_with(TrafficCommands::signatures()), Ok(()));
    let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "LT",
            "CLAIM",
            "UNCLAIM",
            "DELIVERED",
            "FORWARDED",
            "REJECTED",
            "RETURNED",
            "DONE",
            "RADIOGRAM",
            "UNRADIOGRAM",
            "REPORT"
        ]
    );
    assert!(defs.help().iter().all(|entry| entry.category == "Traffic"));
}

#[test]
fn no_traffic_command_answers_to_a_word_that_another_command_of_the_bbs_has() {
    let defs = Definitions::parse(DEFINITIONS).unwrap();
    for others in [BBS, OWN, sysop::DEFINITIONS] {
        let others = Definitions::parse(others).unwrap();
        for command in defs.commands() {
            for end in 1..=command.name.len() {
                let word = &command.name[..end];
                if defs.command(word).is_some() {
                    assert!(others.command(word).is_none(), "{word}");
                    assert!(others.abbrev(word).is_none(), "{word}");
                }
            }
        }
    }
}

#[tokio::test]
async fn lt_lists_the_queue_oldest_first_with_the_callers_own_claims_at_its_head() {
    let t = with_one().await;
    arrives(&t, Type::Traffic, "PITTSBURGH 412 555", 5).await;
    arrives(&t, Type::Traffic, "HARRISBURG 717 555", 47).await;
    arrives(&t, Type::Traffic, "A SUBJECT THAT IS LONGER THAN ITS COLUMN IS", 0).await;
    arrives(&t, Type::Personal, "Lunch", 1).await;
    let mut w1aw = Session::handler(&t, "W1AW");
    w1aw.says("CLAIM 19147/2", "Message /19147/2 claimed.\n").await;
    w1aw.says("RET 19147/2 no such number", "Message /19147/2 noted as returned.\n").await;

    let first = "/19147/1       2d -             - -         PHILADELPHIA 215 555\n";
    let second = "/19147/2       5h W1AW         0m returned  PITTSBURGH 412 555\n";
    let third = "/19147/3      47h -             - -         HARRISBURG 717 555\n";
    let fourth =
        "/19147/4       0m -             - -         A SUBJECT THAT IS LONGER THAN ITS CO\n";
    w1aw.says("LT", &[LISTING, second, first, third, fourth].concat()).await;
    let mut n7lem = Session::new(&t, "N7LEM", Roles::default());
    n7lem.says("LT", &[LISTING, first, third, second, fourth].concat()).await;
}

#[tokio::test]
async fn an_empty_queue_says_so() {
    let t = TestBbs::new();
    arrives(&t, Type::Personal, "Lunch", 1).await;
    let mut n7lem = Session::new(&t, "N7LEM", Roles::default());
    n7lem.says("LT", "No radiogram waits for a handler.\n").await;
}

#[tokio::test]
async fn a_handler_claims_disposes_of_and_finishes_several_radiograms_at_once() {
    let t = with_one().await;
    arrives(&t, Type::Traffic, "PITTSBURGH 412 555", 5).await;
    let mut w1aw = Session::handler(&t, "W1AW");
    w1aw.says("cl 19147/1 19147/2", "Message /19147/1 claimed.\nMessage /19147/2 claimed.\n").await;
    w1aw.says(
        "deliv 19147/1,2 by telephone to the addressee",
        "Message /19147/1 noted as delivered.\nMessage /19147/2 noted as delivered.\n",
    )
    .await;
    w1aw.says("done 19147/1-2", "Message /19147/1 done.\nMessage /19147/2 done.\n").await;
    w1aw.says("LT", "No radiogram waits for a handler.\n").await;
}

#[tokio::test]
async fn each_disposition_has_a_command_and_needs_a_line() {
    let t = with_one().await;
    let mut w1aw = Session::handler(&t, "W1AW");
    w1aw.says("CLAIM 19147/1", "Message /19147/1 claimed.\n").await;
    for (line, answer) in [
        ("DELIVERED 19147/1 in person", "Message /19147/1 noted as delivered.\n"),
        ("FORWARDED 19147/1 to the EPA net", "Message /19147/1 noted as forwarded.\n"),
        ("REJECTED 19147/1 a duplicate", "Message /19147/1 noted as rejected.\n"),
        ("RETURNED 19147/1 moved away", "Message /19147/1 noted as returned.\n"),
        ("DELIVERED 19147/1", "*** Usage: DELIV[ERED] which line\n"),
        ("FORWARDED 19147/1", "*** Usage: FORW[ARDED] which line\n"),
        ("REJECTED 19147/1", "*** Usage: REJ[ECTED] which line\n"),
        ("RETURNED 19147/1", "*** Usage: RET[URNED] which line\n"),
    ] {
        w1aw.says(line, answer).await;
    }
}

#[tokio::test]
async fn each_refusal_says_what_is_wrong() {
    let t = with_one().await;
    let mut w1aw = Session::handler(&t, "W1AW");
    let mut k1abc = Session::handler(&t, "K1ABC");
    w1aw.says("RADIOGRAM 19147/1", "Message /19147/1 is a radiogram already.\n").await;
    w1aw.says("UNCLAIM 19147/1", "Message /19147/1 is not claimed.\n").await;
    w1aw.says("CLAIM 19147/1", "Message /19147/1 claimed.\n").await;
    k1abc.says("CLAIM 19147/1", "Message /19147/1 is claimed by W1AW.\n").await;
    k1abc.says("UNCLAIM 19147/1", "Message /19147/1 is claimed by W1AW.\n").await;
    w1aw.says("DONE 19147/1", "Message /19147/1 has no disposition yet.\n").await;
    w1aw.says("REJ 19147/1 a duplicate", "Message /19147/1 noted as rejected.\n").await;
    w1aw.says("DONE 19147/1", "Message /19147/1 done.\n").await;
    k1abc.says("CLAIM 19147/1", "Message /19147/1 is done.\n").await;
    k1abc.says("CLAIM 19147/9", "Message /19147/9 not found.\n").await;
    k1abc.says("CLAIM [traffic]", "Message /19147/1 is done.\n").await;
}

#[tokio::test]
async fn a_radiogram_that_is_queued_for_a_partner_is_not_waiting_here() {
    let t = TestBbs::new();
    let new = new_message(Type::Traffic, "KZ2X", "W1AW", "NEWINGTON 860 555", NOW);
    t.stores.messages.create_message(new, "GREETINGS").unwrap();
    t.forward.route_pending().await.unwrap();
    let mut k1abc = Session::handler(&t, "K1ABC");
    k1abc.says("LT", "No radiogram waits for a handler.\n").await;
    k1abc.says("CLAIM W1AW/1", "Message /W1AW/1 is not waiting here for a handler.\n").await;
}

#[tokio::test]
async fn a_caller_who_has_not_proved_that_they_are_a_handler_can_do_nothing_but_list() {
    let t = with_one().await;
    let mut ui = t.ui("W1AW");
    for proven in [Proven::Nothing, Proven::Callsign(Roles::default())] {
        let mut state = session_of("W1AW", proven);
        for line in [
            "CLAIM 19147/1",
            "UNCLAIM 19147/1",
            "DELIV 19147/1 by mail",
            "DONE 19147/1",
            "UNRADIOGRAM 19147/1",
        ] {
            let answer = say_in(&mut ui, &mut state, line).await;
            assert_eq!(answer, said("Only a traffic handler can do that.\n"), "{line}");
        }
        let read = say_in(&mut ui, &mut state, "R 19147/1").await;
        assert_eq!(read, said("Not authorized to read this message.\n"));
    }
}

#[tokio::test]
async fn a_handler_tags_a_bulletin_and_takes_the_tag_off() {
    let t = TestBbs::new();
    arrives(&t, Type::Bulletin, "PHILADELPHIA 215 555", 49).await;
    let mut w1aw = Session::handler(&t, "W1AW");
    w1aw.says("CLAIM 19147/1", "Message /19147/1 is not a radiogram.\n").await;
    w1aw.says("CLAIM #1", "Message /19147/1 is not a radiogram.\n").await;
    w1aw.says("RADIOGRAM 19147/1", "Message /19147/1 tagged as a radiogram.\n").await;
    w1aw.says("CLAIM 19147/1", "Message /19147/1 claimed.\n").await;
    w1aw.says("UNRADIOGRAM 19147/1", "Message /19147/1 is no longer tagged as a radiogram.\n")
        .await;
    w1aw.says("LT", "No radiogram waits for a handler.\n").await;
}

#[tokio::test]
async fn a_handler_cannot_tag_a_personal_message_that_is_not_theirs() {
    let t = TestBbs::new();
    arrives(&t, Type::Personal, "Lunch", 1).await;
    let mut w1aw = Session::handler(&t, "W1AW");
    w1aw.says("RADIOGRAM 19147/1", "Not authorized to read this message.\n").await;
}

#[tokio::test]
async fn a_radiogram_is_shown_to_a_handler_with_the_steps_taken_so_far() {
    let t = with_one().await;
    let shown = "Message /19147/1 T N\nFrom: KZ2X\nTo: 19147\nSubject: PHILADELPHIA 215 555\n\n\
                 GREETINGS X BOB\n";
    let mut w1aw = Session::handler(&t, "W1AW");
    let mut k1abc = Session::handler(&t, "K1ABC");
    k1abc.says("R 19147/1", shown).await;
    w1aw.says("CLAIM 19147/1", "Message /19147/1 claimed.\n").await;
    w1aw.says("FORW 19147/1 to the EPA net", "Message /19147/1 noted as forwarded.\n").await;
    w1aw.says("UNC 19147/1", "Message /19147/1 unclaimed.\n").await;
    let steps = "\nSteps taken:\n\
                 \x20 2023-11-14 22:13Z W1AW claimed\n\
                 \x20 2023-11-14 22:13Z W1AW forwarded: to the EPA net\n\
                 \x20 2023-11-14 22:13Z W1AW unclaimed\n";
    k1abc.says("R 19147/1", &[shown, steps].concat()).await;
}

#[tokio::test]
async fn a_bulletin_is_shown_to_a_user_without_the_steps_that_handlers_took_with_it() {
    let t = TestBbs::new();
    arrives(&t, Type::Bulletin, "Picnic", 1).await;
    let shown = "Message /19147/1 B N\nFrom: KZ2X\nTo: 19147\nSubject: Picnic\n\nGREETINGS X BOB\n";
    let mut w1aw = Session::handler(&t, "W1AW");
    w1aw.says("RADIOGRAM 19147/1", "Message /19147/1 tagged as a radiogram.\n").await;
    w1aw.says("UNRADIOGRAM 19147/1", "Message /19147/1 is no longer tagged as a radiogram.\n")
        .await;
    let mut n7lem = Session::new(&t, "N7LEM", Roles::default());
    n7lem.says("R 19147/1", shown).await;
    let steps = "\nSteps taken:\n\
                 \x20 2023-11-14 22:13Z W1AW tagged\n\
                 \x20 2023-11-14 22:13Z W1AW untagged\n";
    w1aw.says("R 19147/1", &[shown, steps].concat()).await;
}

#[tokio::test]
async fn a_report_covers_the_month_so_far_or_the_days_that_are_named() {
    let t = with_one().await;
    arrives(&t, Type::Traffic, "PITTSBURGH 412 555", 5).await;
    arrives(&t, Type::Traffic, "HARRISBURG 717 555", 24 * 20).await;
    let mut w1aw = Session::handler(&t, "W1AW");
    let mut k1abc = Session::handler(&t, "K1ABC");
    w1aw.says("CLAIM 19147/1", "Message /19147/1 claimed.\n").await;
    w1aw.says("FORW 19147/1 to the EPA net", "Message /19147/1 noted as forwarded.\n").await;
    w1aw.says("RET 19147/1 no such street", "Message /19147/1 noted as returned.\n").await;
    w1aw.says("DONE 19147/1", "Message /19147/1 done.\n").await;
    k1abc.says("CLAIM 19147/2", "Message /19147/2 claimed.\n").await;

    let waiting = "Waiting now:\n\
                   \x20 Unclaimed        1, the oldest 20d\n\
                   \x20 K1ABC            1, the oldest 5h\n";
    let done = "\x20 Done             1: 0 delivered, 0 forwarded, 0 rejected, 1 returned\n";
    let handlers = "Handler    Claimed Unclaimed Done Delivered Forwarded Rejected Returned\n\
                    K1ABC            1         0    0         0         0        0        0\n\
                    W1AW             1         0    1         0         1        0        1\n";
    let received =
        |n: usize| format!("In the period:\n  Received         {n}\n  To partners      0\n");
    let mut n7lem = Session::new(&t, "N7LEM", Roles::default());
    let month = "Traffic from 2023-11-01 to 2023-11-14 UTC\n";
    let this_month = [month, waiting, &received(2), done, handlers].concat();
    n7lem.says("REPORT", &this_month).await;
    n7lem.says("REPORT 1101", &this_month).await;
    let october = "Traffic from 2023-10-01 to 2023-10-31 UTC\n";
    let nothing_done = "\x20 Done             0: 0 delivered, 0 forwarded, 0 rejected, 0 returned\n\
                        No handler took a step in the period.\n";
    n7lem
        .says("REPORT 20231001 1031", &[october, waiting, &received(1), nothing_done].concat())
        .await;
    n7lem.says("REPORT 20231115", "The first day is after the last.\n").await;
    n7lem.says("REPORT 1101 1115", "The first day is after the last.\n").await;
    n7lem
        .says("REPORT 1131", "*** REPORT: first takes a date, MMDD or YYYYMMDD, not \"1131\"\n")
        .await;
}

#[tokio::test]
async fn a_day_without_a_year_is_the_latest_such_day_not_after_today() {
    for (today, typed, first) in [
        ("2024-01-10", "1225", "2023-12-25"),
        ("2024-01-10", "0110", "2024-01-10"),
        ("2024-01-10", "0111", "2023-01-11"),
        ("2024-01-10", "0101", "2024-01-01"),
        ("2024-02-29", "0229", "2024-02-29"),
        ("2026-12-27", "0229", "2024-02-29"),
        ("2104-02-28", "0229", "2096-02-29"),
    ] {
        let t = TestBbs::on(today);
        let report = say(&mut t.ui("N7LEM"), format!("REPORT {typed}")).await;
        let [Response::Output(report)] = &report[..] else { panic!("{report:?}") };
        let heading = report.lines().next().unwrap().as_bstr();
        assert_eq!(heading, format!("Traffic from {first} to {today} UTC"));
    }
}

#[tokio::test]
async fn a_report_of_an_empty_station_says_that_nothing_waits() {
    let t = TestBbs::new();
    let mut n7lem = Session::new(&t, "N7LEM", Roles::default());
    n7lem
        .says(
            "REPORT",
            "Traffic from 2023-11-01 to 2023-11-14 UTC\n\
             Waiting now:\n\
             \x20 None\n\
             In the period:\n\
             \x20 Received         0\n\
             \x20 To partners      0\n\
             \x20 Done             0: 0 delivered, 0 forwarded, 0 rejected, 0 returned\n\
             No handler took a step in the period.\n",
        )
        .await;
}

#[tokio::test]
async fn a_line_with_a_control_character_is_refused_and_shown_with_the_character_escaped() {
    let t = with_one().await;
    let mut w1aw = Session::handler(&t, "W1AW");
    let typed = b"DELIVERED 19147/1 to\x1bJ\xD6RG";
    assert_eq!(
        say_in(&mut w1aw.ui, &mut w1aw.state, typed).await,
        said(b"*** DELIVERED: line takes one line of text, not \"to\\x1bJ\xD6RG\"\n")
    );
}
