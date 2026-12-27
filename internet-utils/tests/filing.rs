// SPDX-License-Identifier: ISC

use std::path::Path;

use internet_utils::files::{
    Entry, Kind, NotChanged, NotServed, contents, list, make_directory, move_file,
    remove_directory, stat,
};
use internet_utils::rfc822::Station;
use messagesd_client::message::{self, Requester};
use testkit::files::{filed, stored};
use urf::station;
use urf_mail::charset::Charset;
use urf_mail::message::Type;
use urf_mail::message::testing::{area, name};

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

async fn listed(store: &message::Handle, path: &str) -> Vec<Entry> {
    list(store, Path::new(path), user("N7LEM"), &home()).await.unwrap()
}

async fn made(store: &message::Handle, path: &str) -> Result<(), String> {
    make_directory(store, Path::new(path), user("N7LEM")).await.map_err(|e| e.to_string())
}

async fn removed(store: &message::Handle, path: &str) -> Result<(), String> {
    remove_directory(store, Path::new(path), user("N7LEM")).await.map_err(|e| e.to_string())
}

async fn moved(store: &message::Handle, src: &str, dst: &str) -> Result<(), String> {
    move_file(store, Path::new(src), Path::new(dst), user("N7LEM")).await.map_err(|e| e.to_string())
}

#[tokio::test]
async fn a_directory_made_under_the_users_own_is_listed_in_the_one_above_it() {
    let store = filed().client.messages;
    made(&store, "/N7LEM/Saved").await.unwrap();
    made(&store, "/n7lem/Nets/HF").await.unwrap();
    assert_eq!(listed(&store, "/N7LEM").await, [dir("SENT"), dir("NETS"), dir("SAVED")]);
    assert_eq!(listed(&store, "/N7LEM/NETS").await, [dir("HF")]);
    assert_eq!(listed(&store, "/N7LEM/NETS/HF").await, []);
    assert_eq!(listed(&store, "/").await, [dir("N7LEM"), dir("WX")]);
    let saved = Path::new("/N7LEM/SAVED");
    assert_eq!(stat(&store, saved, user("N7LEM"), &home()).await.unwrap(), Kind::Dir);
    assert!(matches!(stat(&store, saved, user("KZ2X"), &home()).await, Err(NotServed::NoSuchFile)));
}

#[tokio::test]
async fn a_directory_is_made_only_under_the_users_own_and_only_once() {
    let store = filed().client.messages;
    made(&store, "/N7LEM/Saved").await.unwrap();
    assert_eq!(made(&store, "/N7LEM/SAVED").await, Err("the directory is already there".into()));
    assert_eq!(made(&store, "/KZ2X/Saved").await, Err("not yours to change".into()));
    for path in ["/", "/DRAFTS", "/N7LEM", "/N7LEM/Sent", "/N7LEM/2026", "/N7LEM/Field Day"] {
        assert_eq!(
            made(&store, path).await,
            Err("a directory cannot be made with that name".into()),
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_directory_that_is_empty_is_removed_and_another_is_not() {
    let served = filed();
    stored(&served.stores, Type::Personal, "N7LEM", "hello");
    let store = served.client.messages;
    made(&store, "/N7LEM/Saved/Nets").await.unwrap();
    moved(&store, "/N7LEM/1_x.txt", "/N7LEM/Saved/Nets/1_x.txt").await.unwrap();
    for path in ["/N7LEM/Saved", "/N7LEM/Saved/Nets"] {
        assert_eq!(removed(&store, path).await, Err("the directory is not empty".into()), "{path}");
    }
    moved(&store, "/N7LEM/Saved/Nets/1_x.txt", "/N7LEM/1_x.txt").await.unwrap();
    removed(&store, "/N7LEM/Saved/Nets").await.unwrap();
    removed(&store, "/N7LEM/Saved").await.unwrap();
    for path in ["/N7LEM/Saved", "/N7LEM/2_x.txt"] {
        assert_eq!(removed(&store, path).await, Err("no such directory".into()), "{path}");
    }
    for path in ["/N7LEM", "/N7LEM/Sent", "/WX", "/KZ2X/Saved"] {
        assert_eq!(removed(&store, path).await, Err("not yours to change".into()), "{path}");
    }
}

#[tokio::test]
async fn a_message_moved_to_another_directory_is_named_by_its_number_there() {
    let served = filed();
    stored(&served.stores, Type::Personal, "N7LEM", "hello");
    stored(&served.stores, Type::Personal, "N7LEM", "goodbye");
    let store = served.client.messages;
    made(&store, "/N7LEM/Saved").await.unwrap();
    moved(&store, "/N7LEM/2_x.txt", "/N7LEM/Saved/farewell.txt").await.unwrap();
    moved(&store, "/N7LEM/1_x.txt", "/N7LEM/Saved/1_x.txt").await.unwrap();
    assert_eq!(listed(&store, "/N7LEM").await, [dir("SENT"), dir("SAVED")]);
    assert_eq!(listed(&store, "/N7LEM/SAVED").await, [file("1_x.txt", 121), file("2_x.txt", 119)]);
    let path = Path::new("/N7LEM/SAVED/2_x.txt");
    assert_eq!(
        String::from_utf8(contents(&store, path, user("N7LEM"), &home()).await.unwrap()).unwrap(),
        "From: <w1aw@n7lem>\r\n\
         To: <n7lem@n7lem>\r\n\
         Subject: x\r\n\
         Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
         Message-ID: <3@n7lem>\r\n\
         \r\n\
         hello"
    );
    moved(&store, "/N7LEM/SAVED/2_x.txt", "/N7LEM/2_x.txt").await.unwrap();
    assert_eq!(listed(&store, "/N7LEM").await, [dir("SENT"), dir("SAVED"), file("3_x.txt", 119)]);
}

#[tokio::test]
async fn a_move_that_cannot_be_made_is_refused_and_changes_nothing() {
    let served = filed();
    stored(&served.stores, Type::Personal, "N7LEM", "hello");
    let store = served.client.messages;
    made(&store, "/N7LEM/Saved").await.unwrap();
    for (src, dst, refusal) in [
        ("/N7LEM/7_x.txt", "/N7LEM/Saved/7_x.txt", "no such message"),
        ("/N7LEM/Saved", "/N7LEM/Kept", "no such message"),
        ("/N7LEM/1_x.txt", "/N7LEM/Trash/1_x.txt", "no such directory"),
        ("/N7LEM/1_x.txt", "/1_x.txt", "no such directory"),
        ("/N7LEM/1_x.txt", "/N7LEM/Saved", "the directory is already there"),
        ("/N7LEM/1_x.txt", "/N7LEM/Sent/1_x.txt", "not yours to change"),
        ("/N7LEM/1_x.txt", "/WX/1_x.txt", "not yours to change"),
        ("/WX/1_x.txt", "/N7LEM/Saved/1_x.txt", "not yours to change"),
    ] {
        assert_eq!(moved(&store, src, dst).await, Err(refusal.into()), "{src} to {dst}");
    }
    assert_eq!(listed(&store, "/N7LEM").await, [dir("SENT"), dir("SAVED"), file("1_x.txt", 119)]);
    assert_eq!(listed(&store, "/N7LEM/SAVED").await, []);
}

#[tokio::test]
async fn a_bulletin_filed_in_a_directory_the_user_made_is_served_there_and_to_nobody_else() {
    let store = filed().client.messages;
    made(&store, "/N7LEM/Saved").await.unwrap();
    store.file(&[name("/WX/1")], &area("/N7LEM/SAVED"), user("N7LEM")).await.unwrap();
    assert_eq!(listed(&store, "/N7LEM/SAVED").await, [file("1_x.txt", 118)]);
    let path = Path::new("/N7LEM/SAVED/1_x.txt");
    assert!(matches!(stat(&store, path, user("KZ2X"), &home()).await, Err(NotServed::NoSuchFile)));
}

#[tokio::test]
async fn nobody_makes_a_directory_without_logging_in() {
    let store = filed().client.messages;
    let refused = make_directory(&store, Path::new("/N7LEM/Saved"), Requester::Anonymous).await;
    assert!(matches!(refused, Err(NotChanged::NotYours)));
}
