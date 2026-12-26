// SPDX-License-Identifier: ISC

use super::areas::{HEADER, RAIN, listing, station_with_mail, ui_of};
use super::*;

async fn n7lem_with_saved() -> TextUi {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    let made = say(&mut ui, "MKAREA N7LEM/SAVED").await;
    assert_eq!(made, said("Area /N7LEM/SAVED made.\n"));
    ui
}

#[tokio::test]
async fn an_area_is_made_gone_to_while_it_is_empty_and_removed() {
    let mut ui = n7lem_with_saved().await;
    let empty = said("Area /N7LEM/SAVED: 0 messages, 0 new.\n");
    assert_eq!(say(&mut ui, "AREA N7LEM/SAVED").await, empty);
    assert_eq!(say(&mut ui, "L").await, said("No messages.\n"));
    assert_eq!(
        say(&mut ui, "MKAREA /n7lem/saved").await,
        said("There is already an area /N7LEM/SAVED.\n")
    );
    say(&mut ui, "AREA WX").await;
    assert_eq!(say(&mut ui, "RMAREA n7lem/saved").await, said("Area /N7LEM/SAVED removed.\n"));
    assert_eq!(say(&mut ui, "AREA").await, said("Area /WX: 2 messages, 2 new.\n"));
    assert_eq!(say(&mut ui, "AREA N7LEM/SAVED").await, said("No area /N7LEM/SAVED.\n"));
    assert_eq!(say(&mut ui, "RMAREA N7LEM/SAVED").await, said("No area /N7LEM/SAVED.\n"));
}

#[tokio::test]
async fn a_user_who_removes_the_current_area_is_in_their_own() {
    let mut ui = n7lem_with_saved().await;
    say(&mut ui, "AREA N7LEM/SAVED").await;
    assert_eq!(
        say(&mut ui, "RMAREA N7LEM/SAVED").await,
        said("Area /N7LEM/SAVED removed.\nArea /N7LEM: 2 messages, 2 new.\n")
    );
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 2 messages, 2 new.\n"));
}

#[tokio::test]
async fn an_area_is_made_only_under_ones_own_and_with_a_name_that_can_be_typed() {
    let mut ui = ui_of(&station_with_mail().await, "N7LEM");
    for (line, shown) in [
        (
            "MKAREA SAVED",
            "No area can be made with the name /SAVED.  A name is like /N7LEM/SAVED.\n",
        ),
        (
            "MKAREA N7LEM/2026",
            "No area can be made with the name /N7LEM/2026.  A name is like /N7LEM/SAVED.\n",
        ),
        (
            "MKAREA SENT",
            "No area can be made with the name /N7LEM/SENT.  A name is like /N7LEM/SAVED.\n",
        ),
        ("MKAREA K1ABC/SAVED", "Area /K1ABC/SAVED is not yours.\n"),
        ("RMAREA K1ABC/SAVED", "Area /K1ABC/SAVED is not yours.\n"),
        ("RMAREA SENT", "Area /N7LEM/SENT cannot be removed.\n"),
        ("RMAREA N7LEM", "Area /N7LEM cannot be removed.\n"),
        ("MKAREA", "*** Usage: MKAREA name\n"),
        ("RMAREA", "*** Usage: RMAREA name\n"),
    ] {
        assert_eq!(say(&mut ui, line).await, said(shown), "{line}");
    }
}

#[tokio::test]
async fn a_filed_message_is_in_both_areas_and_a_moved_one_in_the_second() {
    let mut ui = n7lem_with_saved().await;
    assert_eq!(
        say(&mut ui, "FILE WX/1 N7LEM/SAVED").await,
        said("Message /WX/1 filed as /N7LEM/SAVED/1.\n")
    );
    assert_eq!(
        say(&mut ui, "MOVE 1-2 N7LEM/SAVED").await,
        said(
            "Message /N7LEM/1 moved to /N7LEM/SAVED/2.\nMessage /N7LEM/2 moved to /N7LEM/SAVED/3.\n"
        )
    );
    assert_eq!(say(&mut ui, "AREA WX").await, said("Area /WX: 2 messages, 2 new.\n"));
    assert_eq!(say(&mut ui, "AREA N7LEM").await, said("Area /N7LEM: 0 messages, 0 new.\n"));
    assert_eq!(
        say(&mut ui, "AREA N7LEM/SAVED").await,
        said("Area /N7LEM/SAVED: 3 messages, 3 new.\n")
    );
    let hello = "    2 P   N    W1AW       N7LEM      Hello\n";
    let lunch = "    3 P   N    KZ2X       N7LEM      Lunch\n";
    assert_eq!(say(&mut ui, "L").await, listing(&[RAIN, hello, lunch]));
    assert_eq!(say(&mut ui, "L [within n7lem/saved]").await, listing(&[RAIN, hello, lunch]));
    assert_eq!(say(&mut ui, "L [mine]").await, listing(&[hello, lunch]));
    assert_eq!(
        say(&mut ui, "R 2").await,
        said("Message /N7LEM/SAVED/2 P N\nFrom: W1AW\nTo: N7LEM\nSubject: Hello\n\ntext\n")
    );
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM/SAVED: 3 messages, 2 new.\n"));
}

#[tokio::test]
async fn a_message_that_was_read_is_not_new_where_it_is_moved_to() {
    let mut ui = n7lem_with_saved().await;
    say(&mut ui, "R 1").await;
    say(&mut ui, "MOVE 1-2 N7LEM/SAVED").await;
    assert_eq!(
        say(&mut ui, "AREA N7LEM/SAVED").await,
        said("Area /N7LEM/SAVED: 2 messages, 1 new.\n")
    );
}

#[tokio::test]
async fn a_message_is_taken_out_and_its_number_is_not_given_again() {
    let mut ui = n7lem_with_saved().await;
    say(&mut ui, "FILE WX/1 N7LEM/SAVED").await;
    say(&mut ui, "AREA N7LEM/SAVED").await;
    assert_eq!(
        say(&mut ui, "UNFILE 1").await,
        said("Message /N7LEM/SAVED/1 taken out of its area.\n")
    );
    assert_eq!(say(&mut ui, "UNFILE 1").await, said("Message /N7LEM/SAVED/1 not found.\n"));
    assert_eq!(
        say(&mut ui, "FILE WX/1 N7LEM/SAVED").await,
        said("Message /WX/1 filed as /N7LEM/SAVED/2.\n")
    );
}

#[tokio::test]
async fn what_is_not_filed_moved_or_taken_out_is_answered_with_the_reason() {
    let mut ui = n7lem_with_saved().await;
    for (line, shown) in [
        ("FILE 9 N7LEM/SAVED", "Message /N7LEM/9 not found.\n"),
        ("FILE K1ABC/1 N7LEM/SAVED", "Not authorized to file this message.\n"),
        ("FILE 1 N7LEM/OTHER", "No area /N7LEM/OTHER.\n"),
        ("FILE 1 K1ABC/SAVED", "Area /K1ABC/SAVED is not yours.\n"),
        ("FILE 1 SENT", "Area /N7LEM/SENT takes only the messages that belong in it.\n"),
        ("MOVE WX/1 N7LEM/SAVED", "Area /WX is not yours.\n"),
        ("UNFILE WX/1", "Area /WX is not yours.\n"),
        ("UNFILE 1", "Message /N7LEM/1 is in no other area of its user's.  Move it or kill it.\n"),
        ("FILE 1", "*** Usage: FILE which area\n"),
        ("MOVE 1", "*** Usage: MOVE which area\n"),
        ("UNFILE", "*** Usage: UNFILE which...\n"),
    ] {
        assert_eq!(say(&mut ui, line).await, said(shown), "{line}");
    }
    assert_eq!(say(&mut ui, "AREA").await, said("Area /N7LEM: 2 messages, 2 new.\n"));
}

#[tokio::test]
async fn an_area_with_something_in_it_is_not_removed() {
    let mut ui = n7lem_with_saved().await;
    say(&mut ui, "FILE WX/1 N7LEM/SAVED").await;
    let refused = said("Area /N7LEM/SAVED is not empty.\n");
    assert_eq!(say(&mut ui, "RMAREA N7LEM/SAVED").await, refused);
    say(&mut ui, "UNFILE N7LEM/SAVED/1").await;
    say(&mut ui, "MKAREA N7LEM/SAVED/NETS").await;
    assert_eq!(say(&mut ui, "RMAREA N7LEM/SAVED").await, refused);
}

#[tokio::test]
async fn a_message_killed_where_it_was_filed_is_killed_everywhere() {
    let mut ui = n7lem_with_saved().await;
    say(&mut ui, "FILE 1 N7LEM/SAVED").await;
    assert_eq!(say(&mut ui, "K 1").await, said("Message /N7LEM/1 killed.\n"));
    assert_eq!(
        say(&mut ui, "R N7LEM/SAVED/1").await,
        said("Message /N7LEM/SAVED/1 has been killed.\n")
    );
}

#[tokio::test]
async fn the_areas_a_user_made_are_listed_after_the_bulletins() {
    let messagesd = station_with_mail().await;
    let mut ui = ui_of(&messagesd, "N7LEM");
    say(&mut ui, "MKAREA N7LEM/SAVED").await;
    say(&mut ui, "MKAREA N7LEM/NETS").await;
    say(&mut ui, "FILE 1-2 N7LEM/SAVED").await;
    say(&mut ui, "R N7LEM/SAVED/1").await;
    assert_eq!(
        say(&mut ui, "LC").await,
        said(concat!(
            "/DX            1     1\n",
            "/WX            2     2\n",
            "/N7LEM/NETS     0     0\n",
            "/N7LEM/SAVED     2     1\n",
        ))
    );
    let mut other = ui_of(&messagesd, "VK2DOT");
    assert_eq!(
        say_as(&mut other, "VK2DOT", "LC").await,
        said(concat!("/DX            1     1\n", "/WX            2     2\n"))
    );
}

#[tokio::test]
async fn the_areas_are_listed_where_there_are_no_bulletins() {
    let mut ui = make_text_ui();
    assert_eq!(say(&mut ui, "LC").await, said("No bulletins.\n"));
    say(&mut ui, "MKAREA N7LEM/SAVED").await;
    assert_eq!(say(&mut ui, "LC").await, said("/N7LEM/SAVED     0     0\n"));
}

#[tokio::test]
async fn the_sysop_makes_an_area_for_a_user_and_nobody_else_goes_there() {
    let messagesd = station_with_mail().await;
    let mut sysop = ui_of(&messagesd, "KZ2X");
    let made = say_as_sysop(&mut sysop, "KZ2X", "MKAREA N7LEM/SAVED").await;
    assert_eq!(made, said("Area /N7LEM/SAVED made.\n"));
    let empty = said("Area /N7LEM/SAVED: 0 messages, 0 new.\n");
    assert_eq!(say_as_sysop(&mut sysop, "KZ2X", "AREA N7LEM/SAVED").await, empty);
    assert_eq!(say(&mut ui_of(&messagesd, "N7LEM"), "AREA N7LEM/SAVED").await, empty);
    let mut other = ui_of(&messagesd, "VK2DOT");
    assert_eq!(
        say_as(&mut other, "VK2DOT", "AREA N7LEM/SAVED").await,
        said("No area /N7LEM/SAVED.\n")
    );
}

#[tokio::test]
async fn a_message_moved_from_the_sent_area_is_listed_under_the_place_it_has() {
    let mut ui = n7lem_with_saved().await;
    compose(&mut ui, "/N7LEM/SENT/1", "SMTP:a@b.example", "Hi", "body").await;
    assert_eq!(
        say(&mut ui, "MOVE SENT/1 N7LEM/SAVED").await,
        said("Message /N7LEM/SENT/1 moved to /N7LEM/SAVED/1.\n")
    );
    assert_eq!(
        say(&mut ui, "L [from n7lem]").await,
        said(&format!("{HEADER}    1 P   N    N7LEM      a@b.exampl Hi\n"))
    );
    assert_eq!(say(&mut ui, "AREA SENT").await, said("Area /N7LEM/SENT: 0 messages, 0 new.\n"));
}
