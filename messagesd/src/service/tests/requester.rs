// SPDX-License-Identifier: ISC

use messagesd_client::delivery::Accepted;
use messagesd_client::forward::Rejection;
use messagesd_client::message::{
    Attached, DeliverResult, Holding, KillResult, MessageContent, Read, Requester, Scope,
    SequenceMark, UnkillResult,
};
use urf::station::testing::id;
use urf_mail::Delivery;
use urf_mail::message::Type;
use urf_mail::message::testing::{NOW as STATION_NOW, area};

use super::*;
use crate::Station;
use crate::test_util::{served_as, station, stores};

const ONE: message::Id = message::Id(1);

fn sender() -> Requester {
    Requester::User(who("W1AW"))
}

fn addressee() -> Requester {
    Requester::User(who("KZ2X"))
}

fn third_user() -> Requester {
    Requester::User(who("VK2DOT"))
}

fn sysop() -> Requester {
    Requester::Sysop(who("N7LEM"))
}

struct One {
    messages: store::Handle,
}

impl One {
    async fn stored(kind: Type) -> Self {
        let Served { client, .. } = served();
        let new = message::New {
            attachments: vec![message::Attachment {
                name: "map.gif".into(),
                content_type: "image/gif".into(),
                size: 3,
            }],
            ..new_message(kind, "W1AW", "KZ2X", "Lunch", NOW)
        };
        let messages = client.messages;
        let stored =
            messages.create_message_with_attachments(new, "noon", &[b"map".to_vec()]).await;
        assert_eq!(stored.unwrap(), ONE);
        Self { messages }
    }

    async fn header(&self) -> message::Header {
        self.messages.get_header(ONE, Requester::Station).await.unwrap().unwrap()
    }

    fn untouched(kind: Type) -> message::Header {
        message::Header {
            attachments: vec![message::Attachment {
                name: "map.gif".into(),
                content_type: "image/gif".into(),
                size: 3,
            }],
            body_length: 4,
            ..urf_mail::message::testing::header(1, kind, "W1AW", "KZ2X", "Lunch", NOW)
        }
    }

    async fn may_be_read_by(&self, requester: Requester) {
        assert_eq!(
            self.messages.get_header(ONE, requester).await.unwrap(),
            Some(self.header().await)
        );
        assert_eq!(self.messages.read_body(ONE, requester).await.unwrap(), "noon");
        assert_eq!(self.messages.read_attachment(ONE, 0, requester).await.unwrap(), b"map");
        let at = name("KZ2X/1");
        assert_eq!(
            self.messages.get_named(&at, requester).await.unwrap(),
            Some(self.header().await)
        );
        assert_eq!(self.messages.read_body(at.clone(), requester).await.unwrap(), "noon");
        assert_eq!(self.messages.read_attachment(at.clone(), 0, requester).await.unwrap(), b"map");
    }

    async fn may_not_be_read_by(&self, requester: Requester) {
        let at = name("KZ2X/1");
        let messages = &self.messages;
        not_yours(&messages.get_header(ONE, requester).await);
        not_yours(&messages.read_body(ONE, requester).await);
        not_yours(&messages.read_attachment(ONE, 0, requester).await);
        not_yours(&messages.get_named(&at, requester).await);
        not_yours(&messages.read_body(at.clone(), requester).await);
        not_yours(&messages.read_attachment(at, 0, requester).await);
    }
}

fn not_yours<T: std::fmt::Debug>(reply: &Result<T, Error>) {
    assert!(matches!(reply, Err(Error::Refused(Refusal::NotYours(ONE)))), "{reply:?}");
}

fn in_the_wrong_state<T: std::fmt::Debug>(reply: &Result<T, Error>) {
    assert!(matches!(reply, Err(Error::Refused(Refusal::WrongState(ONE)))), "{reply:?}");
}

#[tokio::test]
async fn a_personal_message_is_read_by_its_sender() {
    One::stored(Type::Personal).await.may_be_read_by(sender()).await;
}

#[tokio::test]
async fn a_personal_message_is_read_by_its_addressee() {
    One::stored(Type::Personal).await.may_be_read_by(addressee()).await;
}

#[tokio::test]
async fn a_personal_message_is_read_by_the_sysop() {
    One::stored(Type::Personal).await.may_be_read_by(sysop()).await;
}

#[tokio::test]
async fn a_personal_message_is_read_by_the_station() {
    One::stored(Type::Personal).await.may_be_read_by(Requester::Station).await;
}

#[tokio::test]
async fn a_personal_message_is_not_read_by_a_third_user() {
    One::stored(Type::Personal).await.may_not_be_read_by(third_user()).await;
}

#[tokio::test]
async fn a_personal_message_is_not_read_by_a_reader_who_has_not_logged_in() {
    One::stored(Type::Personal).await.may_not_be_read_by(Requester::Anonymous).await;
}

#[tokio::test]
async fn a_bulletin_is_read_by_a_third_user() {
    One::stored(Type::Bulletin).await.may_be_read_by(third_user()).await;
}

#[tokio::test]
async fn a_bulletin_is_read_by_a_reader_who_has_not_logged_in() {
    One::stored(Type::Bulletin).await.may_be_read_by(Requester::Anonymous).await;
}

#[tokio::test]
async fn a_traffic_message_is_read_by_its_sender() {
    One::stored(Type::Traffic).await.may_be_read_by(sender()).await;
}

#[tokio::test]
async fn a_traffic_message_is_read_by_its_addressee() {
    One::stored(Type::Traffic).await.may_be_read_by(addressee()).await;
}

#[tokio::test]
async fn a_traffic_message_is_read_by_the_sysop() {
    One::stored(Type::Traffic).await.may_be_read_by(sysop()).await;
}

#[tokio::test]
async fn a_traffic_message_is_not_read_by_a_third_user() {
    One::stored(Type::Traffic).await.may_not_be_read_by(third_user()).await;
}

#[tokio::test]
async fn a_traffic_message_is_not_read_by_a_reader_who_has_not_logged_in() {
    One::stored(Type::Traffic).await.may_not_be_read_by(Requester::Anonymous).await;
}

#[tokio::test]
async fn a_message_read_whole_comes_with_the_name_it_was_asked_for_by() {
    let one = One::stored(Type::Personal).await;
    let at = name("W1AW/SENT/1");
    assert_eq!(
        one.messages.read(&at, sender()).await.unwrap(),
        Read::Message(Box::new(MessageContent {
            name: at.clone(),
            header: One::untouched(Type::Personal),
            body: "noon".into(),
        }))
    );
    assert_eq!(one.messages.read(&name("KZ2X/1"), third_user()).await.unwrap(), Read::NotYours);
    assert_eq!(one.messages.read(&name("KZ2X/2"), addressee()).await.unwrap(), Read::NotFound);
}

#[tokio::test]
async fn an_attachment_comes_with_its_description() {
    let one = One::stored(Type::Personal).await;
    let at = name("KZ2X/1");
    let attached =
        async |index, requester| one.messages.attachment(&at, index, requester).await.unwrap();
    let Attached::Data { descriptor, bytes } = attached(0, addressee()).await else {
        panic!("the addressee is given no attachment");
    };
    assert_eq!(descriptor, One::untouched(Type::Personal).attachments[0]);
    assert_eq!(bytes, b"map");
    assert!(matches!(attached(1, addressee()).await, Attached::NotFound));
    assert!(matches!(attached(0, third_user()).await, Attached::NotYours));
    let absent = one.messages.attachment(&name("KZ2X/2"), 0, addressee()).await.unwrap();
    assert!(matches!(absent, Attached::NotFound));
}

#[tokio::test]
async fn reading_a_message_marks_nothing() {
    let one = One::stored(Type::Personal).await;
    one.may_be_read_by(addressee()).await;
    let read = one.messages.read(&name("KZ2X/1"), addressee()).await.unwrap();
    assert!(matches!(read, Read::Message(_)));
    assert_eq!(one.header().await, One::untouched(Type::Personal));
    assert_eq!(one.messages.sequences(&who("KZ2X")).await.unwrap(), []);
}

#[tokio::test]
async fn anothers_sent_area_has_no_message_but_for_the_sysop_and_the_station() {
    let one = One::stored(Type::Bulletin).await;
    let at = name("W1AW/SENT/1");
    let named = async |requester| one.messages.get_named(&at, requester).await.unwrap();
    assert_eq!(named(sender()).await, Some(One::untouched(Type::Bulletin)));
    assert_eq!(named(sysop()).await, Some(One::untouched(Type::Bulletin)));
    assert_eq!(named(Requester::Station).await, Some(One::untouched(Type::Bulletin)));
    assert_eq!(named(addressee()).await, None);
    assert_eq!(named(third_user()).await, None);
    assert_eq!(named(Requester::Anonymous).await, None);
    let refused = one.messages.read_body(at, third_user()).await.unwrap_err();
    assert_eq!(refused.to_string(), "there is no message /W1AW/SENT/1");
}

#[tokio::test]
async fn a_message_named_by_an_absent_number_is_refused_as_absent() {
    let one = One::stored(Type::Personal).await;
    let absent = name("KZ2X/2");
    let refused = one.messages.mark_read(absent.clone(), NOW, addressee()).await.unwrap_err();
    assert!(matches!(refused, Error::Refused(Refusal::NoneAt(at)) if at == absent));
    let kill = one.messages.kill_message(absent, addressee()).await.unwrap();
    assert_eq!(kill, KillResult::NotFound);
}

async fn killed_by(kind: Type, requester: Requester) {
    let one = One::stored(kind).await;
    assert_eq!(one.messages.kill_message(ONE, requester).await.unwrap(), KillResult::Killed);
    assert!(one.header().await.killed);
    let unkilled = one.messages.unkill_message(name("KZ2X/1"), requester).await.unwrap();
    assert_eq!(unkilled, UnkillResult::Unkilled);
    assert!(!one.header().await.killed);
}

async fn not_killed_by(kind: Type, requester: Requester) {
    let one = One::stored(kind).await;
    let refused = one.messages.kill_message(name("KZ2X/1"), requester).await.unwrap();
    assert_eq!(refused, KillResult::NotYours);
    assert_eq!(one.header().await, One::untouched(kind));
    one.messages.kill_message(ONE, Requester::Station).await.unwrap();
    let refused = one.messages.unkill_message(ONE, requester).await.unwrap();
    assert_eq!(refused, UnkillResult::NotYours);
    assert!(one.header().await.killed);
}

#[tokio::test]
async fn a_personal_message_is_killed_and_unkilled_by_its_sender() {
    killed_by(Type::Personal, sender()).await;
}

#[tokio::test]
async fn a_personal_message_is_killed_and_unkilled_by_its_addressee() {
    killed_by(Type::Personal, addressee()).await;
}

#[tokio::test]
async fn a_personal_message_is_killed_and_unkilled_by_the_sysop() {
    killed_by(Type::Personal, sysop()).await;
}

#[tokio::test]
async fn a_personal_message_is_killed_and_unkilled_by_the_station() {
    killed_by(Type::Personal, Requester::Station).await;
}

#[tokio::test]
async fn a_personal_message_is_not_killed_or_unkilled_by_a_third_user() {
    not_killed_by(Type::Personal, third_user()).await;
}

#[tokio::test]
async fn a_personal_message_is_not_killed_or_unkilled_by_a_reader_who_has_not_logged_in() {
    not_killed_by(Type::Personal, Requester::Anonymous).await;
}

#[tokio::test]
async fn a_bulletin_is_killed_and_unkilled_by_its_sender() {
    killed_by(Type::Bulletin, sender()).await;
}

#[tokio::test]
async fn a_bulletin_is_not_killed_or_unkilled_by_a_third_user() {
    not_killed_by(Type::Bulletin, third_user()).await;
}

#[tokio::test]
async fn a_bulletin_is_not_killed_or_unkilled_by_a_reader_who_has_not_logged_in() {
    not_killed_by(Type::Bulletin, Requester::Anonymous).await;
}

#[tokio::test]
async fn a_traffic_message_is_killed_and_unkilled_by_its_addressee() {
    killed_by(Type::Traffic, addressee()).await;
}

#[tokio::test]
async fn a_traffic_message_is_not_killed_or_unkilled_by_a_third_user() {
    not_killed_by(Type::Traffic, third_user()).await;
}

#[tokio::test]
async fn a_message_that_is_not_there_is_neither_killed_nor_unkilled() {
    let one = One::stored(Type::Personal).await;
    let nine = message::Id(9);
    assert_eq!(one.messages.kill_message(nine, sysop()).await.unwrap(), KillResult::NotFound);
    assert_eq!(one.messages.unkill_message(nine, sysop()).await.unwrap(), UnkillResult::NotFound);
}

async fn delivered_by(requester: Requester) {
    let one = One::stored(Type::Traffic).await;
    assert_eq!(
        one.messages.mark_delivered(ONE, requester).await.unwrap(),
        DeliverResult::Delivered
    );
    assert!(one.header().await.delivered);
}

async fn not_delivered_by(kind: Type, requester: Requester, refusal: DeliverResult) {
    let one = One::stored(kind).await;
    assert_eq!(one.messages.mark_delivered(name("KZ2X/1"), requester).await.unwrap(), refusal);
    assert_eq!(one.header().await, One::untouched(kind));
}

#[tokio::test]
async fn a_traffic_message_is_marked_delivered_by_its_addressee() {
    delivered_by(addressee()).await;
}

#[tokio::test]
async fn a_traffic_message_is_marked_delivered_by_the_sysop() {
    delivered_by(sysop()).await;
}

#[tokio::test]
async fn a_traffic_message_is_marked_delivered_by_the_station() {
    delivered_by(Requester::Station).await;
}

#[tokio::test]
async fn a_traffic_message_is_not_marked_delivered_by_its_sender() {
    not_delivered_by(Type::Traffic, sender(), DeliverResult::NotYours).await;
}

#[tokio::test]
async fn a_traffic_message_is_not_marked_delivered_by_a_third_user() {
    not_delivered_by(Type::Traffic, third_user(), DeliverResult::NotYours).await;
}

#[tokio::test]
async fn a_traffic_message_is_not_marked_delivered_by_a_reader_who_has_not_logged_in() {
    not_delivered_by(Type::Traffic, Requester::Anonymous, DeliverResult::NotYours).await;
}

#[tokio::test]
async fn a_personal_message_is_not_marked_delivered_by_its_addressee() {
    not_delivered_by(Type::Personal, addressee(), DeliverResult::NotTraffic).await;
}

#[tokio::test]
async fn a_personal_message_is_not_marked_delivered_by_the_sysop() {
    not_delivered_by(Type::Personal, sysop(), DeliverResult::NotTraffic).await;
}

#[tokio::test]
async fn a_bulletin_is_not_marked_delivered_by_the_sysop() {
    not_delivered_by(Type::Bulletin, sysop(), DeliverResult::NotTraffic).await;
}

#[tokio::test]
async fn a_message_that_is_not_there_is_not_marked_delivered() {
    let one = One::stored(Type::Traffic).await;
    let absent = one.messages.mark_delivered(message::Id(9), sysop()).await.unwrap();
    assert_eq!(absent, DeliverResult::NotFound);
}

async fn held_by(kind: Type, requester: Requester) {
    let one = One::stored(kind).await;
    assert_eq!(one.messages.hold_message(ONE, requester).await.unwrap(), Holding::Held);
    assert!(one.header().await.held);
    let released = one.messages.unhold_message(name("KZ2X/1"), requester).await.unwrap();
    assert_eq!(released, Holding::Released);
    assert!(!one.header().await.held);
}

async fn not_held_by(kind: Type, requester: Requester) {
    let one = One::stored(kind).await;
    let refused = one.messages.hold_message(name("KZ2X/1"), requester).await.unwrap();
    assert_eq!(refused, Holding::NotYours);
    assert_eq!(one.header().await, One::untouched(kind));
    one.messages.hold_message(ONE, Requester::Station).await.unwrap();
    assert_eq!(one.messages.unhold_message(ONE, requester).await.unwrap(), Holding::NotYours);
    assert!(one.header().await.held);
}

#[tokio::test]
async fn a_personal_message_is_held_and_released_by_the_sysop() {
    held_by(Type::Personal, sysop()).await;
}

#[tokio::test]
async fn a_bulletin_is_held_and_released_by_the_sysop() {
    held_by(Type::Bulletin, sysop()).await;
}

#[tokio::test]
async fn a_traffic_message_is_held_and_released_by_the_sysop() {
    held_by(Type::Traffic, sysop()).await;
}

#[tokio::test]
async fn a_message_is_held_and_released_by_the_station() {
    held_by(Type::Personal, Requester::Station).await;
}

#[tokio::test]
async fn a_personal_message_is_not_held_or_released_by_its_sender() {
    not_held_by(Type::Personal, sender()).await;
}

#[tokio::test]
async fn a_personal_message_is_not_held_or_released_by_its_addressee() {
    not_held_by(Type::Personal, addressee()).await;
}

#[tokio::test]
async fn a_personal_message_is_not_held_or_released_by_a_third_user() {
    not_held_by(Type::Personal, third_user()).await;
}

#[tokio::test]
async fn a_bulletin_is_not_held_or_released_by_its_sender() {
    not_held_by(Type::Bulletin, sender()).await;
}

#[tokio::test]
async fn a_bulletin_is_not_held_or_released_by_a_reader_who_has_not_logged_in() {
    not_held_by(Type::Bulletin, Requester::Anonymous).await;
}

#[tokio::test]
async fn a_traffic_message_is_not_held_or_released_by_its_addressee() {
    not_held_by(Type::Traffic, addressee()).await;
}

#[tokio::test]
async fn the_sysop_is_told_that_a_message_is_held_already_or_is_not_held() {
    let one = One::stored(Type::Personal).await;
    assert_eq!(one.messages.unhold_message(ONE, sysop()).await.unwrap(), Holding::NotHeld);
    assert_eq!(one.header().await, One::untouched(Type::Personal));
    one.messages.hold_message(ONE, sysop()).await.unwrap();
    assert_eq!(one.messages.hold_message(ONE, sysop()).await.unwrap(), Holding::AlreadyHeld);
    assert!(one.header().await.held);
    let nine = message::Id(9);
    assert_eq!(one.messages.hold_message(nine, sysop()).await.unwrap(), Holding::NotFound);
    assert_eq!(one.messages.unhold_message(nine, sysop()).await.unwrap(), Holding::NotFound);
}

#[tokio::test]
async fn a_personal_message_is_marked_read_and_unread_by_its_addressee() {
    let one = One::stored(Type::Personal).await;
    one.messages.mark_read(name("KZ2X/1"), NOW, addressee()).await.unwrap();
    assert_eq!(one.header().await.read_at, Some(NOW));
    one.messages.mark_unread(ONE, addressee()).await.unwrap();
    assert_eq!(one.header().await.read_at, None);
}

#[tokio::test]
async fn a_personal_message_is_marked_read_by_the_sysop_it_is_addressed_to() {
    let one = One::stored(Type::Personal).await;
    one.messages.mark_read(ONE, NOW, Requester::Sysop(who("KZ2X"))).await.unwrap();
    assert_eq!(one.header().await.read_at, Some(NOW));
}

#[tokio::test]
async fn a_message_is_marked_read_by_the_station() {
    let one = One::stored(Type::Bulletin).await;
    one.messages.mark_read(ONE, NOW, Requester::Station).await.unwrap();
    assert_eq!(one.header().await.read_at, Some(NOW));
}

async fn a_personal_message_not_marked_read_by(requester: Requester) {
    let one = One::stored(Type::Personal).await;
    not_yours(&one.messages.mark_read(ONE, NOW, requester).await);
    assert_eq!(one.header().await, One::untouched(Type::Personal));
    one.messages.mark_read(ONE, NOW, addressee()).await.unwrap();
    not_yours(&one.messages.mark_unread(ONE, requester).await);
    assert_eq!(one.header().await.read_at, Some(NOW));
}

#[tokio::test]
async fn a_personal_message_is_not_marked_read_or_unread_by_its_sender() {
    a_personal_message_not_marked_read_by(sender()).await;
}

#[tokio::test]
async fn a_personal_message_is_not_marked_read_or_unread_by_a_third_user() {
    a_personal_message_not_marked_read_by(third_user()).await;
}

#[tokio::test]
async fn a_personal_message_is_not_marked_read_or_unread_by_a_sysop_it_is_not_addressed_to() {
    a_personal_message_not_marked_read_by(sysop()).await;
}

#[tokio::test]
async fn a_personal_message_is_not_marked_read_or_unread_by_a_reader_who_has_not_logged_in() {
    a_personal_message_not_marked_read_by(Requester::Anonymous).await;
}

#[tokio::test]
async fn a_bulletin_is_not_marked_read_by_the_station_it_is_addressed_to() {
    let one = One::stored(Type::Bulletin).await;
    in_the_wrong_state(&one.messages.mark_read(ONE, NOW, addressee()).await);
    assert_eq!(one.header().await, One::untouched(Type::Bulletin));
}

#[tokio::test]
async fn a_traffic_message_is_not_marked_read_by_its_addressee() {
    let one = One::stored(Type::Traffic).await;
    in_the_wrong_state(&one.messages.mark_read(ONE, NOW, addressee()).await);
    assert_eq!(one.header().await, One::untouched(Type::Traffic));
}

async fn three_notes() -> store::Handle {
    let Served { client, .. } = served();
    for (from, to) in [("W1AW", "KZ2X"), ("W1AW", "VK2DOT"), ("KZ2X", "W1AW")] {
        let note = new_message(Type::Personal, from, to, "Test", NOW);
        client.messages.create_message(note, "text").await.unwrap();
    }
    client.messages
}

async fn killed(messages: &store::Handle) -> Vec<u32> {
    let headers = messages.all_headers().await.unwrap();
    headers.iter().filter(|header| header.killed).map(|header| header.id.0).collect()
}

#[tokio::test]
async fn a_user_discards_a_set_of_their_own_messages_and_one_already_gone_is_passed_over() {
    let messages = three_notes().await;
    let another = new_message(Type::Personal, "W1AW", "KZ2X", "Test", NOW);
    messages.create_message(another, "text").await.unwrap();
    let theirs = [message::Id(1), message::Id(9), message::Id(4)];
    messages.discard(&area("KZ2X"), &theirs, addressee()).await.unwrap();
    assert_eq!(killed(&messages).await, [1, 4]);
}

#[tokio::test]
async fn a_set_with_a_message_that_is_not_the_users_kills_none() {
    let messages = three_notes().await;
    for from in ["KZ2X", "W1AW"] {
        let bulletin = new_message(Type::Bulletin, from, "WX", "Test", NOW);
        messages.create_message(bulletin, "text").await.unwrap();
    }
    let both = [message::Id(4), message::Id(5)];
    let refused = messages.discard(&area("WX"), &both, addressee()).await;
    assert!(
        matches!(refused, Err(Error::Refused(Refusal::NotYours(message::Id(5))))),
        "{refused:?}"
    );
    assert_eq!(killed(&messages).await, [] as [u32; 0]);
}

#[tokio::test]
async fn the_sysop_and_the_station_kill_any_set_and_a_reader_who_has_not_logged_in_none() {
    let messages = three_notes().await;
    let refused = messages.discard(&area("KZ2X"), &[ONE], Requester::Anonymous).await;
    assert!(
        matches!(refused, Err(Error::Refused(Refusal::NotYours(message::Id(1))))),
        "{refused:?}"
    );
    messages.discard(&area("KZ2X"), &[ONE], sysop()).await.unwrap();
    messages.discard(&area("VK2DOT"), &[message::Id(2)], Requester::Station).await.unwrap();
    assert_eq!(killed(&messages).await, [1, 2]);
}

#[tokio::test]
async fn the_messages_under_some_numbers_are_named_killed_or_not_whoever_they_are_for() {
    let messages = three_notes().await;
    let another = new_message(Type::Personal, "VK2DOT", "KZ2X", "Test", NOW);
    messages.create_message(another, "text").await.unwrap();
    messages.kill_message(ONE, Requester::Station).await.unwrap();
    let under = async |numbers: &str, requester| {
        let numbers: message::Numbers = numbers.parse().unwrap();
        let numbered = numbers.placed(&area("KZ2X"), &who("N7LEM"));
        messages.numbered(&numbered, requester).await.unwrap()
    };
    let both = [name("KZ2X/1"), name("KZ2X/2")];
    assert_eq!(under("KZ2X/1-9", addressee()).await, both);
    assert_eq!(under("KZ2X/1-9", sender()).await, both);
    assert_eq!(under("KZ2X/2,5", third_user()).await, [name("KZ2X/2")]);
    assert_eq!(under("KZ2X/3-9", sysop()).await, []);
    assert_eq!(under("W1AW/SENT/1-9", third_user()).await, []);
    assert_eq!(under("W1AW/SENT/1-9", Requester::Anonymous).await, []);
    assert_eq!(under("W1AW/SENT/1-9", sender()).await, [name("W1AW/SENT/1"), name("W1AW/SENT/2")]);
    assert_eq!(under("W1AW/SENT/2", sysop()).await, [name("W1AW/SENT/2")]);
}

async fn one_of_each() -> store::Handle {
    let Served { client, .. } = served();
    for kind in [Type::Personal, Type::Bulletin, Type::Traffic] {
        let new = new_message(kind, "W1AW", "KZ2X", "Test", NOW);
        client.messages.create_message(new, "text").await.unwrap();
    }
    client.messages
}

fn within(requester: Requester) -> Scope {
    Scope { requester, killed: false }
}

#[tokio::test]
async fn a_listing_for_a_reader_who_has_not_logged_in_has_the_bulletins_and_nothing_else() {
    let messages = one_of_each().await;
    let anonymous = within(Requester::Anonymous);
    let listed = async |which: Selection| ids(&messages.select(&which, &anonymous).await.unwrap());
    assert_eq!(listed(Selection::All).await, [2]);
    assert_eq!(listed(Selection::New).await, [2]);
    assert_eq!(listed(Selection::Mine).await, [] as [u32; 0]);
    assert_eq!(listed(Selection::Not(Box::new(Selection::Mine))).await, [2]);
    assert_eq!(listed(Selection::Area(area("W1AW/SENT"))).await, [] as [u32; 0]);
}

#[tokio::test]
async fn a_listing_for_the_station_has_every_message() {
    let messages = one_of_each().await;
    let listed = messages.select(&Selection::All, &within(Requester::Station)).await.unwrap();
    assert_eq!(ids(&listed), [1, 2, 3]);
}

#[tokio::test]
async fn a_requester_with_no_callsign_has_no_sequence_to_mark() {
    let messages = one_of_each().await;
    let seen = Name::seen();
    for requester in [Requester::Anonymous, Requester::Station] {
        let scope = within(requester);
        let add = messages.mark_sequence(&seen, &Selection::All, SequenceMark::Add, &scope).await;
        let refused = add.unwrap_err();
        assert_eq!(
            refused.to_string(),
            "messagesd: selected.scope.requester: has no callsign to keep a sequence for"
        );
    }
}

#[tokio::test]
async fn a_message_is_not_marked_shown_to_a_requester_with_no_callsign() {
    let one = One::stored(Type::Personal).await;
    for requester in [Requester::Anonymous, Requester::Station] {
        let shown = one.messages.mark_shown(&name("KZ2X/1"), NOW, requester).await;
        assert_eq!(
            shown.unwrap_err().to_string(),
            "messagesd: requester: has no callsign to keep a sequence for"
        );
    }
    assert_eq!(one.header().await, One::untouched(Type::Personal));
}

#[tokio::test]
async fn a_message_that_is_absent_is_not_marked_shown() {
    let one = One::stored(Type::Personal).await;
    let absent = name("KZ2X/2");
    let refused = one.messages.mark_shown(&absent, NOW, addressee()).await.unwrap_err();
    assert!(matches!(refused, Error::Refused(Refusal::NoneAt(at)) if at == absent));
}

#[tokio::test]
async fn a_listing_ages_messages_by_the_clock_of_messagesd() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    for days in [11, 9] {
        let created = STATION_NOW - SignedDuration::from_hours(24 * days);
        let new = new_message(Type::Bulletin, "W1AW", "WX", "Test", created);
        messages.create_message(new, "text").await.unwrap();
    }
    let older = messages.select(&Selection::OlderThan(10), &within(sysop())).await.unwrap();
    assert_eq!(ids(&older), [1]);
}

fn to_ann() -> Delivery {
    Delivery {
        msg_type: Type::Personal,
        from: "KZ2X".into(),
        dst: message::Destination::Email("ann@example.org".parse().unwrap()),
        bid: None,
        subject: "Lunch".into(),
        body: bytes::Bytes::from_static(b"noon"),
        attachments: Vec::new(),
    }
}

#[tokio::test]
async fn a_message_to_an_internet_address_is_refused_when_the_station_has_no_gateway() {
    let Served { client, .. } = served();
    let refused = client.messages.submit(to_ann()).await;
    assert!(matches!(refused, Err(Rejection::NoGateway)), "{refused:?}");
    assert_eq!(client.messages.message_count().await.unwrap(), 0);
}

#[tokio::test]
async fn a_message_to_an_internet_address_is_stored_when_the_station_has_a_gateway() {
    let gateway = Station { isp_gateway: true, ..station(&id("N7LEM")) };
    let Served { client, .. } = served_as(stores(), gateway);
    assert_eq!(client.messages.submit(to_ann()).await.unwrap(), Accepted::Stored(ONE));
}

#[test]
fn a_request_that_does_not_say_who_it_is_for_is_refused_as_malformed() {
    let Raw { runtime, channel } = raw(socket());
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let header = messages.get_header(Request::new(v1::GetHeaderRequest { id: 1, requester: None }));
    assert_eq!(refused(runtime.block_on(header)), "requester: is absent");
    let place = v1::FindHeaderRequest { area: "WX".into(), number: 1, requester: None };
    let found = runtime.block_on(messages.find_header(Request::new(place)));
    assert_eq!(refused(found), "requester: is absent");
    let one = Some(wire::reference(&ONE.into()));
    let body = v1::ReadBodyRequest { message: one.clone(), requester: None };
    let body = runtime.block_on(messages.read_body(Request::new(body)));
    assert_eq!(refused(body), "requester: is absent");
    let data = v1::ReadAttachmentRequest { message: one.clone(), index: 0, requester: None };
    let data = runtime.block_on(messages.read_attachment(Request::new(data)));
    assert_eq!(refused(data), "requester: is absent");
    let killed = Some(v1::mark_request::Mark::Killed(true));
    let mark = v1::MarkRequest { message: one, mark: killed, requester: None };
    let mark = runtime.block_on(messages.mark(Request::new(mark)));
    assert_eq!(refused(mark), "requester: is absent");
    let discard = v1::DiscardRequest { area: "KZ2X".into(), ids: vec![1], requester: None };
    let discard = runtime.block_on(messages.discard(Request::new(discard)));
    assert_eq!(refused(discard), "requester: is absent");
}

#[test]
fn a_request_about_a_message_that_it_does_not_name_is_refused_as_malformed() {
    let Raw { runtime, channel } = raw(socket());
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let requester = Some(wire::requester(Requester::Station));
    let body = v1::ReadBodyRequest { message: None, requester: requester.clone() };
    let body = runtime.block_on(messages.read_body(Request::new(body)));
    assert_eq!(refused(body), "message: is absent");
    let nought = v1::Place { area: "WX".into(), number: 0 };
    let unnumbered =
        v1::MessageReference { reference: Some(v1::message_reference::Reference::Place(nought)) };
    let body = v1::ReadBodyRequest { message: Some(unnumbered), requester };
    let body = runtime.block_on(messages.read_body(Request::new(body)));
    assert_eq!(refused(body), "message.place.number: is absent");
}
