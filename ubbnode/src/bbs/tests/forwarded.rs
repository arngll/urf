// SPDX-License-Identifier: ISC

use urf_mail::message::testing::{new_message, originator, station};

use super::*;

const WELCOME: &str = "[ubb-0.1.0-H$]\nWelcome to the BBS, W1AW.\n0 messages, 0 new for you.\n";
const PROMPT: &str = "W1AW BBS>\n";
const GOODBYE: &str = "73 de N7LEM\n";

fn a_bbs_that_refuses_mail_to_spam() -> TestBbs {
    let mut mail = mail_with_w1aw();
    mail.filters.reject.to = vec!["SPAM".into()];
    let station = messagesd::Station {
        mail,
        ..messagesd::test_util::station(&urf::station::testing::id("N7LEM"))
    };
    TestBbs::over(served_as(stores(), station))
}

fn text_offer() -> Offer {
    Offer { sid: sid::parse_sid("[ubb-0.1.0-H$]").unwrap(), ..Offer::to(None) }
}

async fn answers(t: &TestBbs, partner: Option<Offer>, lines: Vec<&str>) -> Vec<String> {
    let mut mode = LineMode::new(t.ui_for("W1AW", partner));
    let mut io = MockIo::with_input(lines);
    let mut state = State::new(
        urf::station::testing::id("W1AW"),
        Proven::Nothing,
        urf::station::testing::id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    )
    .called_over(Protocol::Ax25);
    mode.run(io.tty(), &mut state).await;
    io.take_output().await
}

async fn stored(t: &TestBbs, id: u32) -> message::Header {
    t.messages.get_header(message::Id(id), Requester::Station).await.unwrap()
}

#[tokio::test]
async fn a_partner_that_sends_text_is_answered_ok_and_its_message_keeps_its_sender_and_bid() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let said = answers(
        &t,
        Some(text_offer()),
        vec![
            "[BPQ-6.0.25.39-H$]",
            "SB WX @ NOAM < K1ABC $7_W1AW",
            "Rain",
            "R:231114/2200Z 7@W1AW LinBPQ6.0.25",
            "",
            "/ABORT",
            "It will rain.",
            "/ex",
        ],
    )
    .await;
    assert_eq!(said, [WELCOME, PROMPT, PROMPT, "OK\n", PROMPT]);

    let header = stored(&t, 1).await;
    assert_eq!(header.from, originator("K1ABC"));
    assert_eq!(header.dst, station("WX", "NOAM"));
    assert_eq!(header.msg_type, message::Type::Bulletin);
    assert_eq!(header.bid.as_bstr(), "7_W1AW");
    assert_eq!(header.subject, "Rain".into());
    let body = t.stores.messages.read_body(message::Id(1)).unwrap();
    assert_eq!(body.as_bstr(), "R:231114/2200Z 7@W1AW LinBPQ6.0.25\n\n/ABORT\nIt will rain.");
}

#[tokio::test]
async fn a_subject_that_a_partner_sends_as_text_keeps_the_spaces_around_it() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let lines = vec!["SP VK2DOT @ N7LEM < K1ABC $7_W1AW", "  Rain ", "It will rain.", "/EX"];
    answers(&t, Some(text_offer()), lines).await;
    assert_eq!(stored(&t, 1).await.subject.as_bstr(), "  Rain ");
}

#[tokio::test]
async fn a_partner_may_join_the_bbs_to_the_recipient() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let lines = vec!["SB WX@NOAM < K1ABC $7_W1AW", "Rain", "It will rain.", "/EX"];
    let said = answers(&t, Some(text_offer()), lines).await;
    assert_eq!(said, [WELCOME, PROMPT, "OK\n", PROMPT]);
    assert_eq!(stored(&t, 1).await.dst, station("WX", "NOAM"));
}

#[tokio::test]
async fn a_partner_is_told_no_for_a_bid_we_have_and_for_what_the_filters_refuse() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let known = message::New {
        bid: message::Bid::new("7_W1AW"),
        ..new_message(
            message::Type::Personal,
            "K1ABC",
            "VK2DOT",
            "Known",
            urf_mail::message::testing::NOW,
        )
    };
    t.stores.messages.create_message(known, "Hello").unwrap();
    let said = answers(
        &t,
        Some(text_offer()),
        vec![
            "SP VK2DOT @ N7LEM < K1ABC $7_W1AW",
            "SP SPAM @ N7LEM < K1ABC $8_W1AW",
            "SP VK2DOT @ N7LEM < K1ABC $9_W1AW",
            "New",
            "Hello again",
            "/EX",
        ],
    )
    .await;
    assert_eq!(
        said[1..],
        [PROMPT, "NO - BID\n", PROMPT, "NO - REJECTED\n", PROMPT, "OK\n", PROMPT]
    );
    assert_eq!(stored(&t, 2).await.bid.as_bstr(), "9_W1AW");
}

async fn refused(line: &str) -> String {
    let t = a_bbs_that_refuses_mail_to_spam();
    let said = answers(&t, Some(text_offer()), vec![line]).await;
    assert_eq!(t.messages.message_count().await.unwrap(), 0);
    let [welcome, prompt, answer, next_prompt] = said.try_into().unwrap();
    assert_eq!([welcome.as_str(), &prompt, &next_prompt], [WELCOME, PROMPT, PROMPT]);
    answer
}

#[tokio::test]
async fn a_partners_send_line_with_only_one_of_a_sender_and_a_bid_is_answered_no_and_begins_no_message()
 {
    assert_eq!(refused("SP VK2DOT @ N7LEM $7_W1AW").await, "NO - MISSING SENDER\n");
    assert_eq!(refused("SP VK2DOT @ N7LEM < K1ABC").await, "NO - MISSING BID\n");
}

#[tokio::test]
async fn a_partners_send_line_with_a_bid_that_is_too_long_is_answered_no() {
    assert_eq!(refused("SP VK2DOT @ N7LEM < K1ABC $1234567_W1AWX").await, "NO - INVALID BID\n");
}

#[tokio::test]
async fn a_person_under_a_partners_callsign_begins_a_message_with_any_of_the_send_commands() {
    for (command, msg_type) in [
        ("S", message::Type::Personal),
        ("SP", message::Type::Personal),
        ("SB", message::Type::Bulletin),
        ("ST", message::Type::Traffic),
    ] {
        let t = a_bbs_that_refuses_mail_to_spam();
        let line = format!("{command} VK2DOT @ NOAM");
        answers(&t, Some(text_offer()), vec![&line, "Lunch", "At noon.", "/EX"]).await;
        let header = stored(&t, 1).await;
        assert_eq!(header.from, originator("W1AW"), "{command}");
        assert_eq!(header.dst, station("VK2DOT", "NOAM"), "{command}");
        assert_eq!(header.msg_type, msg_type, "{command}");
        assert_eq!(header.subject, "Lunch".into(), "{command}");
    }
}

#[tokio::test]
async fn a_caller_who_is_no_partner_begins_a_message_with_a_line_that_has_no_sender_and_no_bid() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let lines = vec!["SB WX @ NOAM", "Rain", "It will rain.", "/EX"];
    answers(&t, None, lines).await;
    let header = stored(&t, 1).await;
    assert_eq!(header.from, originator("W1AW"));
    assert_eq!(header.dst, station("WX", "NOAM"));
    assert_eq!(header.subject, "Rain".into());
}

#[tokio::test]
async fn a_caller_who_is_no_partner_cannot_name_another_sender() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let said = answers(&t, None, vec!["SP VK2DOT @ N7LEM < K1ABC $7_W1AW"]).await;
    assert_eq!(
        said[1..],
        ["W1AW BBS> ", "*** SEND: \"@ N7LEM < K1ABC $7_W1AW\" does not name a BBS\n", "W1AW BBS> "]
    );
    assert_eq!(t.messages.message_count().await.unwrap(), 0);
}

#[tokio::test]
async fn a_partner_that_asks_for_our_mail_as_text_is_disconnected() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let said = answers(&t, Some(text_offer()), vec!["[BPQ-6.0.25.39-H$]", "F>"]).await;
    assert_eq!(said, [WELCOME, PROMPT, PROMPT, GOODBYE]);
}

#[tokio::test]
async fn a_partner_whose_message_is_too_large_is_disconnected_and_not_prompted() {
    let t = a_bbs_that_refuses_mail_to_spam();
    let mut ui = t.ui_for("W1AW", Some(text_offer()));
    let mut state = session_of("W1AW", Proven::Nothing);
    say_in(&mut ui, &mut state, "SP VK2DOT @ N7LEM < K1ABC $7_W1AW").await;
    let mut composer = ui.to_collect().unwrap();
    assert_eq!(ui.begin(&composer), said("OK\n"));
    ui.collected(&mut composer, "Long".into(), &mut state).await;

    let line = "x".repeat(MAX_BODY_BYTES);
    let Collected::Done(answer) =
        ui.collected(&mut composer, line.as_str().into(), &mut state).await
    else {
        panic!("a message that is too large was not ended");
    };
    assert_eq!(answer, [Response::Disconnect]);
    assert_eq!(t.messages.message_count().await.unwrap(), 0);
}

async fn after_the_answer_ok(lines: &[&str]) -> (Vec<String>, TestBbs) {
    let t = a_bbs_that_refuses_mail_to_spam();
    let lines = [&["SP VK2DOT @ N7LEM < K1ABC $7_W1AW"][..], lines].concat();
    let said = answers(&t, Some(text_offer()), lines).await;
    assert_eq!(said[..3], [WELCOME, PROMPT, "OK\n"]);
    (said[3..].to_vec(), t)
}

#[tokio::test]
async fn a_partners_line_longer_than_a_command_may_be_is_stored_with_the_rest() {
    let long = "x".repeat(5000);
    let (said, t) = after_the_answer_ok(&["Long", "Line 1", &long, "Line 3", "/EX"]).await;
    assert_eq!(said, [PROMPT]);
    let body = t.stores.messages.read_body(message::Id(1)).unwrap();
    assert_eq!(body, format!("Line 1\n{long}\nLine 3"));
}

#[tokio::test]
async fn a_partner_is_disconnected_at_a_line_or_a_title_that_is_longer_than_we_take() {
    let too_long_a_line = "x".repeat(MAX_BODY_BYTES + 1);
    let too_long_a_title = "x".repeat(5000);
    for (title, line) in [("Long", too_long_a_line.as_str()), (&too_long_a_title, "Line 1")] {
        let (said, t) = after_the_answer_ok(&[title, line, "/EX"]).await;
        assert_eq!(said, [GOODBYE], "a title of {} bytes", title.len());
        assert_eq!(t.messages.message_count().await.unwrap(), 0);
    }
}
