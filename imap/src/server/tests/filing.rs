// SPDX-License-Identifier: ISC

use super::*;

async fn make(conn: &mut Connection<'_>, mailbox: &str) {
    assert_eq!(
        answer(conn, &format!("M1 CREATE {mailbox}")).await,
        "M1 OK CREATE completed\r\n",
        "{mailbox}"
    );
}

async fn texts(conn: &mut Connection<'_>, mailbox: &str) -> String {
    answer(conn, &format!("T1 SELECT {mailbox}")).await;
    answer(conn, "T2 FETCH 1:* (UID BODY.PEEK[TEXT])").await
}

#[tokio::test(start_paused = true)]
async fn the_server_says_that_it_has_move_and_namespace() {
    let (said, _) = wrong_passwords(0, "a CAPABILITY\r\nb LOGOUT\r\n").await;
    assert_eq!(
        said,
        "* OK N7LEM IMAP4rev1 ready\r\n\
         * CAPABILITY IMAP4REV1 MOVE NAMESPACE\r\n\
         a OK CAPABILITY completed\r\n\
         * BYE Server logging out\r\n\
         b OK LOGOUT completed\r\n"
    );
}

#[tokio::test]
async fn the_users_mailboxes_and_the_bulletin_areas_are_two_namespaces() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let mut conn = connection(&ts).await;
    assert_eq!(
        answer(&mut conn, "A2 NAMESPACE").await,
        "* NAMESPACE ((\"\" \"/\")) NIL ((\"#bbs/\" \"/\"))\r\nA2 OK NAMESPACE completed\r\n"
    );
}

#[tokio::test]
async fn a_mailbox_made_under_the_inbox_is_listed_beside_it_with_those_above_and_can_be_selected() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_bulletin(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    make(&mut conn, "INBOX/Nets/HF/").await;
    assert_eq!(
        answer(&mut conn, "A2 LIST \"\" *").await,
        "* LIST () \"/\" INBOX\r\n\
         * LIST () \"/\" SENT\r\n\
         * LIST () \"/\" NETS\r\n\
         * LIST () \"/\" NETS/HF\r\n\
         * LIST () \"/\" SAVED\r\n\
         * LIST (\\Noselect) \"/\" #bbs\r\n\
         * LIST () \"/\" #bbs/WX\r\n\
         A2 OK LIST completed\r\n"
    );
    assert_eq!(
        answer(&mut conn, "A3 SELECT INBOX/Saved").await,
        "* 0 EXISTS\r\n\
         * 0 RECENT\r\n\
         * FLAGS (\\Seen \\Deleted)\r\n\
         * OK [UIDVALIDITY 1] UIDs valid\r\n\
         * OK [UIDNEXT 1] Predicted next UID\r\n\
         * OK [PERMANENTFLAGS (\\Seen \\Deleted)] Permanent flags\r\n\
         A3 OK [READ-WRITE] SELECT completed\r\n"
    );
}

#[tokio::test]
async fn a_mailbox_made_beside_the_inbox_is_an_area_under_the_users_own() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_message(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "Trash").await;
    let user = urf::station::testing::who("W1AW");
    let made = ts.messagesd.messages.made_areas(&user, Requester::User(user)).await.unwrap();
    let paths: Vec<String> = made.iter().map(|made| made.area.to_string()).collect();
    assert_eq!(paths, ["/W1AW/TRASH"]);
    assert_eq!(
        answer(&mut conn, "A2 LIST \"\" *").await,
        "* LIST () \"/\" INBOX\r\n\
         * LIST () \"/\" SENT\r\n\
         * LIST () \"/\" TRASH\r\n\
         A2 OK LIST completed\r\n"
    );
    assert_eq!(
        answer(&mut conn, "A3 LIST \"\" Trash").await,
        "* LIST () \"/\" TRASH\r\nA3 OK LIST completed\r\n"
    );
    assert_eq!(answer(&mut conn, "A4 LIST \"\" INBOX/*").await, "A4 OK LIST completed\r\n");
    assert_eq!(answer(&mut conn, "A5 SUBSCRIBE Trash").await, "A5 OK SUBSCRIBE completed\r\n");
    assert_eq!(answer(&mut conn, "A6 COPY 1 Trash").await, "A6 OK COPY completed\r\n");
    for name in ["Trash", "TRASH", "INBOX/Trash"] {
        assert_eq!(
            answer(&mut conn, &format!("A7 SELECT {name}")).await,
            "* 1 EXISTS\r\n\
             * 0 RECENT\r\n\
             * FLAGS (\\Seen \\Deleted)\r\n\
             * OK [UIDVALIDITY 1] UIDs valid\r\n\
             * OK [UIDNEXT 2] Predicted next UID\r\n\
             * OK [UNSEEN 1] Unseen messages\r\n\
             * OK [PERMANENTFLAGS (\\Seen \\Deleted)] Permanent flags\r\n\
             A7 OK [READ-WRITE] SELECT completed\r\n",
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_message_is_moved_to_and_from_a_mailbox_beside_the_inbox_and_the_mailbox_is_deleted() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_message(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "Drafts").await;
    assert_eq!(
        answer(&mut conn, "A2 MOVE 1 Drafts").await,
        "* 1 EXPUNGE\r\nA2 OK MOVE completed\r\n"
    );
    assert_eq!(answer(&mut conn, "A3 DELETE Drafts").await, "A3 NO The mailbox is not empty\r\n");
    answer(&mut conn, "A4 SELECT Drafts").await;
    assert_eq!(
        answer(&mut conn, "A5 UID MOVE 1 INBOX").await,
        "* 1 EXPUNGE\r\nA5 OK MOVE completed\r\n"
    );
    assert_eq!(answer(&mut conn, "A6 DELETE Drafts").await, "A6 OK DELETE completed\r\n");
    assert_eq!(answer(&mut conn, "A7 SELECT Drafts").await, "A7 NO No such mailbox\r\n");
}

#[tokio::test]
async fn a_name_that_is_taken_or_that_no_area_can_have_makes_no_mailbox() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_bulletin(&ts).await;
    let mut conn = connection_as(&ts, "W1AW", Login { roles: Role::Sysop.into() }).await;
    make(&mut conn, "INBOX/Saved").await;
    for name in [
        "Saved",
        "inbox/SAVED",
        "INBOX",
        "INBOX/INBOX",
        "INBOX/INBOX/Saved",
        "Sent",
        "INBOX/Sent",
        "#bbs/WX",
    ] {
        assert_eq!(
            answer(&mut conn, &format!("A2 CREATE {name}")).await,
            "A2 NO There is already such a mailbox\r\n",
            "{name}"
        );
    }
    for name in [
        "2026",
        "INBOX/2026",
        "\"Sent Items\"",
        "Sent/Old",
        "Nets/Sent",
        "INBOX//Saved",
        "#bbs",
        "#bbs/DX",
        "#bbs/W1AW",
        "#bbs/W1AW/Old",
        "#bbs/K1ABC/Old",
    ] {
        assert_eq!(
            answer(&mut conn, &format!("A3 CREATE {name}")).await,
            "A3 NO Each level of a mailbox's name is a letter and then letters, digits, - or _, \
             and is not SENT\r\n",
            "{name}"
        );
    }
    make(&mut conn, "K1ABC/Saved").await;
    assert_eq!(
        answer(&mut conn, "A5 LIST \"\" *").await,
        "* LIST () \"/\" INBOX\r\n\
         * LIST () \"/\" SENT\r\n\
         * LIST () \"/\" K1ABC\r\n\
         * LIST () \"/\" K1ABC/SAVED\r\n\
         * LIST () \"/\" SAVED\r\n\
         * LIST (\\Noselect) \"/\" #bbs\r\n\
         * LIST () \"/\" #bbs/WX\r\n\
         A5 OK LIST completed\r\n"
    );
}

#[tokio::test]
async fn a_mailbox_and_a_bulletin_area_of_the_same_name_are_two_mailboxes() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_bulletin(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "WX").await;
    make(&mut conn, "WX/Local").await;
    assert_eq!(
        answer(&mut conn, "A2 LIST \"\" *").await,
        "* LIST () \"/\" INBOX\r\n\
         * LIST () \"/\" SENT\r\n\
         * LIST () \"/\" WX\r\n\
         * LIST () \"/\" WX/LOCAL\r\n\
         * LIST (\\Noselect) \"/\" #bbs\r\n\
         * LIST () \"/\" #bbs/WX\r\n\
         A2 OK LIST completed\r\n"
    );
    assert_eq!(
        answer(&mut conn, "A3 STATUS WX (MESSAGES)").await,
        "* STATUS WX (MESSAGES 0)\r\nA3 OK STATUS completed\r\n"
    );
    assert_eq!(
        answer(&mut conn, "A4 STATUS #bbs/WX (MESSAGES)").await,
        "* STATUS #bbs/WX (MESSAGES 1)\r\nA4 OK STATUS completed\r\n"
    );
    answer(&mut conn, "A5 SELECT #bbs/WX").await;
    assert_eq!(answer(&mut conn, "A6 COPY 1 WX").await, "A6 OK COPY completed\r\n");
    assert_eq!(
        texts(&mut conn, "WX").await,
        "* 1 FETCH (UID 1 BODY[TEXT] {5}\r\nSunny)\r\nT2 OK FETCH completed\r\n"
    );
    assert_eq!(
        answer(&mut conn, "A7 DELETE #bbs/WX").await,
        "A7 NO That mailbox cannot be deleted\r\n"
    );
    assert_eq!(answer(&mut conn, "A8 SELECT #bbs").await, "A8 NO No such mailbox\r\n");
}

#[tokio::test]
async fn a_mailbox_that_is_empty_is_deleted_and_another_is_not() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_message(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved/Nets").await;
    assert_eq!(
        answer(&mut conn, "A2 DELETE INBOX/Saved").await,
        "A2 NO The mailbox is not empty\r\n"
    );
    answer(&mut conn, "A3 COPY 1 INBOX/Saved/Nets").await;
    assert_eq!(
        answer(&mut conn, "A4 DELETE INBOX/Saved/Nets").await,
        "A4 NO The mailbox is not empty\r\n"
    );
    answer(&mut conn, "A5 SELECT INBOX/Saved/Nets").await;
    answer(&mut conn, "A6 MOVE 1 INBOX").await;
    for mailbox in ["INBOX/Saved/Nets", "INBOX/Saved"] {
        assert_eq!(
            answer(&mut conn, &format!("A7 DELETE {mailbox}")).await,
            "A7 OK DELETE completed\r\n",
            "{mailbox}"
        );
    }
    assert_eq!(answer(&mut conn, "A8 DELETE INBOX/Saved").await, "A8 NO No such mailbox\r\n");
    for mailbox in ["INBOX", "INBOX/Sent"] {
        assert_eq!(
            answer(&mut conn, &format!("A9 DELETE {mailbox}")).await,
            "A9 NO That mailbox cannot be deleted\r\n",
            "{mailbox}"
        );
    }
}

#[tokio::test]
async fn a_copied_message_is_in_both_mailboxes_and_a_mailbox_is_in_the_order_of_its_uids() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create(&ts, ("N7LEM", "W1AW"), "First", 1_700_000_000, "one").await;
    create(&ts, ("N7LEM", "W1AW"), "Second", 1_700_000_000, "two").await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    assert_eq!(answer(&mut conn, "A2 COPY 2 INBOX/Saved").await, "A2 OK COPY completed\r\n");
    assert_eq!(answer(&mut conn, "A3 UID COPY 1:2 INBOX/Saved").await, "A3 OK COPY completed\r\n");
    assert_eq!(
        texts(&mut conn, "INBOX/Saved").await,
        "* 1 FETCH (UID 1 BODY[TEXT] {3}\r\ntwo)\r\n\
         * 2 FETCH (UID 2 BODY[TEXT] {3}\r\none)\r\n\
         T2 OK FETCH completed\r\n"
    );
    assert_eq!(
        texts(&mut conn, "INBOX").await,
        "* 1 FETCH (UID 1 BODY[TEXT] {3}\r\none)\r\n\
         * 2 FETCH (UID 2 BODY[TEXT] {3}\r\ntwo)\r\n\
         T2 OK FETCH completed\r\n"
    );
}

#[tokio::test]
async fn a_moved_message_is_expunged_and_gets_a_new_uid_when_it_is_moved_back() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create(&ts, ("N7LEM", "W1AW"), "First", 1_700_000_000, "one").await;
    create(&ts, ("N7LEM", "W1AW"), "Second", 1_700_000_000, "two").await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    assert_eq!(
        answer(&mut conn, "A2 MOVE 1 INBOX/Saved").await,
        "* 1 EXPUNGE\r\nA2 OK MOVE completed\r\n"
    );
    assert_eq!(answer(&mut conn, "A3 MOVE 1 INBOX").await, "A3 OK MOVE completed\r\n");
    answer(&mut conn, "A4 SELECT INBOX/Saved").await;
    assert_eq!(
        answer(&mut conn, "A5 UID MOVE 1 INBOX").await,
        "* 1 EXPUNGE\r\nA5 OK MOVE completed\r\n"
    );
    assert_eq!(
        texts(&mut conn, "INBOX").await,
        "* 1 FETCH (UID 2 BODY[TEXT] {3}\r\ntwo)\r\n\
         * 2 FETCH (UID 3 BODY[TEXT] {3}\r\none)\r\n\
         T2 OK FETCH completed\r\n"
    );
}

#[tokio::test]
async fn a_copy_or_a_move_that_cannot_be_made_is_no_and_changes_nothing() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_message(&ts).await;
    create_bulletin(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    for (command, answered) in [
        ("COPY 1 INBOX/Trash", "[TRYCREATE] No such mailbox"),
        ("MOVE 1 INBOX/Trash", "[TRYCREATE] No such mailbox"),
        ("COPY 1 Trash", "[TRYCREATE] No such mailbox"),
        ("UID MOVE 1 Trash", "[TRYCREATE] No such mailbox"),
        ("COPY 1 #bbs/WX", "Messages cannot be put in a bulletin area's mailbox"),
        ("MOVE 1 #bbs/WX", "Messages cannot be put in a bulletin area's mailbox"),
        ("COPY 1 INBOX/Sent", "That mailbox takes only the messages that belong in it"),
    ] {
        assert_eq!(
            answer(&mut conn, &format!("A2 {command}")).await,
            format!("A2 NO {answered}\r\n"),
            "{command}"
        );
    }
    answer(&mut conn, "A3 EXAMINE INBOX").await;
    assert_eq!(answer(&mut conn, "A4 MOVE 1 INBOX/Saved").await, "A4 NO Mailbox is read-only\r\n");
    answer(&mut conn, "A5 SELECT #bbs/WX").await;
    assert_eq!(
        answer(&mut conn, "A6 MOVE 1 INBOX/Saved").await,
        "A6 NO Messages cannot be moved out of a bulletin area's mailbox\r\n"
    );
    assert_eq!(answer(&mut conn, "A7 COPY 1 INBOX/Saved").await, "A7 OK COPY completed\r\n");
    assert_eq!(
        texts(&mut conn, "INBOX/Saved").await,
        "* 1 FETCH (UID 1 BODY[TEXT] {5}\r\nSunny)\r\nT2 OK FETCH completed\r\n"
    );
}

#[tokio::test]
async fn a_message_expunged_after_it_was_copied_is_kept_until_its_last_mailbox_lets_it_go() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let id = create_message(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    answer(&mut conn, "A2 COPY 1 INBOX/Saved").await;
    for (mailbox, is_killed) in [("INBOX", false), ("INBOX/Saved", true)] {
        answer(&mut conn, &format!("A3 SELECT {mailbox}")).await;
        answer(&mut conn, "A4 STORE 1 +FLAGS (\\Deleted)").await;
        assert_eq!(
            answer(&mut conn, "A5 EXPUNGE").await,
            "* 1 EXPUNGE\r\nA5 OK EXPUNGE completed\r\n",
            "{mailbox}"
        );
        assert_eq!(killed(&ts, id).await, is_killed, "{mailbox}");
    }
}

#[tokio::test]
async fn a_bulletin_expunged_from_a_mailbox_it_was_copied_to_stays_in_its_own() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let id = create_bulletin(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    answer(&mut conn, "A2 SELECT #bbs/WX").await;
    answer(&mut conn, "A3 COPY 1 INBOX/Saved").await;
    answer(&mut conn, "A4 SELECT INBOX/Saved").await;
    answer(&mut conn, "A5 STORE 1 +FLAGS (\\Deleted)").await;
    assert_eq!(answer(&mut conn, "A6 EXPUNGE").await, "* 1 EXPUNGE\r\nA6 OK EXPUNGE completed\r\n");
    assert!(!killed(&ts, id).await);
}

#[tokio::test]
async fn mail_read_in_a_mailbox_the_user_made_is_read_in_the_inbox_too() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let id = create_message(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    answer(&mut conn, "A2 COPY 1 INBOX/Saved").await;
    answer(&mut conn, "A3 SELECT INBOX/Saved").await;
    answer(&mut conn, "A4 STORE 1 +FLAGS (\\Seen)").await;
    assert_eq!(read_at(&ts, id).await, Some(NOW));
    assert_eq!(reselected_flags(&mut conn).await, vec![FlagFetch::Flag(Flag::Seen)]);
}

#[tokio::test]
async fn mail_the_user_sent_is_seen_in_a_mailbox_they_made_and_not_marked_read() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let id = create(&ts, ("W1AW", "N7LEM"), "Sent", 1_700_000_000, "text").await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "INBOX/Saved").await;
    answer(&mut conn, "A2 SELECT INBOX/Sent").await;
    assert_eq!(
        answer(&mut conn, "A3 MOVE 1 INBOX/Saved").await,
        "* 1 EXPUNGE\r\nA3 OK MOVE completed\r\n"
    );
    answer(&mut conn, "A4 SELECT INBOX/Saved").await;
    assert_eq!(
        answer(&mut conn, "A5 FETCH 1 FLAGS").await,
        "* 1 FETCH (FLAGS (\\Seen))\r\nA5 OK FETCH completed\r\n"
    );
    assert_eq!(read_at(&ts, id).await, None);
}

fn selected_empty(uid_next: u32) -> String {
    format!(
        "* 0 EXISTS\r\n\
         * 0 RECENT\r\n\
         * FLAGS (\\Seen \\Deleted)\r\n\
         * OK [UIDVALIDITY 1] UIDs valid\r\n\
         * OK [UIDNEXT {uid_next}] Predicted next UID\r\n\
         * OK [PERMANENTFLAGS (\\Seen \\Deleted)] Permanent flags\r\n"
    )
}

#[tokio::test]
async fn the_next_uid_stays_when_the_last_message_of_a_mailbox_is_expunged() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_message(&ts).await;
    create_message(&ts).await;
    let mut conn = connection(&ts).await;
    assert_eq!(
        answer(&mut conn, "A2 STATUS INBOX (UIDNEXT)").await,
        "* STATUS INBOX (UIDNEXT 3)\r\nA2 OK STATUS completed\r\n"
    );
    for (seq, left) in [(2, 1), (1, 0)] {
        answer(&mut conn, &format!("A3 STORE {seq} +FLAGS (\\Deleted)")).await;
        assert_eq!(
            answer(&mut conn, "A4 EXPUNGE").await,
            format!("* {seq} EXPUNGE\r\nA4 OK EXPUNGE completed\r\n")
        );
        assert_eq!(
            answer(&mut conn, "A5 STATUS INBOX (MESSAGES UIDNEXT)").await,
            format!("* STATUS INBOX (MESSAGES {left} UIDNEXT 3)\r\nA5 OK STATUS completed\r\n")
        );
    }
    assert_eq!(
        answer(&mut conn, "A6 SELECT INBOX").await,
        format!("{}A6 OK [READ-WRITE] SELECT completed\r\n", selected_empty(3))
    );
    create_message(&ts).await;
    assert_eq!(answer(&mut conn, "A7 NOOP").await, "* 1 EXISTS\r\nA7 OK NOOP completed\r\n");
    assert_eq!(
        answer(&mut conn, "A8 FETCH 1 (UID)").await,
        "* 1 FETCH (UID 3)\r\nA8 OK FETCH completed\r\n"
    );
}

#[tokio::test]
async fn the_next_uid_stays_when_the_last_message_of_a_mailbox_is_moved_out() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    create_message(&ts).await;
    let mut conn = connection(&ts).await;
    make(&mut conn, "Trash").await;
    answer(&mut conn, "A2 MOVE 1 Trash").await;
    assert_eq!(
        answer(&mut conn, "A3 SELECT INBOX").await,
        format!("{}A3 OK [READ-WRITE] SELECT completed\r\n", selected_empty(2))
    );
    answer(&mut conn, "A4 SELECT Trash").await;
    answer(&mut conn, "A5 MOVE 1 INBOX").await;
    assert_eq!(
        answer(&mut conn, "A6 SELECT Trash").await,
        format!("{}A6 OK [READ-WRITE] SELECT completed\r\n", selected_empty(2))
    );
    assert_eq!(
        answer(&mut conn, "A7 STATUS Trash (UIDNEXT)").await,
        "* STATUS Trash (UIDNEXT 2)\r\nA7 OK STATUS completed\r\n"
    );
}
