// SPDX-License-Identifier: ISC

use urf_mail::message::Selection;
use urf_mail::message::testing::{new_message, selected};

use super::*;
use crate::bbs::commands::each_chosen;
use crate::bbs::sysop::BbsSysopCommands;
use crate::command::eval::Commands as _;
use crate::definitions::{Part, Value};

async fn with_a_message_for_k1abc(kind: message::Type) -> TestBbs {
    let t = TestBbs::new();
    let new = new_message(kind, "W1AW", "K1ABC", "Theirs", messagesd::test_util::bbs::NOW);
    assert_eq!(t.messages.create_message(new, "secret").await.unwrap(), message::Id(1));
    t
}

async fn header(t: &TestBbs) -> message::Header {
    t.messages.get_header(message::Id(1), Requester::Station).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_user_may_not_read_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    let refused = say(&mut t.ui("N7LEM"), "R K1ABC/1").await;
    assert_eq!(refused, said("Not authorized to read this message.\n"));
}

#[tokio::test]
async fn a_user_may_not_kill_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    let refused = say(&mut t.ui("N7LEM"), "K K1ABC/1").await;
    assert_eq!(refused, said("Not authorized to kill this message.\n"));
    assert!(!header(&t).await.killed);
}

#[tokio::test]
async fn a_range_says_of_each_message_of_anothers_that_the_user_may_not_kill_it() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    let mut ui = t.ui("N7LEM");
    compose(&mut ui, "/N7LEM/SENT/1", "K1ABC", "Mine", "body").await;
    assert_eq!(
        say(&mut ui, "K K1ABC/1-5").await,
        said("Not authorized to kill this message.\nMessage /K1ABC/2 killed.\n")
    );
    assert!(!header(&t).await.killed);
}

#[tokio::test]
async fn a_failure_partway_keeps_what_was_done_to_the_messages_before_it() {
    let bbs = TestBbs::new().bbs("N7LEM");
    let failed = || Diagnostic::Malformed { verb: "BBS".into(), what: "system error".into() };
    let killed = |name: message::Name| {
        let fails = name == urf_mail::message::testing::name("WX/3");
        std::future::ready(if fails {
            Err(failed())
        } else {
            Ok(format!("Message {name} killed.\n"))
        })
    };
    let n7lem = bbs.requester(Proven::Nothing);

    let four = ["WX/1", "WX/2", "WX/3", "WX/4"].map(selected);
    let done =
        Part { text: "Message /WX/1 killed.\nMessage /WX/2 killed.\n".to_owned(), message: None };
    assert_eq!(
        each_chosen(&bbs, &four, n7lem, killed).await,
        Err(Diagnostic::Partway {
            done: Box::new(Value::Parts(vec![done])),
            why: Box::new(failed())
        })
    );

    let two = ["WX/3", "WX/4"].map(selected);
    assert_eq!(each_chosen(&bbs, &two, n7lem, killed).await, Err(failed()));
}

#[tokio::test]
async fn a_user_may_not_restore_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    t.messages.kill_message(message::Id(1), Requester::Station).await.unwrap();
    let refused = say(&mut t.ui("N7LEM"), "UNK K1ABC/1").await;
    assert_eq!(refused, said("Not authorized to restore this message.\n"));
    assert!(header(&t).await.killed);
}

#[tokio::test]
async fn a_user_may_not_mark_anothers_traffic_delivered() {
    let t = with_a_message_for_k1abc(message::Type::Traffic).await;
    let refused = say(&mut t.ui("N7LEM"), "DELIV K1ABC/1").await;
    assert_eq!(refused, said("Not authorized to deliver this message.\n"));
    assert!(!header(&t).await.delivered);
}

#[tokio::test]
async fn a_user_may_not_reply_to_copy_or_download_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    let mut ui = t.ui("N7LEM");
    let refused = said("That message is not yours.\n");
    assert_eq!(say(&mut ui, "SR K1ABC/1").await, refused);
    assert!(ui.to_collect().is_none(), "nothing is left to compose");
    assert_eq!(say(&mut ui, "SC K1ABC/1 VK2DOT").await, refused);
    assert_eq!(say(&mut ui, "DD K1ABC/1_Theirs.txt").await, refused);
    assert_eq!(t.messages.message_count().await.unwrap(), 1);
}

#[tokio::test]
async fn a_message_that_is_not_there_is_said_to_be_missing_by_each_command() {
    let mut ui = make_text_ui();
    let not_found = said("Message not found.\n");
    assert_eq!(say(&mut ui, "R 1").await, not_found);
    assert_eq!(say(&mut ui, "K 1").await, not_found);
    assert_eq!(say(&mut ui, "UNK 1").await, not_found);
    assert_eq!(say(&mut ui, "DELIV 1").await, not_found);
    let no_such = said("No such message.\n");
    assert_eq!(say(&mut ui, "SR 1").await, no_such);
    assert_eq!(say(&mut ui, "SC 1 VK2DOT").await, no_such);
    assert_eq!(say(&mut ui, "DD 1").await, no_such);
}

async fn sysops_command_of_a_user(
    t: &TestBbs,
    command: fn(Vec<Selection>) -> BbsSysopCommands,
) -> Option<Value> {
    let mut context = t.bbs("K1ABC");
    let mut session = session_of("K1ABC", Proven::Callsign);
    command(vec![selected("K1ABC/1")]).run(&mut context, &mut session).await.unwrap().value
}

#[tokio::test]
async fn a_user_who_reached_the_sysops_hold_would_be_refused() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    assert_eq!(
        sysops_command_of_a_user(&t, BbsSysopCommands::Hold).await,
        Some(Value::Text("Not authorized to hold or release this message.\n".to_owned()))
    );
    assert!(!header(&t).await.held);
}

#[tokio::test]
async fn a_user_who_reached_the_sysops_unhold_would_be_refused() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    t.messages.hold_message(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!(
        sysops_command_of_a_user(&t, BbsSysopCommands::Unhold).await,
        Some(Value::Text("Not authorized to hold or release this message.\n".to_owned()))
    );
    assert!(header(&t).await.held);
}

#[tokio::test]
async fn one_who_proves_to_be_the_sysop_in_the_bbs_is_the_sysop_from_the_next_command() {
    let t = with_a_message_for_k1abc(message::Type::Personal).await;
    let mut ui = t.ui("N7LEM");
    assert_eq!(say(&mut ui, "K K1ABC/1").await, said("Not authorized to kill this message.\n"));
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "K K1ABC/1").await,
        said("Message /K1ABC/1 killed.\n")
    );
}
