// SPDX-License-Identifier: ISC

use super::*;
use messagesd::test_util::{Served, served};
use messagesd_client::message::Handle;
use proptest::prelude::*;
use urf::station::testing::who;
use urf_mail::message::testing::area;
use urf_mail::message::{Id, Type};

fn mailboxes(made: &[&str], bulletins: &[&str]) -> Mailboxes {
    let areas = |paths: &[&str]| paths.iter().map(|path| area(path)).collect::<Vec<_>>();
    Mailboxes::new(who("N7LEM"), areas(made), areas(bulletins))
}

fn listed(mailboxes: &Mailboxes) -> Vec<String> {
    mailboxes.matching("*").into_iter().map(|name| name.text).collect()
}

fn store_with_bulletins_to(categories: &[&str]) -> Handle {
    let Served { client, stores } = served();
    for category in categories {
        let bulletin = urf_mail::message::testing::new_message(
            Type::Bulletin,
            "W1AW",
            category,
            "Bulletin",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        stores.messages.create_message(bulletin, "text").unwrap();
    }
    client.messages
}

async fn listed_from(store: &Handle) -> Vec<String> {
    listed(&Mailboxes::of(store, &who("N7LEM")).await.unwrap())
}

#[test]
fn a_users_area_is_named_from_their_own_and_a_bulletin_area_under_bbs() {
    let name = |path| name_of(&area(path), &who("N7LEM"));
    assert_eq!(name("/N7LEM"), "INBOX");
    assert_eq!(name("/N7LEM/SENT"), "SENT");
    assert_eq!(name("/N7LEM/NETS/HF"), "NETS/HF");
    assert_eq!(name("/N7LEM/N7LEM"), "N7LEM");
    assert_eq!(name("/N7LEM/WX"), "WX");
    assert_eq!(name("/WX"), "#bbs/WX");
}

#[test]
fn a_name_is_read_into_an_area_in_any_case_and_inbox_before_it_adds_nothing() {
    let named = |name| area_named(name, &who("N7LEM"));
    for (name, path) in [
        ("INBOX", "/N7LEM"),
        ("inbox", "/N7LEM"),
        ("Sent", "/N7LEM/SENT"),
        ("Inbox/Sent", "/N7LEM/SENT"),
        ("INBOX/INBOX", "/N7LEM"),
        ("INBOX/INBOX/Old", "/N7LEM/OLD"),
        ("Nets/HF", "/N7LEM/NETS/HF"),
        ("n7lem", "/N7LEM/N7LEM"),
        ("WX", "/N7LEM/WX"),
        ("INBOX/WX", "/N7LEM/WX"),
        ("#bbs/WX", "/WX"),
        ("#BBS/wx", "/WX"),
    ] {
        assert_eq!(named(name), Some(area(path)), "{name}");
    }
    for bad in ["", "/WX", "WX/", "INBOX/", "INBOX//SENT", "#bbs", "#bbs/"] {
        assert_eq!(named(bad), None, "{bad:?}");
    }
}

#[test]
fn a_mailbox_is_found_by_its_name_and_by_its_name_after_inbox() {
    let mailboxes = mailboxes(&["/N7LEM/SAVED", "/N7LEM/WX"], &["/DX", "/WX"]);
    for (name, path) in [
        ("INBOX", "/N7LEM"),
        ("INBOX/Sent", "/N7LEM/SENT"),
        ("Saved", "/N7LEM/SAVED"),
        ("INBOX/Saved", "/N7LEM/SAVED"),
        ("WX", "/N7LEM/WX"),
        ("#bbs/WX", "/WX"),
        ("#bbs/DX", "/DX"),
    ] {
        assert_eq!(mailboxes.find(name), Some(area(path)), "{name}");
    }
    for name in ["", "Drafts", "DX", "N7LEM", "N7LEM/SENT", "#bbs", "#bbs/N7LEM", "#bbs/SAVED"] {
        assert_eq!(mailboxes.find(name), None, "{name:?}");
    }
}

#[test]
fn a_users_area_and_a_bulletin_area_of_one_name_are_both_listed() {
    let mailboxes = mailboxes(&["/N7LEM/N7LEM", "/N7LEM/WX"], &["/INBOX", "/WX"]);
    assert_eq!(
        listed(&mailboxes),
        ["INBOX", "SENT", "N7LEM", "WX", "#bbs", "#bbs/INBOX", "#bbs/WX"]
    );
}

#[test]
fn only_the_level_above_the_bulletin_areas_cannot_be_selected() {
    let unselectable = |mailboxes: Mailboxes| {
        let names = mailboxes.matching("*").into_iter().filter(|name| !name.selectable);
        names.map(|name| name.text).collect::<Vec<_>>()
    };
    assert_eq!(unselectable(mailboxes(&["/N7LEM/SAVED"], &["/DX", "/WX"])), ["#bbs"]);
    assert_eq!(unselectable(mailboxes(&["/N7LEM/SAVED"], &[])), Vec::<String>::new());
}

#[test]
fn an_area_named_inbox_under_the_users_own_is_no_mailbox_and_nor_is_what_is_under_it() {
    let mailboxes = mailboxes(&["/N7LEM/INBOX", "/N7LEM/INBOX/OLD", "/N7LEM/OLD"], &[]);
    assert_eq!(listed(&mailboxes), ["INBOX", "SENT", "OLD"]);
}

#[test]
fn a_percent_sign_stops_at_the_hierarchy_delimiter_and_an_asterisk_does_not() {
    assert!(matches("*", "NETS/HF"));
    assert!(matches("NE*F", "NETS/HF"));
    assert!(matches("%/%", "NETS/HF"));
    assert!(matches("NETS/%", "NETS/HF"));
    assert!(matches("NETS/HF*", "NETS/HF"));
    assert!(matches("%", "INBOX"));
    assert!(matches("%", "WX"));
    assert!(!matches("%", "NETS/HF"));
    assert!(!matches("NETS", "NETS/HF"));
}

#[test]
fn a_pattern_matches_a_name_in_any_case() {
    assert!(matches("inbox", "INBOX"));
    assert!(matches("Nets/Hf", "NETS/HF"));
    assert!(matches("w%", "WX"));
}

#[tokio::test]
async fn the_users_mailboxes_are_listed_before_the_bulletin_areas() {
    let store = store_with_bulletins_to(&["WX", "DX"]);
    store.make_area(&area("/N7LEM/SAVED"), Requester::User(who("N7LEM"))).await.unwrap();
    assert_eq!(listed_from(&store).await, ["INBOX", "SENT", "SAVED", "#bbs", "#bbs/DX", "#bbs/WX"]);
}

#[tokio::test]
async fn a_users_own_area_is_listed_once_when_it_has_bulletins_too() {
    let store = store_with_bulletins_to(&["K1ABC", "N7LEM"]);
    assert_eq!(listed_from(&store).await, ["INBOX", "SENT", "#bbs", "#bbs/K1ABC"]);
}

#[tokio::test]
async fn a_category_with_only_killed_bulletins_is_no_mailbox() {
    let store = store_with_bulletins_to(&["WX", "OLD"]);
    store.kill_message(Id(2), Requester::Station).await.unwrap();
    assert_eq!(listed_from(&store).await, ["INBOX", "SENT", "#bbs", "#bbs/WX"]);
}

#[tokio::test]
async fn a_user_of_an_empty_store_has_an_inbox_and_a_sent_mailbox() {
    let store = messagesd::test_util::served().client.messages;
    assert_eq!(listed_from(&store).await, ["INBOX", "SENT"]);
}

fn a_level() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["INBOX", "N7LEM", "WX", "DX", "OLD"])
}

fn an_area_made() -> impl Strategy<Value = Area> {
    prop::collection::vec(a_level(), 1..4)
        .prop_map(|levels| area(&format!("/N7LEM/{}", levels.join("/"))))
}

fn a_bulletin_area() -> impl Strategy<Value = Area> {
    a_level().prop_map(|level| area(&format!("/{level}")))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_name_listed_is_listed_once_and_finds_the_mailbox_it_names(
        made in prop::collection::hash_set(an_area_made(), 0..6),
        bulletins in prop::collection::hash_set(a_bulletin_area(), 0..5),
    ) {
        let user = who("N7LEM");
        let is_mailbox = |area: &&Area| area.levels().nth(1) != Some("INBOX".into());
        let expected = 2
            + made.iter().filter(is_mailbox).count()
            + bulletins.iter().filter(|area| !area.is_of(&user)).count();
        let mailboxes = Mailboxes::new(user, made, bulletins);
        let names: std::collections::HashSet<String> = mailboxes
            .matching("*")
            .into_iter()
            .filter(|name| name.selectable)
            .map(|name| name.text)
            .collect();
        prop_assert_eq!(names.len(), expected);
        for name in &names {
            let found = mailboxes.find(name).map(|found| name_of(&found, &user));
            prop_assert_eq!(found.as_ref(), Some(name));
        }
    }
}
