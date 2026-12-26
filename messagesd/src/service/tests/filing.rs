// SPDX-License-Identifier: ISC

use messagesd_client::message::{AreaCounts, AreaListing, Requester};
use urf_mail::message::Type;
use urf_mail::message::testing::area;

use super::*;

fn kz2x() -> Requester {
    Requester::User(who("KZ2X"))
}

async fn mail_for_kz2x() -> store::Handle {
    let Served { client, .. } = served();
    for (msg_type, to) in [(Type::Personal, "KZ2X"), (Type::Bulletin, "WX")] {
        let new = new_message(msg_type, "W1AW", to, "Test", NOW);
        client.messages.create_message(new, "text").await.unwrap();
    }
    client.messages
}

#[tokio::test]
async fn a_user_makes_an_area_files_in_it_empties_it_and_removes_it() {
    let messages = mail_for_kz2x().await;
    let saved = area("KZ2X/SAVED");
    messages.make_area(&saved, kz2x()).await.unwrap();

    let filed = messages.file(&[name("WX/1")], &saved, kz2x()).await.unwrap();
    assert_eq!(filed, [name("KZ2X/SAVED/1")]);
    let moved = messages.move_to(&[name("KZ2X/1")], &saved, kz2x()).await.unwrap();
    assert_eq!(moved, [name("KZ2X/SAVED/2")]);
    assert_eq!(
        messages.places(message::Id(1)).await.unwrap(),
        [name("W1AW/SENT/1"), name("KZ2X/SAVED/2")]
    );
    assert_eq!(
        messages.made_areas(&who("KZ2X"), kz2x()).await.unwrap(),
        [AreaCounts { area: saved.clone(), count: 2, new: 2 }]
    );

    messages.unfile(&[name("KZ2X/SAVED/1")], kz2x()).await.unwrap();
    messages.discard(&saved, &[message::Id(1)], kz2x()).await.unwrap();
    let discarded = messages.get_header(message::Id(1), kz2x()).await.unwrap().unwrap();
    assert!(discarded.killed);
    messages.remove_area(&saved, kz2x()).await.unwrap();
    assert_eq!(messages.made_areas(&who("KZ2X"), kz2x()).await.unwrap(), []);
}

#[tokio::test]
async fn an_area_is_listed_with_the_number_it_gives_next() {
    let messages = mail_for_kz2x().await;
    let listed = messages.list_area(&area("KZ2X"), kz2x()).await.unwrap();
    let header = messages.get_header(message::Id(1), kz2x()).await.unwrap().unwrap();
    assert_eq!(
        listed,
        AreaListing {
            next_number: message::Number::new(2).unwrap(),
            entries: vec![message::Entry { name: name("KZ2X/1"), header }],
        }
    );
    messages.kill_message(message::Id(1), kz2x()).await.unwrap();
    let listed = messages.list_area(&area("KZ2X"), kz2x()).await.unwrap();
    assert_eq!(
        listed,
        AreaListing { next_number: message::Number::new(2).unwrap(), entries: Vec::new() }
    );
}

#[tokio::test]
async fn no_area_is_made_or_removed_that_a_message_could_make_or_that_reads_as_a_message() {
    let messages = mail_for_kz2x().await;
    for path in ["KZ2X", "KZ2X/SENT", "KZ2X/SENT/OLD", "KZ2X/2026", "KZ2X/TO DO", "WX"] {
        let expected = format!("{} cannot be the name of an area that a user makes", area(path));
        let refused = messages.make_area(&area(path), kz2x()).await.unwrap_err();
        assert_eq!(refused.to_string(), expected);
        let refused = messages.remove_area(&area(path), kz2x()).await.unwrap_err();
        assert_eq!(refused.to_string(), expected);
    }
}
