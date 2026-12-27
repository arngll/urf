// SPDX-License-Identifier: ISC

use std::path::Path;

use internet_utils::files::{Entry, Kind, NotServed, contents, list, stat};
use internet_utils::rfc822::Station;
use messagesd::test_util::Served;
use messagesd_client::message::{self, Requester};
use testkit::files::{filed, stored};
use urf::station;
use urf_mail::charset::Charset;
use urf_mail::message::{Id, Type};

fn seeded() -> Served {
    let served = filed();
    stored(&served.stores, Type::Personal, "N7LEM", "hello");
    served
}

const ANYONE: Requester = Requester::Anonymous;

fn user(call: &str) -> Requester {
    Requester::User(call.parse::<station::Callsign>().unwrap())
}

fn home() -> Station {
    Station { id: "N7LEM".parse().unwrap(), charset: Charset::default() }
}

fn dir(name: &str) -> Entry {
    Entry { name: name.to_owned(), kind: Kind::Dir }
}

fn file(name: &str, size: u64) -> Entry {
    Entry { name: name.to_owned(), kind: Kind::File { size, created: jiff::Timestamp::UNIX_EPOCH } }
}

async fn listed(store: &message::Handle, path: &str, requester: Requester) -> Vec<Entry> {
    list(store, Path::new(path), requester, &home()).await.unwrap()
}

#[tokio::test]
async fn the_root_lists_the_users_own_area_and_the_bulletin_areas() {
    let store = seeded().client.messages;
    assert_eq!(listed(&store, "/", ANYONE).await, [dir("WX")]);
    assert_eq!(listed(&store, "/", user("N7LEM")).await, [dir("N7LEM"), dir("WX")]);
    assert_eq!(listed(&store, "/", user("KZ2X")).await, [dir("KZ2X"), dir("WX")]);
}

#[tokio::test]
async fn the_root_lists_a_users_own_area_once_when_it_has_bulletins_too() {
    let served = seeded();
    stored(&served.stores, Type::Bulletin, "N7LEM", "hi all");
    let store = served.client.messages;
    assert_eq!(listed(&store, "/", user("N7LEM")).await, [dir("N7LEM"), dir("WX")]);
    assert_eq!(listed(&store, "/", ANYONE).await, [dir("N7LEM"), dir("WX")]);
}

#[tokio::test]
async fn a_bulletin_area_whose_name_is_not_ascii_is_a_directory_with_a_name_that_is() {
    let served = filed();
    stored(&served.stores, Type::Bulletin, b"M\xDCLLER", "hi all");
    let store = served.client.messages;
    assert_eq!(listed(&store, "/", ANYONE).await, [dir("M%DCLLER"), dir("WX")]);
    assert_eq!(listed(&store, "/M%DCLLER", ANYONE).await, [file("1_x.txt", 124)]);
}

#[tokio::test]
async fn a_bulletin_area_lists_its_bulletins_under_its_name_in_any_case() {
    let store = seeded().client.messages;
    for path in ["/WX", "/WX/", "/wx"] {
        assert_eq!(listed(&store, path, ANYONE).await, [file("1_x.txt", 118)], "{path}");
    }
}

#[tokio::test]
async fn a_bulletin_area_whose_bulletins_are_all_killed_is_no_directory() {
    let store = seeded().client.messages;
    store.kill_message(Id(2), Requester::Station).await.unwrap();
    assert_eq!(listed(&store, "/", ANYONE).await, []);
    let wx = Path::new("/WX");
    assert!(matches!(list(&store, wx, ANYONE, &home()).await, Err(NotServed::NotADirectory)));
    assert!(matches!(stat(&store, wx, ANYONE, &home()).await, Err(NotServed::NoSuchFile)));
}

#[tokio::test]
async fn a_users_own_area_lists_the_directory_sent_and_then_their_mail() {
    let store = seeded().client.messages;
    for path in ["/N7LEM", "/n7lem"] {
        assert_eq!(
            listed(&store, path, user("N7LEM")).await,
            [dir("SENT"), file("1_x.txt", 119)],
            "{path}"
        );
    }
    assert_eq!(listed(&store, "/KZ2X", user("KZ2X")).await, [dir("SENT")]);
}

#[tokio::test]
async fn a_users_own_area_lists_the_bulletins_in_it_among_their_mail_by_number() {
    let served = seeded();
    stored(&served.stores, Type::Bulletin, "N7LEM", "hi all");
    stored(&served.stores, Type::Personal, "N7LEM", "bye");
    let store = served.client.messages;
    assert_eq!(
        listed(&store, "/N7LEM", user("N7LEM")).await,
        [dir("SENT"), file("1_x.txt", 119), file("2_x.txt", 120), file("3_x.txt", 117)]
    );
    assert_eq!(listed(&store, "/N7LEM", user("KZ2X")).await, [file("2_x.txt", 120)]);
}

#[tokio::test]
async fn sent_lists_all_the_user_sent_by_its_number_there() {
    let store = seeded().client.messages;
    assert_eq!(
        listed(&store, "/W1AW/SENT", user("W1AW")).await,
        [file("1_x.txt", 126), file("2_x.txt", 118), file("3_x.txt", 119)]
    );
    assert_eq!(listed(&store, "/n7lem/sent", user("N7LEM")).await, []);
    store.kill_message(Id(2), Requester::Station).await.unwrap();
    assert_eq!(
        listed(&store, "/W1AW/SENT", user("W1AW")).await,
        [file("1_x.txt", 126), file("3_x.txt", 119)]
    );
}

#[tokio::test]
async fn another_users_sent_area_and_what_is_in_it_do_not_exist() {
    let store = seeded().client.messages;
    for requester in [ANYONE, user("N7LEM")] {
        let sent = Path::new("/W1AW/SENT");
        assert!(matches!(
            list(&store, sent, requester, &home()).await,
            Err(NotServed::NotADirectory)
        ));
        for path in ["/W1AW/SENT", "/W1AW/SENT/1_x.txt", "/W1AW/SENT/2_x.txt"] {
            assert!(
                matches!(
                    stat(&store, Path::new(path), requester, &home()).await,
                    Err(NotServed::NoSuchFile)
                ),
                "{path}"
            );
        }
    }
}

#[tokio::test]
async fn a_sent_file_is_served_to_its_sender() {
    let store = seeded().client.messages;
    let path = Path::new("/W1AW/SENT/3_x.txt");
    assert_eq!(
        String::from_utf8(contents(&store, path, user("W1AW"), &home()).await.unwrap()).unwrap(),
        "From: <w1aw@n7lem>\r\n\
         To: <n7lem@n7lem>\r\n\
         Subject: x\r\n\
         Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
         Message-ID: <3@n7lem>\r\n\
         \r\n\
         hello"
    );
    assert_eq!(
        stat(&store, path, user("W1AW"), &home()).await.unwrap(),
        Kind::File { size: 119, created: jiff::Timestamp::UNIX_EPOCH }
    );
}

#[tokio::test]
async fn a_message_or_an_unknown_path_is_not_a_directory() {
    let store = seeded().client.messages;
    for path in ["/WX/1_x.txt", "/nonexistent", "/K1ABC", "/N7LEM", "/WX/NE", "/WX/x.txt"] {
        assert!(
            matches!(
                list(&store, Path::new(path), ANYONE, &home()).await,
                Err(NotServed::NotADirectory)
            ),
            "{path}"
        );
    }
}

#[tokio::test]
async fn stat_says_a_directory_a_message_file_or_no_such_file() {
    let store = seeded().client.messages;
    for path in ["/", "/WX", "/wx", "/N7LEM", "/N7LEM/SENT"] {
        assert_eq!(
            stat(&store, Path::new(path), user("N7LEM"), &home()).await.unwrap(),
            Kind::Dir,
            "{path}"
        );
    }
    assert_eq!(
        stat(&store, Path::new("/WX/1_x.txt"), ANYONE, &home()).await.unwrap(),
        Kind::File { size: 118, created: jiff::Timestamp::UNIX_EPOCH }
    );
    for path in ["/nonexistent", "/N7LEM", "/K1ABC", "/SENT", "/WX/NE"] {
        assert!(
            matches!(
                stat(&store, Path::new(path), ANYONE, &home()).await,
                Err(NotServed::NoSuchFile)
            ),
            "{path}"
        );
    }
}

async fn refusal_of(path: &str, requester: Requester) -> String {
    contents(&seeded().client.messages, Path::new(path), requester, &home())
        .await
        .unwrap_err()
        .to_string()
}

#[tokio::test]
async fn a_personal_message_is_not_served_to_a_reader_who_has_not_logged_in() {
    assert_eq!(refusal_of("/K1ABC/1_x.txt", ANYONE).await, "not yours to read");
}

#[tokio::test]
async fn a_personal_message_is_not_served_to_another_user() {
    assert_eq!(refusal_of("/K1ABC/1_x.txt", user("N7LEM")).await, "not yours to read");
}

#[tokio::test]
async fn a_personal_message_is_not_served_as_a_bulletin_even_to_the_sysop() {
    let sysop = Requester::Sysop("N7LEM".parse::<station::Callsign>().unwrap());
    assert_eq!(refusal_of("/K1ABC/1_x.txt", sysop).await, "not yours to read");
}

#[tokio::test]
async fn contents_are_the_message_rendered_for_the_station() {
    let store = seeded().client.messages;
    let bulletin = Path::new("/WX/1_x.txt");
    assert_eq!(
        String::from_utf8(contents(&store, bulletin, ANYONE, &home()).await.unwrap()).unwrap(),
        "From: <w1aw@n7lem>\r\n\
         To: <wx@n7lem>\r\n\
         Subject: x\r\n\
         Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
         Message-ID: <2@n7lem>\r\n\
         \r\n\
         weather"
    );
    assert!(matches!(
        contents(&store, Path::new("/WX"), ANYONE, &home()).await,
        Err(NotServed::NoSuchFile)
    ));
}
