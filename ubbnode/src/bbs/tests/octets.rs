// SPDX-License-Identifier: ISC

use super::areas::HEADER;
use super::*;

async fn typed(t: &TestBbs, input: &[u8]) -> BString {
    let mut io = MockIo::with_bytes(vec![input]);
    let mut state = session_of("N7LEM", Proven::Nothing);
    LineMode::new(t.ui("N7LEM")).run(io.tty(), &mut state).await;
    io.take_octets().await
}

#[tokio::test]
async fn a_subject_typed_at_the_prompt_is_stored_listed_and_read_as_the_octets_typed() {
    let t = TestBbs::new();
    let said =
        typed(&t, b"SP K1ABC\rTr\xE8s bien\rD\xE9j\xE0 vu\r/EX\rL SENT/1\rR SENT/1\r/B\r").await;
    let expected: [&[u8]; 9] = [
        b"[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\nN7LEM BBS> ",
        b"Subject:\n",
        b"Enter message body. /EX to send, /ABORT to cancel.\n",
        b"Message /N7LEM/SENT/1 saved.\nN7LEM BBS> ",
        HEADER.as_bytes(),
        b"    1 P   N    N7LEM      K1ABC      Tr\xE8s bien\nN7LEM BBS> ",
        b"Message /N7LEM/SENT/1 P N\nFrom: N7LEM\nTo: K1ABC\n",
        b"Subject: Tr\xE8s bien\n\nD\xE9j\xE0 vu\n",
        b"N7LEM BBS> ",
    ];
    assert_eq!(said, expected.concat());
    let stored = t.stores.messages.get_header(message::Id(1)).unwrap().unwrap();
    assert_eq!(stored.subject.as_bstr(), b"Tr\xE8s bien");
}

#[tokio::test]
async fn a_subject_keeps_the_spaces_that_were_typed_around_it() {
    let t = TestBbs::new();
    typed(&t, b"SP K1ABC\r  Tr\xE8s bien \rHi\r/EX\r/B\r").await;
    let stored = t.stores.messages.get_header(message::Id(1)).unwrap().unwrap();
    assert_eq!(stored.subject.as_bstr(), b"  Tr\xE8s bien ");
}

#[tokio::test]
async fn an_addressee_and_a_bbs_that_are_typed_are_stored_and_listed_as_the_octets_typed() {
    let t = TestBbs::new();
    typed(&t, b"SB J\xD6RG @ M\xDCNCHEN\rHallo\rGr\xFC\xDFe\r/EX\r/B\r").await;
    let stored = t.stores.messages.get_header(message::Id(1)).unwrap().unwrap();
    assert_eq!(stored.dst, urf_mail::message::testing::station(b"J\xD6RG", b"M\xDCNCHEN"));
    let mut ui = t.ui("N7LEM");
    let read = b"Message /J\xD6RG/1 B N\nFrom: N7LEM\nTo: J\xD6RG @ M\xDCNCHEN\n\
        Subject: Hallo\n\nGr\xFC\xDFe\n";
    assert_eq!(say(&mut ui, b"R j\xD6rg/1").await, said(read));
    let listed = b"    1 B   N    N7LEM      J\xD6RG       Hallo\n";
    let listed = [HEADER.as_bytes(), listed].concat();
    assert_eq!(say(&mut ui, b"L j\xD6rg/1").await, said(listed));
}

#[tokio::test]
async fn a_reply_has_the_octets_of_the_subject_it_answers() {
    let t = TestBbs::new();
    let new = message::New {
        subject: b"Tr\xE8s bien".into(),
        ..urf_mail::message::testing::new_message(
            message::Type::Personal,
            "VK2DOT",
            "N7LEM",
            "",
            urf_mail::message::testing::NOW,
        )
    };
    t.stores.messages.create_message(new, "Hi").unwrap();
    let mut ui = t.ui("N7LEM");
    assert_eq!(say(&mut ui, "SR 1").await, said(b"Reply to VK2DOT -- Subject: Re: Tr\xE8s bien\n"));
    assert_eq!(left_to_compose(&mut ui).subject, Some(b"Re: Tr\xE8s bien".into()));
    assert_eq!(
        say(&mut ui, b"DD 1_Tr\xE8s bien.txt").await,
        said("*** Usage: DD file\n"),
        "a space ends the name of a file"
    );
    let downloaded = say(&mut ui, b"DD 1_Tr\xE8s.txt").await;
    assert_eq!(downloaded[0], Response::Output("Sending 1_Tr_s_bien.txt over DIDADIT.\n".into()));
}

#[tokio::test]
async fn what_is_refused_is_named_by_the_octets_typed() {
    let mut ui = make_text_ui();
    for (line, answer) in [
        (&b"\xE8t\xE9 1"[..], &b"*** Unknown command: \xE8t\xE9\n"[..]),
        (b"R \xE8", b"*** READ: which takes a message list, not \"\xE8\"\n"),
        (b"R J\xD6RG/1", b"Message /J\xD6RG/1 not found.\n"),
        (b"DD \xE8", b"Message \xE8 not found.\n"),
        (b"SP W1AW @ M\xDC NCHEN", b"*** SEND: \"@ M\xDC NCHEN\" does not name a BBS\n"),
        (
            b"MKAREA N7LEM/\xC9T\xC9",
            b"No area can be made with the name /N7LEM/\xC9T\xC9.  A name is like /N7LEM/SAVED.\n",
        ),
    ] {
        assert_eq!(say(&mut ui, line).await, said(answer), "{}", line.escape_ascii());
    }
}

#[tokio::test]
async fn what_a_user_says_of_themselves_is_kept_and_shown_octet_for_octet() {
    let t = TestBbs::new();
    let mut ui = t.ui("N7LEM");
    for (line, answer) in [
        (&b"NAME Ren\xE9"[..], &b"Name updated.\n"[..]),
        (b"QTH M\xFCnchen", b"QTH updated.\n"),
        (b"ZIP \xFC8", b"ZIP updated.\n"),
        (b"NAME", b"Name is Ren\xE9\n"),
        (b"QTH", b"QTH is M\xFCnchen\n"),
        (b"ZIP", b"ZIP is \xFC8\n"),
        (
            b"PROFILE",
            b"Call: N7LEM\nName: Ren\xE9\nHomeBBS: (not set)\nHier: (not set)\nQTH: M\xFCnchen\nZIP: \xFC8\n",
        ),
        (
            b"INFO N7LEM",
            b"Callsign   Name             Home BBS         QTH              Zip\n\
              N7LEM      Ren\xE9             -                M\xFCnchen          \xFC8\n",
        ),
    ] {
        assert_eq!(say(&mut ui, line).await, said(answer), "{}", line.escape_ascii());
    }
    let profile = t.users.profiles.get(&who("N7LEM")).await.unwrap().unwrap();
    assert_eq!(
        (profile.name, profile.qth, profile.zip),
        (b"Ren\xE9".into(), b"M\xFCnchen".into(), b"\xFC8".into())
    );
}
