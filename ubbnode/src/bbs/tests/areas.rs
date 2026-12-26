// SPDX-License-Identifier: ISC

use super::*;
use urf_mail::message::Type::{Bulletin, Personal};

pub(super) const HEADER: &str = "   ID Typ Stat From       To         Subject\n";
pub(super) const RAIN: &str = "    1 B   N    W1AW       WX         Rain\n";
const HELLO: &str = "    1 P   N    W1AW       N7LEM      Hello\n";
const SNOW: &str = "    2 B   N    KZ2X       WX         Snow\n";
const LUNCH: &str = "    2 P   N    KZ2X       N7LEM      Lunch\n";
const OPENING: &str = "    1 B   N    W1AW       DX         Opening\n";

pub(super) fn listing(lines: &[&str]) -> Vec<Response> {
    said(&format!("{HEADER}{}", lines.concat()))
}

async fn arrives(
    messages: &messagesd_client::message::Handle,
    kind: message::Type,
    from: &str,
    to: &str,
    subject: &str,
) {
    let new = urf_mail::message::testing::new_message(
        kind,
        from,
        to,
        subject,
        urf_mail::message::testing::NOW,
    );
    messages.create_message(new, "text").await.unwrap();
}

pub(super) async fn station_with_mail() -> messagesd_client::Client {
    use messagesd::test_util::{served_as, station, stores};
    let gateway =
        messagesd::Station { isp_gateway: true, ..station(&urf::station::testing::id("N7LEM")) };
    let messagesd = served_as(stores(), gateway).client;
    let messages = &messagesd.messages;
    arrives(messages, Bulletin, "W1AW", "WX", "Rain").await;
    arrives(messages, Personal, "W1AW", "N7LEM", "Hello").await;
    arrives(messages, Bulletin, "KZ2X", "WX", "Snow").await;
    arrives(messages, Personal, "KZ2X", "N7LEM", "Lunch").await;
    arrives(messages, Personal, "W1AW", "K1ABC", "Theirs").await;
    arrives(messages, Bulletin, "W1AW", "DX", "Opening").await;
    messagesd
}

pub(super) fn ui_of(messagesd: &messagesd_client::Client, call: &str) -> TextUi {
    let config = BbsConfig { isp_gateway: true, ..BbsConfig::default() };
    TestBbs { config, ..TestBbs::over(messagesd.clone()) }.ui(call)
}

#[tokio::test]
async fn area_says_which_area_is_current_and_goes_to_another() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 2 messages, 2 new.\n"));
    assert_eq!(say(&mut ui, "ar wx").await, said("Area /WX: 2 messages, 2 new.\n"));
    say(&mut ui, "R 1").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /WX: 2 messages, 1 new.\n"));
    assert_eq!(say(&mut ui, "AREA DX").await, said("Area /DX: 1 message, 1 new.\n"));
    assert_eq!(say(&mut ui, "AREA n7lem").await, said("Area /N7LEM: 2 messages, 2 new.\n"));
    assert_eq!(say(&mut ui, "AREA WX DX").await, said("*** Usage: AR[EA] [name]\n"));
}

#[tokio::test]
async fn an_area_is_named_with_or_without_the_slash_of_the_root() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    let sent = said("Area /N7LEM/SENT: 4 messages, 0 new.\n");
    for name in ["SENT", "N7LEM/SENT", "/N7LEM/SENT", "/n7lem/sent"] {
        say(&mut ui, "AREA /DX").await;
        assert_eq!(say(&mut ui, &format!("AREA {name}")).await, sent, "{name}");
    }
    assert_eq!(say(&mut ui, "AREA /DX").await, said("Area /DX: 1 message, 1 new.\n"));
    assert_eq!(say(&mut ui, "AREA /SENT").await, said("No area /SENT.\n"));
    assert_eq!(say(&mut ui, "AREA /WX/NE").await, said("No area /WX/NE.\n"));
    assert_eq!(
        say(&mut ui, "AREA WX/").await,
        said("*** AREA: name takes an area's name, not \"WX/\"\n")
    );
    assert_eq!(say(&mut ui, "AREA").await, said("Area /DX: 1 message, 1 new.\n"));
}

#[tokio::test]
async fn a_message_is_named_in_full_as_it_is_by_its_area_and_number() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    for name in ["SENT/1", "N7LEM/SENT/1", "/N7LEM/SENT/1", "/n7lem/sent/1"] {
        assert_eq!(say(&mut ui, &format!("L {name}")).await, listing(&[YES]), "{name}");
    }
    assert_eq!(say(&mut ui, "L /WX/1-2").await, listing(&[RAIN, SNOW]));
    assert_eq!(say(&mut ui, "L /WX/1-2/from=kz2x").await, listing(&[SNOW]));
    assert_eq!(say(&mut ui, "MARK TODO /WX/1 /N7LEM/SENT/4").await, said("2 added to todo.\n"));
    assert_eq!(say(&mut ui, "K /N7LEM/SENT/1").await, said("Message /N7LEM/SENT/1 killed.\n"));
}

#[tokio::test]
async fn an_area_with_nothing_the_user_may_read_is_no_area() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    say(&mut ui, "AREA DX").await;
    assert_eq!(say(&mut ui, "AREA k1abc").await, said("No area /K1ABC.\n"));
    assert_eq!(say(&mut ui, "AREA NOWHERE").await, said("No area /NOWHERE.\n"));
    assert_eq!(say(&mut ui, "AREA").await, said("Area /DX: 1 message, 1 new.\n"));
}

#[tokio::test]
async fn ones_own_area_may_be_empty() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 0 messages, 0 new.\n"));
    assert_eq!(say(&mut ui, "AREA N7LEM").await, said("Area /N7LEM: 0 messages, 0 new.\n"));
    assert_eq!(say(&mut ui, "L").await, said("No messages.\n"));
}

#[tokio::test]
async fn an_area_counts_the_messages_it_has_and_not_its_highest_number() {
    let messagesd = station_with_mail().await;
    let mut ui = ui_of(&messagesd, "N7LEM");
    assert_eq!(
        say(&mut ui, "K 1-2").await,
        said("Message /N7LEM/1 killed.\nMessage /N7LEM/2 killed.\n")
    );
    arrives(&messagesd.messages, Personal, "W1AW", "N7LEM", "Again").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 1 message, 1 new.\n"));
    assert_eq!(say(&mut ui, "L").await, listing(&["    3 P   N    W1AW       N7LEM      Again\n"]));
}

#[tokio::test]
async fn a_list_that_names_no_place_is_of_the_current_area() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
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
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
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
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    let hello = "Message /N7LEM/1 P N\nFrom: W1AW\nTo: N7LEM\nSubject: Hello\n\ntext\n";
    let rain = "Message /WX/1 B N\nFrom: W1AW\nTo: WX\nSubject: Rain\n\ntext\n";
    let snow = "Message /WX/2 B N\nFrom: KZ2X\nTo: WX\nSubject: Snow\n\ntext\n";
    assert_eq!(say(&mut ui, "R 1").await, said(hello));
    assert_eq!(say(&mut ui, "R wx/1").await, said(rain));
    say(&mut ui, "AREA WX").await;
    assert_eq!(say(&mut ui, "R 1").await, said(rain));
    assert_eq!(say(&mut ui, "R 3").await, said("Message /WX/3 not found.\n"));
    assert_eq!(
        say(&mut ui, "R 1-9").await,
        said(&format!("{rain}{snow}")),
        "a range is what there is in it"
    );
    assert_eq!(say(&mut ui, "R 3-9").await, said("No messages.\n"));
}

#[tokio::test]
async fn a_sender_may_name_the_message_in_the_area_of_whom_it_is_to() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    compose(&mut ui, "/N7LEM/SENT/1", "KZ2X", "Yes", "At noon").await;
    assert_eq!(say(&mut ui, "AREA KZ2X").await, said("Area /KZ2X: 1 message, 0 new.\n"));
    assert_eq!(say(&mut ui, "K KZ2X/1").await, said("Message /KZ2X/1 killed.\n"));
    assert_eq!(say(&mut ui, "K WX/1").await, said("Not authorized to kill this message.\n"));
}

#[tokio::test]
async fn mail_to_the_internet_is_in_its_senders_sent_area() {
    let messagesd = station_with_mail().await;
    let mut ui = ui_of(&messagesd, "N7LEM");
    assert_eq!(say(&mut ui, "AREA SENT").await, said("Area /N7LEM/SENT: 0 messages, 0 new.\n"));
    compose(&mut ui, "/N7LEM/SENT/1", "SMTP:a@b.example", "Hi", "body").await;
    assert_eq!(say(&mut ui, "AREA sent").await, said("Area /N7LEM/SENT: 1 message, 0 new.\n"));
    assert_eq!(say(&mut ui, "LR").await, listing(&["    1 P   N    N7LEM      a@b.exampl Hi\n"]));
    let mut other = ui_of(&messagesd, "VK2DOT");
    assert_eq!(
        say_as(&mut other, "VK2DOT", "AREA N7LEM/SENT").await,
        said("No area /N7LEM/SENT.\n")
    );
    let mut sysop = ui_of(&messagesd, "KZ2X");
    assert_eq!(
        say_as_sysop(&mut sysop, "KZ2X", "AREA N7LEM/SENT").await,
        said("Area /N7LEM/SENT: 1 message, 1 new.\n")
    );
    assert_eq!(
        say_as_sysop(&mut sysop, "KZ2X", "K 1").await,
        said("Message /N7LEM/SENT/1 killed.\n")
    );
    assert_eq!(say(&mut ui, "R SENT/1").await, said("Message /N7LEM/SENT/1 has been killed.\n"));
}

const YES: &str = "    1 P   N    N7LEM      K1ABC      Yes\n";
const FOG: &str = "    2 B   N    N7LEM      WX         Fog\n";
const NOTE: &str = "    3 P   N    N7LEM      N7LEM      Note\n";
const HI: &str = "    4 P   N    N7LEM      a@b.exampl Hi\n";

async fn n7lem_who_has_sent_four(messagesd: &messagesd_client::Client) -> TextUi {
    let mut ui = ui_of(messagesd, "N7LEM");
    compose(&mut ui, "/N7LEM/SENT/1", "K1ABC", "Yes", "At noon").await;
    compose(&mut ui, "/N7LEM/SENT/2", "/bulletin WX", "Fog", "Thick").await;
    compose(&mut ui, "/N7LEM/SENT/3", "N7LEM", "Note", "Buy solder").await;
    compose(&mut ui, "/N7LEM/SENT/4", "SMTP:a@b.example", "Hi", "body").await;
    ui
}

#[tokio::test]
async fn the_sent_area_has_everything_its_user_sent_and_says_whom_each_message_is_to() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    assert_eq!(say(&mut ui, "AREA SENT").await, said("Area /N7LEM/SENT: 4 messages, 0 new.\n"));
    for (line, shown) in [
        ("L", said("No messages.\n")),
        ("LR", listing(&[HI, NOTE, FOG, YES])),
        ("LL 2", listing(&[NOTE, HI])),
        ("L 2-3", listing(&[FOG, NOTE])),
        ("L> WX", listing(&[FOG])),
    ] {
        assert_eq!(say(&mut ui, line).await, shown, "{line}");
    }
    say(&mut ui, "AREA N7LEM").await;
    assert_eq!(say(&mut ui, "L SENT/1").await, listing(&[YES]));
}

#[tokio::test]
async fn a_list_of_several_areas_shows_each_message_once_in_its_addressees_area() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    let yes = "    2 P   N    N7LEM      K1ABC      Yes\n";
    let fog = "    3 B   N    N7LEM      WX         Fog\n";
    let note = "    3 P   N    N7LEM      N7LEM      Note\n";
    for (line, shown) in [
        ("L [all]", listing(&[RAIN, HELLO, SNOW, LUNCH, OPENING, yes, fog, note, HI])),
        ("L [new]", listing(&[RAIN, HELLO, SNOW, LUNCH, OPENING, note])),
        ("L [mine]", listing(&[HELLO, LUNCH, note])),
        ("LB WX", listing(&[RAIN, SNOW, fog])),
        ("L [from n7lem]", listing(&[yes, fog, note, HI])),
    ] {
        assert_eq!(say(&mut ui, line).await, shown, "{line}");
    }
}

#[tokio::test]
async fn either_name_of_a_message_reads_and_kills_it_and_is_the_name_in_the_answer() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    let rest = "P N\nFrom: N7LEM\nTo: K1ABC\nSubject: Yes\n\nAt noon\n";
    assert_eq!(say(&mut ui, "R SENT/1").await, said(&format!("Message /N7LEM/SENT/1 {rest}")));
    assert_eq!(say(&mut ui, "R K1ABC/2").await, said(&format!("Message /K1ABC/2 {rest}")));
    assert_eq!(say(&mut ui, "K SENT/1").await, said("Message /N7LEM/SENT/1 killed.\n"));
    assert_eq!(say(&mut ui, "R K1ABC/2").await, said("Message /K1ABC/2 has been killed.\n"));
    assert_eq!(say(&mut ui, "UNK K1ABC/2").await, said("Message /K1ABC/2 restored.\n"));
    assert_eq!(say(&mut ui, "K K1ABC/2").await, said("Message /K1ABC/2 killed.\n"));
    assert_eq!(say(&mut ui, "R SENT/1").await, said("Message /N7LEM/SENT/1 has been killed.\n"));
}

#[tokio::test]
async fn a_note_to_oneself_is_new_in_ones_own_area_and_read_in_each_area_apart() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 3 messages, 3 new.\n"));
    say(&mut ui, "R SENT/3").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 3 messages, 3 new.\n"));
    say(&mut ui, "AREA SENT").await;
    assert_eq!(say(&mut ui, "MARK SEEN 3 /DELETE").await, said("1 taken from seen.\n"));
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM/SENT: 4 messages, 1 new.\n"));
    say(&mut ui, "R N7LEM/3").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM/SENT: 4 messages, 1 new.\n"));
    let read_by_its_addressee = "    3 P   Y    N7LEM      N7LEM      Note\n";
    assert_eq!(say(&mut ui, "L").await, listing(&[read_by_its_addressee]));
    assert_eq!(say(&mut ui, "AREA N7LEM").await, said("Area /N7LEM: 3 messages, 2 new.\n"));
}

#[tokio::test]
async fn what_a_list_showed_is_read_in_the_area_it_was_listed_in() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    say(&mut ui, "MARK SEEN SENT/1-4 /DELETE").await;
    say(&mut ui, "R [list [mine]]").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 3 messages, 0 new.\n"));
    assert_eq!(say(&mut ui, "AREA SENT").await, said("Area /N7LEM/SENT: 4 messages, 4 new.\n"));
    say(&mut ui, "R [list 3]").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM/SENT: 4 messages, 3 new.\n"));
}

#[tokio::test]
async fn a_mark_in_the_sent_area_is_listed_as_sent() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    assert_eq!(say(&mut ui, "MARK TODO SENT/1,4").await, said("2 added to todo.\n"));
    assert_eq!(
        say(&mut ui, "MARK").await,
        said(concat!(
            "/K1ABC       seen           1\n",
            "/N7LEM/SENT  seen           4\n",
            "/N7LEM/SENT  todo           2\n",
            "/WX          seen           1\n",
        ))
    );
    say(&mut ui, "AREA SENT").await;
    assert_eq!(say(&mut ui, "L [and 1-4 [sequence todo]]").await, listing(&[YES, HI]));
}

#[tokio::test]
async fn a_message_marked_by_both_of_its_names_is_marked_in_both_areas() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    assert_eq!(say(&mut ui, "MARK TODO /K1ABC/2 SENT/1").await, said("2 added to todo.\n"));
    assert_eq!(
        say(&mut ui, "MARK").await,
        said(concat!(
            "/K1ABC       seen           1\n",
            "/K1ABC       todo           1\n",
            "/N7LEM/SENT  seen           4\n",
            "/N7LEM/SENT  todo           1\n",
            "/WX          seen           1\n",
        ))
    );
    assert_eq!(say(&mut ui, "MARK TODO SENT/1 /K1ABC/2").await, said("0 added to todo.\n"));
    assert_eq!(
        say(&mut ui, "MARK TODO SENT/1 /K1ABC/2 /DELETE").await,
        said("2 taken from todo.\n")
    );
}

#[tokio::test]
async fn within_selects_the_messages_of_an_area_and_leaves_the_current_area_alone() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    let fog = "    3 B   N    N7LEM      WX         Fog\n";
    for (line, shown) in [
        ("L [within SENT]", listing(&[YES, FOG, NOTE, HI])),
        ("L [within /N7LEM/SENT]", listing(&[YES, FOG, NOTE, HI])),
        ("L [within WX]", listing(&[RAIN, SNOW, fog])),
        ("L [within /WX]", listing(&[RAIN, SNOW, fog])),
        ("L [within NOSUCH]", said("No messages.\n")),
        ("L [within]", said("*** Usage: WITHIN name\n")),
        ("L [within WX/]", said("*** WITHIN: name takes an area's name, not \"WX/\"\n")),
    ] {
        assert_eq!(say(&mut ui, line).await, shown, "{line}");
        assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 3 messages, 3 new.\n"));
    }
}

#[tokio::test]
async fn a_sequence_is_listed_within_the_area_it_was_marked_in() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    assert_eq!(say(&mut ui, "MARK TODO SENT/1").await, said("1 added to todo.\n"));
    assert_eq!(say(&mut ui, "L [sequence todo]").await, said("No messages.\n"));
    assert_eq!(say(&mut ui, "L [and [within SENT] [sequence todo]]").await, listing(&[YES]));
    assert_eq!(say(&mut ui, "MARK TODO [within SENT]").await, said("3 added to todo.\n"));
}

#[tokio::test]
async fn nobody_else_finds_a_message_in_a_users_sent_area() {
    let messagesd = station_with_mail().await;
    n7lem_who_has_sent_four(&messagesd).await;
    let mut other = ui_of(&messagesd, "K1ABC");
    for (line, answer) in [
        ("AREA N7LEM/SENT", "No area /N7LEM/SENT.\n"),
        ("R N7LEM/SENT/1", "Message /N7LEM/SENT/1 not found.\n"),
        ("K N7LEM/SENT/1", "Message /N7LEM/SENT/1 not found.\n"),
        ("SR N7LEM/SENT/1", "Message /N7LEM/SENT/1 not found.\n"),
        ("DD N7LEM/SENT/1_Yes.txt", "Message /N7LEM/SENT/1 not found.\n"),
        ("L N7LEM/SENT/1-9", "No messages.\n"),
        ("L [within N7LEM/SENT]", "No messages.\n"),
        ("MARK TODO N7LEM/SENT/1-9", "0 added to todo.\n"),
    ] {
        assert_eq!(say_as(&mut other, "K1ABC", line).await, said(answer), "{line}");
    }
    let mut sysop = ui_of(&messagesd, "KZ2X");
    assert_eq!(say_as_sysop(&mut sysop, "KZ2X", "L N7LEM/SENT/1").await, listing(&[YES]));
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
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    let sending = |message: &str, file: &str| {
        vec![
            Response::Output(format!("Sending {file} over DIDADIT.\n")),
            Response::Transition(Next::Didadit(Box::new(Transfer::Download {
                message: urf_mail::message::testing::name(message),
                file: file.to_owned(),
            }))),
        ]
    };
    assert_eq!(say(&mut ui, "DD 1_Hello.txt").await, sending("N7LEM/1", "1_Hello.txt"));
    assert_eq!(say(&mut ui, "DD WX/1_Rain.txt").await, sending("WX/1", "1_Rain.txt"));
    say(&mut ui, "AREA WX").await;
    assert_eq!(say(&mut ui, "DD 2").await, sending("WX/2", "2_Snow.txt"));
    assert_eq!(say(&mut ui, "DD 3").await, said("Message /WX/3 not found.\n"));
    compose(&mut ui, "/N7LEM/SENT/1", "K1ABC", "Yes", "At noon").await;
    for file in ["SENT/1_Yes.txt", "/N7LEM/SENT/1_Yes.txt"] {
        let sent = sending("N7LEM/SENT/1", "1_Yes.txt");
        assert_eq!(say(&mut ui, &format!("DD {file}")).await, sent, "{file}");
    }
}

#[tokio::test]
async fn asking_for_a_download_does_not_mark_the_message() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    say(&mut ui, "DD 1_Hello.txt").await;
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 2 messages, 2 new.\n"));
    assert_eq!(say(&mut ui, "L").await, listing(&[HELLO, LUNCH]));
}

#[tokio::test]
async fn a_message_is_read_by_the_serial_that_the_header_beacon_gives() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    let snow = "Message /WX/2 B N\nFrom: KZ2X\nTo: WX\nSubject: Snow\n\ntext\n";
    assert_eq!(say(&mut ui, "R #3").await, said(snow));
    assert_eq!(say(&mut ui, "AREA WX").await, said("Area /WX: 2 messages, 1 new.\n"));
    let opening = "Message /DX/1 B N\nFrom: W1AW\nTo: DX\nSubject: Opening\n\ntext\n";
    assert_eq!(say(&mut ui, "R #6 #3").await, said(&format!("{opening}{snow}")));
}

#[tokio::test]
async fn a_serial_that_names_no_message_or_one_of_anothers_is_refused_as_a_name_is() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    assert_eq!(say(&mut ui, "R #99").await, said("Message #99 not found.\n"));
    assert_eq!(say(&mut ui, "R K1ABC/1").await, said("Not authorized to read this message.\n"));
    assert_eq!(say(&mut ui, "R #5").await, said("Not authorized to read this message.\n"));
    assert_eq!(
        say(&mut ui, "R #x").await,
        said("*** READ: which takes a message list, not \"#x\"\n")
    );
}

#[tokio::test]
async fn a_serial_is_taken_wherever_a_messages_name_is() {
    let mut ui = n7lem_who_has_sent_four(&station_with_mail().await).await;
    say(&mut ui, "MKAREA N7LEM/SAVED").await;
    for (line, answered) in [
        ("K #99", "Message #99 not found.\n"),
        ("K #5", "Not authorized to kill this message.\n"),
        ("K #2", "Message /N7LEM/1 killed.\n"),
        ("R #2", "Message /N7LEM/1 has been killed.\n"),
        ("UNK #2", "Message /N7LEM/1 restored.\n"),
        ("MARK TODO #1 #2", "2 added to todo.\n"),
        ("FILE #1 N7LEM/SAVED", "Message /WX/1 filed as /N7LEM/SAVED/1.\n"),
        ("SR #99", "Message #99 not found.
"),
        ("SC #99 VK2DOT", "Message #99 not found.
"),
        ("SR #5", "That message is not yours.\n"),
        ("SC #5 VK2DOT", "That message is not yours.\n"),
    ] {
        assert_eq!(say(&mut ui, line).await, said(answered), "{line}");
    }
    assert_eq!(say(&mut ui, "L #1").await, listing(&[RAIN]));
    assert_eq!(say(&mut ui, "L [and [bulletins] #3]").await, listing(&[SNOW]));
    assert_eq!(say(&mut ui, "L #5").await, said("No messages.\n"));
}

#[tokio::test]
async fn a_serial_names_a_message_by_the_first_of_its_places_that_the_user_may_open() {
    let messagesd = station_with_mail().await;
    let mut ui = n7lem_who_has_sent_four(&messagesd).await;
    say(&mut ui, "MKAREA N7LEM/SAVED").await;
    say(&mut ui, "MOVE 1 N7LEM/SAVED").await;
    let hello = "P N\nFrom: W1AW\nTo: N7LEM\nSubject: Hello\n\ntext\n";
    assert_eq!(say(&mut ui, "R #2").await, said(&format!("Message /N7LEM/SAVED/1 {hello}")));
    let mut sender = ui_of(&messagesd, "W1AW");
    let read = hello.replacen("P N", "P Y", 1);
    assert_eq!(
        say_as(&mut sender, "W1AW", "R #2").await,
        said(&format!("Message /W1AW/SENT/2 {read}"))
    );
    assert_eq!(say_as(&mut sender, "W1AW", "R #10").await, said("Message #10 not found.\n"));
    let mut sysop = ui_of(&messagesd, "KZ2X");
    assert_eq!(
        say_as_sysop(&mut sysop, "KZ2X", "K #10").await,
        said("Message /N7LEM/SENT/4 killed.\n")
    );
}
