// SPDX-License-Identifier: ISC

use super::*;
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

async fn store_with_bulletins_to(categories: &[&str]) -> Handle {
    let store = messagesd::test_util::served().client.messages;
    for category in categories {
        let bulletin = urf_mail::message::testing::new_message(
            Type::Bulletin,
            "W1AW",
            category,
            "Bulletin",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        store.create_message(bulletin, "text").await.unwrap();
    }
    store
}

async fn listed_from(store: &Handle) -> Vec<String> {
    listed(&Mailboxes::of(store, &who("N7LEM")).await.unwrap())
}

#[test]
fn a_users_area_is_named_from_their_own_and_another_from_the_root() {
    let name = |path| name_of(&area(path), &who("N7LEM"));
    assert_eq!(name("/N7LEM"), "INBOX");
    assert_eq!(name("/N7LEM/SENT"), "SENT");
    assert_eq!(name("/N7LEM/NETS/HF"), "NETS/HF");
    assert_eq!(name("/WX"), "WX");
    assert_eq!(name("/WX/N7LEM"), "WX/N7LEM");
}

#[test]
fn a_mailbox_is_found_by_its_name_by_its_name_under_inbox_and_by_its_path_in_any_case() {
    let mailboxes = mailboxes(&["/N7LEM/SAVED"], &["/WX"]);
    for (name, path) in [
        ("INBOX", "/N7LEM"),
        ("inbox", "/N7LEM"),
        ("n7lem", "/N7LEM"),
        ("Sent", "/N7LEM/SENT"),
        ("Inbox/Sent", "/N7LEM/SENT"),
        ("N7LEM/SENT", "/N7LEM/SENT"),
        ("Saved", "/N7LEM/SAVED"),
        ("INBOX/Saved", "/N7LEM/SAVED"),
        ("WX", "/WX"),
        ("wx", "/WX"),
    ] {
        assert_eq!(mailboxes.find(name), Some(&area(path)), "{name}");
    }
}

#[test]
fn a_name_that_leads_to_no_mailbox_finds_none() {
    let mailboxes = mailboxes(&["/N7LEM/SAVED"], &["/WX"]);
    for name in [
        "",
        "Drafts",
        "/WX",
        "WX/",
        "WX/NE",
        "INBOX/",
        "INBOX/WX",
        "INBOX//SENT",
        "SENT/SAVED",
        "K1ABC",
        "W1AW/SENT",
    ] {
        assert_eq!(mailboxes.find(name), None, "{name:?}");
    }
}

#[test]
fn a_users_area_comes_before_a_bulletin_area_of_the_same_name() {
    let mailboxes = mailboxes(&["/N7LEM/WX"], &["/DX", "/WX"]);
    assert_eq!(listed(&mailboxes), ["INBOX", "SENT", "WX", "DX"]);
    assert_eq!(mailboxes.find("WX"), Some(&area("/N7LEM/WX")));
}

#[test]
fn an_area_whose_name_leads_to_another_is_no_mailbox() {
    let mailboxes = mailboxes(
        &["/N7LEM/INBOX", "/N7LEM/INBOX/OLD", "/N7LEM/N7LEM", "/N7LEM/OLD"],
        &["/INBOX", "/N7LEM", "/WX"],
    );
    assert_eq!(listed(&mailboxes), ["INBOX", "SENT", "OLD", "WX"]);
}

#[test]
fn a_new_mailboxs_area_is_under_the_users_own() {
    let mailboxes = mailboxes(&["/N7LEM/SAVED"], &["/WX"]);
    for (name, path) in [
        ("Trash", "/N7LEM/TRASH"),
        ("INBOX/Trash", "/N7LEM/TRASH"),
        ("N7LEM/Trash", "/N7LEM/TRASH"),
        ("Saved/Nets", "/N7LEM/SAVED/NETS"),
        ("K1ABC/Saved", "/N7LEM/K1ABC/SAVED"),
    ] {
        assert_eq!(mailboxes.creatable(name), Ok(area(path)), "{name}");
    }
}

#[test]
fn a_new_mailbox_does_not_take_the_name_of_another_or_go_under_a_bulletin_area() {
    let mailboxes = mailboxes(&["/N7LEM/SAVED"], &["/WX"]);
    for (name, why) in [
        ("INBOX", NotCreatable::Exists),
        ("N7LEM", NotCreatable::Exists),
        ("Sent", NotCreatable::Exists),
        ("INBOX/Saved", NotCreatable::Exists),
        ("WX", NotCreatable::Exists),
        ("INBOX/WX", NotCreatable::Exists),
        ("INBOX/INBOX", NotCreatable::Exists),
        ("WX/Local", NotCreatable::UnderAnother),
        ("INBOX/INBOX/Old", NotCreatable::UnderAnother),
        ("", NotCreatable::Unnameable),
        ("INBOX//Saved", NotCreatable::Unnameable),
    ] {
        assert_eq!(mailboxes.creatable(name), Err(why), "{name:?}");
    }
}

#[test]
fn a_users_mailbox_and_a_bulletin_areas_have_different_uid_validities() {
    let validity = |path| uid_validity(&area(path), &who("N7LEM")).get();
    assert_eq!(validity("/N7LEM"), 1);
    assert_eq!(validity("/N7LEM/SENT"), 1);
    assert_eq!(validity("/N7LEM/WX"), 1);
    assert_eq!(validity("/WX"), 2);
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
    let store = store_with_bulletins_to(&["WX", "DX"]).await;
    store.make_area(&area("/N7LEM/SAVED"), Requester::User(who("N7LEM"))).await.unwrap();
    assert_eq!(listed_from(&store).await, ["INBOX", "SENT", "SAVED", "DX", "WX"]);
}

#[tokio::test]
async fn a_users_own_area_is_listed_once_when_it_has_bulletins_too() {
    let store = store_with_bulletins_to(&["K1ABC", "N7LEM"]).await;
    assert_eq!(listed_from(&store).await, ["INBOX", "SENT", "K1ABC"]);
}

#[tokio::test]
async fn a_category_with_only_killed_bulletins_is_no_mailbox() {
    let store = store_with_bulletins_to(&["WX", "OLD"]).await;
    store.kill_message(Id(2), Requester::Station).await.unwrap();
    assert_eq!(listed_from(&store).await, ["INBOX", "SENT", "WX"]);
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
        let mailboxes = Mailboxes::new(who("N7LEM"), made, bulletins);
        let names = listed(&mailboxes);
        let found: std::collections::HashSet<_> =
            names.iter().map(|name| mailboxes.find(name)).collect();
        prop_assert!(!found.contains(&None));
        prop_assert_eq!(found.len(), names.len());
        for name in &names {
            let found = mailboxes.find(name).unwrap();
            prop_assert_eq!(&name_of(found, &who("N7LEM")), name);
        }
    }

    #[test]
    fn a_mailbox_that_is_created_is_listed_and_hides_no_other(
        made in prop::collection::hash_set(an_area_made(), 0..6),
        bulletins in prop::collection::hash_set(a_bulletin_area(), 0..5),
        typed in prop::collection::vec(a_level(), 1..4),
    ) {
        let before = Mailboxes::new(who("N7LEM"), made.clone(), bulletins.clone());
        if let Ok(new) = before.creatable(&typed.join("/")) {
            let above = std::iter::successors(new.above(), Area::above);
            let with_those_above = above.filter(|above| above.owner().is_some());
            let made = made.into_iter().chain(with_those_above).chain([new.clone()]);
            let after = Mailboxes::new(who("N7LEM"), made, bulletins);
            let names = listed(&after);
            prop_assert!(names.contains(&name_of(&new, &who("N7LEM"))));
            for name in listed(&before) {
                prop_assert_eq!(after.find(&name), before.find(&name));
            }
        }
    }
}
