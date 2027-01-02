// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use chatd_client::chat::Topic as Room;
use chatd_client::conference::Subscription;

const NOW: Timestamp = Timestamp::constant(1_760_000_000, 0);
const PROBE: Duration = Duration::from_millis(50);
const WITHIN: Duration = Duration::from_secs(20);

fn general() -> Topic {
    Topic::Chat(Room::new("General"))
}

fn dx() -> Topic {
    Topic::Chat(Room::new("DX"))
}

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn here(callsign: &str, name: &str) -> Member {
    Member { callsign: callsign.into(), node: Node::Here, attributes: named(name) }
}

fn seated(seat: ClientId, callsign: &str, name: &str) -> Member {
    Member { node: Node::Seat(seat), ..here(callsign, name) }
}

fn named(name: &str) -> Attributes {
    Attributes { name: name.into(), ..Attributes::default() }
}

fn down(sequence: u64, event: Event) -> Down {
    Down { at: NOW, origin: Node::Here, sequence, event }
}

fn to_topic(topic: &Topic, down: Down) -> Sent {
    Sent { to: Address::Topic(topic.clone()), down }
}

fn to_station(call: &str, down: Down) -> Sent {
    Sent { to: Address::Station(call.into()), down }
}

fn line(topic: &Topic, from: Member, text: &str, to: Option<&str>) -> Event {
    Event::Said {
        topic: topic.clone(),
        from,
        kind: Kind::Line,
        text: text.into(),
        to: to.map(BString::from),
    }
}

fn hub() -> Hub {
    Hub::new(Conference::Chat, Clock::fixed(NOW), 2)
}

#[test]
fn a_member_joins_speaks_and_leaves_and_each_is_published_to_the_topic_in_order() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    let (_, members) = hub.join(w1aw, &general(), named("Hiram"));
    hub.say(w1aw, general(), Kind::Line, "hello".into(), None);
    hub.leave(w1aw, &general());
    let hiram = seated(w1aw, "W1AW", "Hiram");
    assert_eq!(members, Some(vec![hiram.clone()]));
    assert_eq!(
        hub.take_sent(),
        [
            to_topic(
                &general(),
                down(1, Event::Arrived { topic: general(), member: hiram.clone() })
            ),
            to_topic(&general(), down(2, line(&general(), hiram.clone(), "hello", None))),
            to_topic(&general(), down(3, Event::Departed { topic: general(), member: hiram })),
        ]
    );
    assert_eq!(hub.topics(), []);
}

#[test]
fn a_line_is_from_the_seats_caller_and_one_from_a_seat_not_joined_is_refused() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    assert_eq!(hub.say(w1aw, general(), Kind::Line, "hello".into(), None), None);
    hub.join(w1aw, &general(), named("Hiram"));
    hub.take_sent();
    let said = hub.say(w1aw, general(), Kind::Line, "hello".into(), None);
    assert_eq!(said, Some(down(2, line(&general(), seated(w1aw, "W1AW", "Hiram"), "hello", None))));
}

#[test]
fn a_private_line_goes_to_the_addressee_and_the_sender_and_is_not_kept() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    let kz2x = hub.seat(id("KZ2X"));
    hub.join(w1aw, &general(), named("Hiram"));
    hub.join(kz2x, &dx(), named("Dan"));
    hub.take_sent();
    hub.say(w1aw, general(), Kind::Line, "psst".into(), Some("kz2x".into()));
    let said = down(2, line(&general(), seated(w1aw, "W1AW", "Hiram"), "psst", Some("kz2x")));
    assert_eq!(hub.take_sent(), [to_station("KZ2X", said.clone()), to_station("W1AW", said)]);
    assert_eq!(hub.history(&general()), []);
}

#[test]
fn a_private_line_finds_its_addressee_by_the_octets_of_their_name() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    let kz2x = hub.seat(id("KZ2X"));
    let vk2dot = hub.seat(id("VK2DOT"));
    let called = |name: &[u8]| Attributes { name: name.into(), ..Attributes::default() };
    hub.join(w1aw, &general(), named("Hiram"));
    hub.join(kz2x, &general(), called(b"M\xC4X"));
    hub.join(vk2dot, &general(), called(b"M\xD6X"));
    hub.take_sent();
    let to = b"m\xD6x".into();
    let said = hub.say(w1aw, general(), Kind::Line, b"Tr\xE8s bien".into(), Some(to)).unwrap();
    let name = Address::Station(b"M\xD6X".into());
    assert_eq!(
        hub.take_sent(),
        [
            Sent { to: name, down: said.clone() },
            to_station("VK2DOT", said.clone()),
            to_station("W1AW", said),
        ]
    );
}

#[test]
fn a_private_line_between_two_sessions_of_one_address_is_sent_to_that_address_once() {
    let mut hub = hub();
    let first = hub.seat(id("W1AW"));
    let second = hub.seat(id("W1AW"));
    hub.join(first, &general(), named("Hiram"));
    hub.join(second, &dx(), named("Percy"));
    hub.take_sent();
    let said = hub.say(first, general(), Kind::Line, "psst".into(), Some("percy".into())).unwrap();
    assert_eq!(hub.take_sent(), [to_station("PERCY", said.clone()), to_station("W1AW", said)]);
}

#[test]
fn two_sessions_of_one_address_are_two_members_with_a_seat_each() {
    let mut hub = hub();
    let first = hub.seat(id("W1AW"));
    let second = hub.seat(id("W1AW"));
    hub.join(first, &general(), named("Hiram"));
    let (_, members) = hub.join(second, &general(), named("Hiram"));
    assert_eq!(
        members,
        Some(vec![seated(first, "W1AW", "Hiram"), seated(second, "W1AW", "Hiram")])
    );
}

#[test]
fn the_history_keeps_the_last_public_lines_up_to_its_bound() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    hub.join(w1aw, &general(), named("Hiram"));
    for text in ["one", "two", "three"] {
        hub.say(w1aw, general(), Kind::Line, text.into(), None);
    }
    let hiram = seated(w1aw, "W1AW", "Hiram");
    assert_eq!(
        hub.history(&general()),
        [
            down(3, line(&general(), hiram.clone(), "two", None)),
            down(4, line(&general(), hiram, "three", None)),
        ]
    );
}

#[test]
fn a_join_while_in_another_topic_is_a_move() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    hub.join(w1aw, &general(), named("Hiram"));
    hub.take_sent();
    let (here_now, _) = hub.join(w1aw, &dx(), named("Hiram"));
    let hiram = seated(w1aw, "W1AW", "Hiram");
    let arrived = down(1, Event::Arrived { topic: dx(), member: hiram.clone() });
    let [Here::Moved(client, moved)] = here_now.as_slice() else { panic!("a move") };
    assert_eq!((client, moved), (&w1aw, &arrived));
    assert_eq!(
        hub.take_sent(),
        [
            to_topic(&general(), down(2, Event::Departed { topic: general(), member: hiram })),
            to_topic(&dx(), arrived),
        ]
    );
}

#[test]
fn a_join_to_another_conference_is_refused() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    let convers = Topic::Convers(chatd_client::convers::Channel(0));
    assert_eq!(hub.join(w1aw, &convers, named("Hiram")).1, None);
    assert_eq!(hub.take_sent(), []);
}

#[test]
fn a_remote_member_is_listed_with_those_here_and_its_lines_are_published() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    hub.join(w1aw, &general(), named("Hiram"));
    hub.take_sent();
    let dan = Member {
        callsign: "KZ2X".into(),
        node: Node::Remote("N7LEM".into()),
        attributes: named("Dan"),
    };
    let arrived = Event::Arrived { topic: general(), member: dan.clone() };
    hub.heard(Published { at: NOW, node: "N7LEM".into(), event: arrived });
    let said = line(&general(), dan.clone(), "hi", None);
    hub.heard(Published { at: NOW, node: "N7LEM".into(), event: said.clone() });
    assert_eq!(hub.members(&general()), [dan, seated(w1aw, "W1AW", "Hiram")]);
    let from_n7lem =
        Down { at: NOW, origin: Node::Remote("N7LEM".into()), sequence: 3, event: said };
    assert_eq!(hub.take_sent().last(), Some(&to_topic(&general(), from_n7lem)));
}

#[test]
fn the_topics_are_each_room_of_the_conference_with_its_members() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    let kz2x = hub.seat(id("KZ2X"));
    hub.join(w1aw, &general(), named("Hiram"));
    hub.join(kz2x, &dx(), named("Dan"));
    assert_eq!(
        hub.topics(),
        [
            (dx(), vec![seated(kz2x, "KZ2X", "Dan")]),
            (general(), vec![seated(w1aw, "W1AW", "Hiram")])
        ]
    );
}

#[test]
fn an_unseated_member_departs_every_topic() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    hub.join(w1aw, &general(), named("Hiram"));
    hub.take_sent();
    hub.unseat(w1aw);
    let departed = Event::Departed { topic: general(), member: seated(w1aw, "W1AW", "Hiram") };
    assert_eq!(hub.take_sent(), [to_topic(&general(), down(2, departed))]);
    assert_eq!(hub.seat(id("W1AW")), ClientId(2));
}

#[test]
fn an_invitation_goes_to_the_station_invited() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    hub.join(w1aw, &general(), named("Hiram"));
    hub.take_sent();
    hub.invite(w1aw, "kz2x".into(), &dx());
    let invited =
        Event::Invited { topic: dx(), from: seated(w1aw, "W1AW", "Hiram"), to: "kz2x".into() };
    assert_eq!(hub.take_sent(), [to_station("KZ2X", down(1, invited))]);
}

#[test]
fn a_post_from_a_caller_in_chat_is_that_members_line_in_the_topic_they_are_in() {
    let mut hub = hub();
    let w1aw = hub.seat(id("W1AW"));
    hub.join(w1aw, &general(), named("Hiram"));
    hub.take_sent();
    hub.post(id("W1AW"), dx(), "hello".into());
    let said = down(2, line(&general(), seated(w1aw, "W1AW", "Hiram"), "hello", None));
    assert_eq!(hub.take_sent(), [to_topic(&general(), said)]);
    assert_eq!(hub.topics(), [(general(), vec![seated(w1aw, "W1AW", "Hiram")])]);
}

#[test]
fn a_post_from_a_caller_not_in_chat_is_kept_and_leaves_no_empty_topic() {
    let mut hub = hub();
    hub.post(id("K9WEB"), dx(), "hello".into());
    let said = down(1, line(&dx(), here("K9WEB", ""), "hello", None));
    assert_eq!(hub.take_sent(), [to_topic(&dx(), said.clone())]);
    assert_eq!(hub.history(&dx()), [said]);
    assert_eq!(hub.topics(), []);
}

#[tokio::test]
async fn a_conference_that_has_ended_does_not_answer_that_it_is_empty() {
    let (requests, _) = mpsc::channel(1);
    let ended = Service::new(requests);
    assert_eq!(ended.members(general()).await, None);
    assert_eq!(ended.topics().await, None);
    assert_eq!(ended.history(general()).await, None);
    assert_eq!(ended.send(Request::Leave { client: ClientId(1), topic: general() }).await, None);
}

fn numbered(sequence: u64) -> Sent {
    let said = line(&general(), here("KZ2X", "Dan"), "hello", None);
    to_topic(&general(), down(sequence, said))
}

async fn subscribed(publisher: &Publisher) -> Subscription {
    Subscription::open(publisher.endpoint(), Conference::Chat, "W1AW").await.unwrap()
}

async fn first_heard(
    publisher: &Publisher,
    subscription: &mut Subscription,
    repeated: &Sent,
) -> Down {
    let heard = async {
        loop {
            publisher.send(repeated);
            if let Ok(Some(down)) = tokio::time::timeout(PROBE, subscription.next()).await {
                return down;
            }
        }
    };
    tokio::time::timeout(WITHIN, heard).await.expect("the subscription takes effect")
}

#[tokio::test]
async fn a_publisher_binds_where_one_that_was_killed_left_its_socket() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conferences.sock");
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists());
    let publisher = Publisher::bind(&path).await.unwrap();
    assert_eq!(publisher.endpoint(), format!("ipc://{}", path.display()));
    let mut subscription = subscribed(&publisher).await;
    let heard = first_heard(&publisher, &mut subscription, &numbered(1)).await;
    assert_eq!(heard, numbered(1).down);
}

#[tokio::test]
async fn a_subscriber_hears_nothing_that_was_published_before_it_subscribed() {
    let (_directory, publisher) = listening::publisher().await;
    publisher.send(&numbered(1));
    let mut subscription = subscribed(&publisher).await;
    let heard = first_heard(&publisher, &mut subscription, &numbered(2)).await;
    assert_eq!(heard, numbered(2).down);
}
