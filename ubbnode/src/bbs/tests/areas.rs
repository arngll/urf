// SPDX-License-Identifier: ISC

use super::*;
use urf::types::message::Type::{Bulletin, Personal};

const HEADER: &str = "   ID Typ Stat From       To         Subject\n";
const RAIN: &str = "    1 B   N    W1AW       WX         Rain\n";
const HELLO: &str = "    1 P   N    W1AW       N7LEM      Hello\n";
const SNOW: &str = "    2 B   N    KZ2X       WX         Snow\n";
const LUNCH: &str = "    2 P   N    KZ2X       N7LEM      Lunch\n";
const OPENING: &str = "    1 B   N    W1AW       DX         Opening\n";

fn listing(lines: &[&str]) -> Vec<Response> {
    said(&format!("{HEADER}{}", lines.concat()))
}

fn arrives(
    messages: &messagesd_client::message::Handle,
    kind: message::Type,
    from: &str,
    to: &str,
    subject: &str,
) {
    let new = urf::types::message::testing::new_message(
        kind,
        from,
        to,
        subject,
        messagesd::test_util::bbs::NOW,
    );
    messages.create_message(new, "text").unwrap();
}

fn station_with_mail() -> messagesd_client::message::Handle {
    let messages = messagesd::test_util::served().client.messages;
    arrives(&messages, Bulletin, "W1AW", "WX", "Rain");
    arrives(&messages, Personal, "W1AW", "N7LEM", "Hello");
    arrives(&messages, Bulletin, "KZ2X", "WX", "Snow");
    arrives(&messages, Personal, "KZ2X", "N7LEM", "Lunch");
    arrives(&messages, Personal, "W1AW", "K1ABC", "Theirs");
    arrives(&messages, Bulletin, "W1AW", "DX", "Opening");
    messages
}

fn ui_of(messages: &messagesd_client::message::Handle, call: &str, sysop: bool) -> TextUi {
    let bbs = Bbs::new(
        who(call),
        sysop,
        messagesd_client::bbs::Mail {
            messages: messages.clone(),
            profiles: userd::test_util::served().client.profiles,
            forward: messagesd::test_util::bbs::forward_for(messages),
            config: BbsConfig { isp_gateway: true, ..make_bbs_config() },
            clock: urf::types::time::Clock::fixed(messagesd::test_util::bbs::NOW),
        },
    );
    TextUi::new(bbs, make_auth(), Caller::User)
}

#[tokio::test]
async fn area_says_which_area_is_current_and_goes_to_another() {
    let mut ui = ui_of(&station_with_mail(), "N7LEM", false);
    assert_eq!(say(&mut ui, "AREA").await, said("Area N7LEM: 2 messages, 2 new.\n"));
    assert_eq!(say(&mut ui, "ar wx").await, said("Area WX: 2 messages, 2 new.\n"));
    say(&mut ui, "R 1").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area WX: 2 messages, 1 new.\n"));
    assert_eq!(say(&mut ui, "AREA DX").await, said("Area DX: 1 message, 1 new.\n"));
    assert_eq!(say(&mut ui, "AREA n7lem").await, said("Area N7LEM: 2 messages, 2 new.\n"));
    assert_eq!(say(&mut ui, "AREA WX DX").await, said("*** Usage: AR[EA] [name]\n"));
}

#[tokio::test]
async fn an_area_with_nothing_the_user_may_read_is_no_area() {
    let mut ui = ui_of(&station_with_mail(), "N7LEM", false);
    say(&mut ui, "AREA DX").await;
    assert_eq!(say(&mut ui, "AREA k1abc").await, said("No area K1ABC.\n"));
    assert_eq!(say(&mut ui, "AREA NOWHERE").await, said("No area NOWHERE.\n"));
    assert_eq!(say(&mut ui, "AREA").await, said("Area DX: 1 message, 1 new.\n"));
}

#[tokio::test]
async fn ones_own_area_may_be_empty() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "AREA").await, said("Area N7LEM: 0 messages, 0 new.\n"));
    assert_eq!(say(&mut ui, "AREA N7LEM").await, said("Area N7LEM: 0 messages, 0 new.\n"));
    assert_eq!(say(&mut ui, "L").await, said("No messages.\n"));
}

#[tokio::test]
async fn an_area_counts_the_messages_it_has_and_not_its_highest_number() {
    let messages = station_with_mail();
    let mut ui = ui_of(&messages, "N7LEM", false);
    assert_eq!(
        say(&mut ui, "K 1-2").await,
        said("Message N7LEM/1 killed.\nMessage N7LEM/2 killed.\n")
    );
    arrives(&messages, Personal, "W1AW", "N7LEM", "Again");
    assert_eq!(say(&mut ui, "AREA").await, said("Area N7LEM: 1 message, 1 new.\n"));
    assert_eq!(say(&mut ui, "L").await, listing(&["    3 P   N    W1AW       N7LEM      Again\n"]));
}

#[tokio::test]
async fn a_list_that_names_no_place_is_of_the_current_area() {
    let mut ui = ui_of(&station_with_mail(), "N7LEM", false);
    assert_eq!(say(&mut ui, "L").await, listing(&[HELLO, LUNCH]));
    say(&mut ui, "AREA WX").await;
    for (line, shown) in [
        ("L", listing(&[RAIN, SNOW])),
        ("LR", listing(&[SNOW, RAIN])),
        ("LL 2", listing(&[RAIN, SNOW])),
        ("LL 1", listing(&[SNOW])),
        ("L< W1AW", listing(&[RAIN])),
        ("L> N7LEM", said("No messages.\n")),
        ("L 2", listing(&[SNOW])),
    ] {
        assert_eq!(say(&mut ui, line).await, shown, "{line}");
    }
}

#[tokio::test]
async fn a_list_of_a_selection_or_a_kind_is_of_every_area() {
    let mut ui = ui_of(&station_with_mail(), "N7LEM", false);
    for area in ["N7LEM", "DX"] {
        say(&mut ui, &format!("AREA {area}")).await;
        for (line, shown) in [
            ("LB WX", listing(&[RAIN, SNOW])),
            ("LB", listing(&[RAIN, SNOW, OPENING])),
            ("LP", listing(&[HELLO, LUNCH])),
            ("L [mine]", listing(&[HELLO, LUNCH])),
            ("L [new]", listing(&[RAIN, HELLO, SNOW, LUNCH, OPENING])),
            ("L WX/2", listing(&[SNOW])),
        ] {
            assert_eq!(say(&mut ui, line).await, shown, "{line} in {area}");
        }
    }
}

#[tokio::test]
async fn a_bare_number_is_a_message_of_the_current_area() {
    let mut ui = ui_of(&station_with_mail(), "N7LEM", false);
    let hello = "Message N7LEM/1 P N\nFrom: W1AW\nTo: N7LEM\nSubject: Hello\n\ntext\n";
    let rain = "Message WX/1 B N\nFrom: W1AW\nTo: WX\nSubject: Rain\n\ntext\n";
    let snow = "Message WX/2 B N\nFrom: KZ2X\nTo: WX\nSubject: Snow\n\ntext\n";
    assert_eq!(say(&mut ui, "R 1").await, said(hello));
    assert_eq!(say(&mut ui, "R wx/1").await, said(rain));
    say(&mut ui, "AREA WX").await;
    assert_eq!(say(&mut ui, "R 1").await, said(rain));
    assert_eq!(say(&mut ui, "R 3").await, said("Message not found.\n"));
    assert_eq!(
        say(&mut ui, "R 1-9").await,
        said(&format!("{rain}{snow}")),
        "a range is what there is in it"
    );
    assert_eq!(say(&mut ui, "R 3-9").await, said("No messages.\n"));
}

#[tokio::test]
async fn a_sender_names_the_message_in_the_area_of_whom_it_is_to() {
    let mut ui = ui_of(&station_with_mail(), "N7LEM", false);
    compose(&mut ui, "KZ2X/1", "KZ2X", "Yes", "At noon").await;
    assert_eq!(say(&mut ui, "AREA KZ2X").await, said("Area KZ2X: 1 message, 0 new.\n"));
    assert_eq!(say(&mut ui, "K KZ2X/1").await, said("Message KZ2X/1 killed.\n"));
    assert_eq!(say(&mut ui, "K WX/1").await, said("Not authorized to kill this message.\n"));
}

#[tokio::test]
async fn mail_to_the_internet_is_in_a_sent_area_of_its_senders() {
    let messages = station_with_mail();
    let mut ui = ui_of(&messages, "N7LEM", false);
    assert_eq!(say(&mut ui, "AREA SENT").await, said("No area SENT.\n"));
    compose(&mut ui, "SENT/1", "SMTP:a@b.example", "Hi", "body").await;
    assert_eq!(say(&mut ui, "AREA sent").await, said("Area SENT: 1 message, 0 new.\n"));
    assert_eq!(say(&mut ui, "LR").await, listing(&["    1 P   N    N7LEM      SENT       Hi\n"]));
    let mut other = ui_of(&messages, "VK2DOT", false);
    assert_eq!(
        say_as(&mut other, "VK2DOT", "AREA N7LEM.SENT").await,
        said("No area N7LEM.SENT.\n")
    );
    let mut sysop = ui_of(&messages, "KZ2X", true);
    assert_eq!(
        say_as(&mut sysop, "KZ2X", "AREA N7LEM.SENT").await,
        said("Area N7LEM.SENT: 1 message, 1 new.\n")
    );
    assert_eq!(say_as(&mut sysop, "KZ2X", "K 1").await, said("Message N7LEM.SENT/1 killed.\n"));
    assert_eq!(say(&mut ui, "R SENT/1").await, said("Message SENT/1 has been killed.\n"));
}

#[tokio::test]
async fn a_bulletin_to_sent_is_refused() {
    let mut ui = make_text_ui();
    say(&mut ui, "SB SENT").await;
    let composition = left_to_compose(&mut ui);
    assert_eq!(
        ui.store_message(&composition, "Hi", "all").await,
        said("Message rejected by filter.\n")
    );
}

#[tokio::test]
async fn a_download_is_named_by_its_file_in_the_current_area() {
    use crate::session::mode::didadit::Transfer;
    let mut ui = ui_of(&station_with_mail(), "N7LEM", false);
    let sending = |id: u32, name: &str| {
        vec![
            Response::Output(format!("Sending {name} over DIDADIT.\n")),
            Response::Transition(Next::Didadit(Transfer::Download {
                id: message::Id(id),
                name: name.to_owned(),
            })),
        ]
    };
    assert_eq!(say(&mut ui, "DD 1_Hello.txt").await, sending(2, "1_Hello.txt"));
    assert_eq!(say(&mut ui, "DD WX/1_Rain.txt").await, sending(1, "1_Rain.txt"));
    say(&mut ui, "AREA WX").await;
    assert_eq!(say(&mut ui, "DD 2").await, sending(3, "2_Snow.txt"));
    assert_eq!(say(&mut ui, "DD 3").await, said("No such message.\n"));
}
