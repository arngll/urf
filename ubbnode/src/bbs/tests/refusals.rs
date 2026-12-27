// SPDX-License-Identifier: ISC

use urf_mail::message::Selection;
use urf_mail::message::testing::{new_message, selected};

use super::*;
use crate::bbs::commands::each_chosen;
use crate::bbs::sysop::BbsSysopCommands;
use crate::command::eval::Commands as _;
use crate::definitions::Value;
use userd_client::auth::Roles;

fn with_a_message_for_k1abc(kind: message::Type) -> TestBbs {
    let t = TestBbs::new();
    let new = new_message(kind, "W1AW", "K1ABC", "Theirs", urf_mail::message::testing::NOW);
    assert_eq!(t.stores.messages.create_message(new, "secret").unwrap(), message::Id(1));
    t
}

async fn header(t: &TestBbs) -> message::Header {
    t.messages.get_header(message::Id(1), Requester::Station).await.unwrap()
}

#[tokio::test]
async fn a_user_may_not_read_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
    let refused = say(&mut t.ui("N7LEM"), "R K1ABC/1").await;
    assert_eq!(refused, said("Not authorized to read this message.\n"));
}

#[tokio::test]
async fn a_user_may_not_kill_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
    let refused = say(&mut t.ui("N7LEM"), "K K1ABC/1").await;
    assert_eq!(refused, said("Not authorized to kill this message.\n"));
    assert!(!header(&t).await.killed);
}

#[tokio::test]
async fn a_range_says_of_each_message_of_anothers_that_the_user_may_not_kill_it() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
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
            Ok(BString::from(format!("Message {name} killed.\n")))
        })
    };
    let n7lem = bbs.requester(Proven::Nothing);

    let four = ["WX/1", "WX/2", "WX/3", "WX/4"].map(selected);
    let done = Value::Text("Message /WX/1 killed.\nMessage /WX/2 killed.\n".into());
    assert_eq!(
        each_chosen(&bbs, &four, n7lem, killed).await,
        Err(Diagnostic::Partway { done: Box::new(done), why: Box::new(failed()) })
    );

    let two = ["WX/3", "WX/4"].map(selected);
    assert_eq!(each_chosen(&bbs, &two, n7lem, killed).await, Err(failed()));
}

#[tokio::test]
async fn a_user_may_not_restore_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
    t.messages.kill_message(message::Id(1), Requester::Station).await.unwrap();
    let refused = say(&mut t.ui("N7LEM"), "UNK K1ABC/1").await;
    assert_eq!(refused, said("Not authorized to restore this message.\n"));
    assert!(header(&t).await.killed);
}

#[tokio::test]
async fn a_user_may_not_reply_to_copy_or_download_a_message_of_anothers() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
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
    let not_found = said("Message /N7LEM/1 not found.\n");
    assert_eq!(say(&mut ui, "R 1").await, not_found);
    assert_eq!(say(&mut ui, "K 1").await, not_found);
    assert_eq!(say(&mut ui, "UNK 1").await, not_found);
    assert_eq!(say(&mut ui, "SR 1").await, not_found);
    assert_eq!(say(&mut ui, "SC 1 VK2DOT").await, not_found);
    assert_eq!(say(&mut ui, "DD 1").await, not_found);
}

#[tokio::test]
async fn a_killed_message_is_said_to_be_killed_by_each_command_that_would_read_it() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
    t.messages.kill_message(message::Id(1), Requester::Station).await.unwrap();
    let mut ui = t.ui("K1ABC");
    let killed = said("Message /K1ABC/1 has been killed.\n");
    for line in ["R 1", "SR 1", "SC 1 VK2DOT", "DD 1_Theirs.txt"] {
        assert_eq!(say_as(&mut ui, "K1ABC", line).await, killed, "{line}");
        assert!(ui.to_collect().is_none(), "{line} leaves nothing to compose");
    }
    assert_eq!(t.messages.message_count().await.unwrap(), 0, "nothing was copied");

    say_as(&mut ui, "K1ABC", "UNK 1").await;
    let copied = said("Message /K1ABC/SENT/1 saved.\n");
    assert_eq!(say_as(&mut ui, "K1ABC", "SC 1 VK2DOT").await, copied);
}

async fn sysops_command_of_a_user(
    t: &TestBbs,
    command: fn(Vec<Selection>) -> BbsSysopCommands,
) -> Option<Value> {
    let mut context = t.bbs("K1ABC");
    let mut session = session_of("K1ABC", Proven::Callsign(Roles::default()));
    command(vec![selected("K1ABC/1")]).run(&mut context, &mut session).await.unwrap().value
}

#[tokio::test]
async fn a_personal_message_to_an_address_with_an_ssid_is_refused_before_it_is_typed() {
    let t = TestBbs::new();
    let from_an_address = new_message(
        message::Type::Personal,
        "KZ2X-7",
        "N7LEM",
        "Lunch",
        urf_mail::message::testing::NOW,
    );
    t.stores.messages.create_message(from_an_address, "noon").unwrap();
    let mut ui = t.ui("N7LEM");
    for (line, address) in [
        ("SP K1ABC-7", "K1ABC-7"),
        ("S k1abc-7", "K1ABC-7"),
        ("SEND K1ABC-7 @ W1AW", "K1ABC-7"),
        ("SR 1", "KZ2X-7"),
        ("SC 1 VK2DOT-5", "VK2DOT-5"),
    ] {
        let refused = format!("*** Mail goes to a callsign, and \"{address}\" has an SSID\n");
        assert_eq!(say(&mut ui, line).await, said(refused), "{line}");
        assert!(ui.to_collect().is_none(), "{line} leaves nothing to compose");
    }
    assert_eq!(t.messages.message_count().await.unwrap(), 1);

    assert!(say(&mut ui, "SB WX-1").await.is_empty());
    assert!(ui.to_collect().is_some(), "a bulletin's category is no address");
}

#[tokio::test]
async fn a_message_to_a_name_that_no_area_can_have_is_refused_before_it_is_typed() {
    let mut ui = make_text_ui();
    for (line, name) in [
        ("S SENT", "SENT"),
        ("SP w1aw/4", "W1AW/4"),
        ("S W1AW/4 @ W1AW", "W1AW/4"),
        ("SB \"WX/NE\"", "WX/NE"),
        ("SB SENT", "SENT"),
    ] {
        let refused =
            format!("*** Mail cannot go to \"{name}\", because no area can have that name\n");
        assert_eq!(say(&mut ui, line).await, said(refused), "{line}");
        assert!(ui.to_collect().is_none(), "{line} leaves nothing to compose");
    }
}

#[tokio::test]
async fn a_user_who_reached_the_sysops_hold_would_be_refused() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
    assert_eq!(
        sysops_command_of_a_user(&t, BbsSysopCommands::Hold).await,
        Some(Value::Text("Not authorized to hold or release this message.\n".into()))
    );
    assert!(!header(&t).await.held());
}

#[tokio::test]
async fn a_user_who_reached_the_sysops_unhold_would_be_refused() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
    t.messages.hold_message(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!(
        sysops_command_of_a_user(&t, BbsSysopCommands::Unhold).await,
        Some(Value::Text("Not authorized to hold or release this message.\n".into()))
    );
    assert!(header(&t).await.held());
}

#[tokio::test]
async fn one_who_proves_to_be_the_sysop_in_the_bbs_is_the_sysop_from_the_next_command() {
    let t = with_a_message_for_k1abc(message::Type::Personal);
    let mut ui = t.ui("N7LEM");
    assert_eq!(say(&mut ui, "K K1ABC/1").await, said("Not authorized to kill this message.\n"));
    assert_eq!(
        say_as_sysop(&mut ui, "N7LEM", "K K1ABC/1").await,
        said("Message /K1ABC/1 killed.\n")
    );
}
