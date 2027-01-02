// SPDX-License-Identifier: ISC

use std::time::Duration;

use bstr::ByteSlice;
use chat_api::v1::conferences_client::ConferencesClient;
use tokio::net::UnixStream;
use tonic::Code;
use tonic::transport::Channel;
use urf::time::Clock;

use super::*;
use crate::test_util::{Served, config, served};
use chatd_client::Error;
use chatd_client::chat::{Life, Topic as Room, User, Via};
use chatd_client::conference::{Attributes, ChatLink, Down, Event, Kind, Node, Seated};

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);
const WITHIN: Duration = Duration::from_secs(20);
const PROBE: Duration = Duration::from_millis(50);

const BOTH: &str = "chat {\n    link {\n        remote \"VK2DOT\"\n    }\n}\n\
                    convers {\n    link \"VK2DOT-1\"\n}\n";

struct Chatd {
    served: Served,
    _directory: tempfile::TempDir,
}

async fn chatd(stanza: &str) -> Chatd {
    let directory = tempfile::tempdir().unwrap();
    let served = served(&config(directory.path(), stanza), None, &Clock::fixed(NOW)).await;
    Chatd { served, _directory: directory }
}

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn general() -> Topic {
    Topic::Chat(Room::default())
}

fn named(name: &str) -> Attributes {
    Attributes { name: name.into(), ..Attributes::default() }
}

fn member(seated: &Seated, callsign: &str, name: &str) -> Member {
    let node = Node::Seat(seated.seat());
    Member { callsign: callsign.into(), node, attributes: named(name) }
}

async fn next(seated: &mut Seated) -> Option<Down> {
    tokio::time::timeout(WITHIN, seated.next()).await.expect("something heard in time")
}

async fn seated(chatd: &Chatd, callsign: &str) -> Seated {
    chatd.served.client.sit(&id(callsign), Conference::Chat).await.unwrap()
}

async fn hears_everything(seated: &mut Seated, name: &str) {
    seated.join(&general(), &named(name)).await.unwrap();
    loop {
        seated.update(&general(), &named(name)).await.unwrap();
        let heard = tokio::time::timeout(PROBE, seated.next()).await;
        if let Ok(Some(Down { event: Event::Changed { .. }, .. })) = heard {
            return;
        }
    }
}

async fn heard(seated: &mut Seated) -> Event {
    loop {
        let down = next(seated).await.expect("the conference is up");
        if !matches!(down.event, Event::Changed { .. }) {
            assert_eq!((down.at, &down.origin), (NOW, &Node::Here));
            return down.event;
        }
    }
}

#[tokio::test]
async fn a_member_who_joins_speaks_and_leaves_is_heard_doing_so_by_another() {
    let chatd = chatd(BOTH).await;
    let mut w1aw = seated(&chatd, "W1AW").await;
    hears_everything(&mut w1aw, "Hiram").await;
    let mut kz2x = seated(&chatd, "KZ2X").await;
    let dan = member(&kz2x, "KZ2X", "Dan");
    let members = kz2x.join(&general(), &named("Dan")).await.unwrap();
    assert_eq!(members, [dan.clone(), member(&w1aw, "W1AW", "Hiram")]);
    kz2x.say(&general(), Kind::Line, "hi".into(), None).await.unwrap();
    kz2x.leave(&general()).await.unwrap();

    let said = Event::Said {
        topic: general(),
        from: dan.clone(),
        kind: Kind::Line,
        text: "hi".into(),
        to: None,
    };
    assert_eq!(
        [heard(&mut w1aw).await, heard(&mut w1aw).await, heard(&mut w1aw).await],
        [
            Event::Arrived { topic: general(), member: dan.clone() },
            said.clone(),
            Event::Departed { topic: general(), member: dan },
        ]
    );
    let history = chatd.served.client.history(&general()).await.unwrap();
    assert_eq!(history.into_iter().map(|down| down.event).collect::<Vec<_>>(), [said]);
}

#[tokio::test]
async fn a_line_a_name_and_a_topic_reach_another_session_octet_for_octet() {
    let chatd = chatd(BOTH).await;
    let french = Topic::Chat(Room::new(b"Fran\xE7ais"));
    let mut w1aw = seated(&chatd, "W1AW").await;
    hears_everything(&mut w1aw, "Hiram").await;
    w1aw.join(&french, &named("Hiram")).await.unwrap();
    let mut kz2x = seated(&chatd, "KZ2X").await;
    let andre = Attributes {
        name: b"Andr\xE9".into(),
        qth: b"Li\xE8ge".into(),
        personal: b"\xE0 bient\xF4t".into(),
    };
    kz2x.join(&french, &andre).await.unwrap();
    kz2x.say(&french, Kind::Line, b"Tr\xE8s bien".into(), None).await.unwrap();
    kz2x.set_topic(&french, b"\xC0 table".into()).await.unwrap();

    let from = Member { callsign: "KZ2X".into(), node: Node::Seat(kz2x.seat()), attributes: andre };
    let said = Event::Said {
        topic: french.clone(),
        from: from.clone(),
        kind: Kind::Line,
        text: b"Tr\xE8s bien".into(),
        to: None,
    };
    let set = Event::TopicSet { topic: french.clone(), by: from, text: b"\xC0 table".into() };
    let mut heard_in_french = Vec::new();
    while heard_in_french.len() < 2 {
        let event = heard(&mut w1aw).await;
        if matches!(event, Event::Said { .. } | Event::TopicSet { .. }) {
            heard_in_french.push(event);
        }
    }
    assert_eq!(heard_in_french, [said.clone(), set]);
    let history = chatd.served.client.history(&french).await.unwrap();
    assert_eq!(history.into_iter().map(|down| down.event).collect::<Vec<_>>(), [said]);
}

#[tokio::test]
async fn a_station_socket_joins_and_speaks_as_its_sessions_caller() {
    let chatd = chatd("chat {\n}\n").await;
    let mut kz2x = seated(&chatd, "KZ2X").await;
    let attributes = named("W1AW");
    let members = kz2x.join(&general(), &attributes).await.unwrap();
    let kz2x_named_w1aw = member(&kz2x, "KZ2X", "W1AW");
    assert_eq!(members, std::slice::from_ref(&kz2x_named_w1aw));
    let said = loop {
        kz2x.say(&general(), Kind::Line, "hi".into(), None).await.unwrap();
        let heard = tokio::time::timeout(PROBE, kz2x.next()).await;
        if let Ok(Some(down)) = heard
            && matches!(down.event, Event::Said { .. })
        {
            break down;
        }
    };
    assert_eq!(
        (said.at, said.origin, said.event),
        (
            NOW,
            Node::Here,
            Event::Said {
                topic: general(),
                from: kz2x_named_w1aw,
                kind: Kind::Line,
                text: "hi".into(),
                to: None
            }
        )
    );
}

#[tokio::test]
async fn a_member_whose_seat_is_dropped_has_left() {
    let chatd = chatd(BOTH).await;
    let mut w1aw = seated(&chatd, "W1AW").await;
    hears_everything(&mut w1aw, "Hiram").await;
    let mut kz2x = seated(&chatd, "KZ2X").await;
    kz2x.join(&general(), &named("Dan")).await.unwrap();
    let dan = member(&kz2x, "KZ2X", "Dan");
    drop(kz2x);
    assert_eq!(
        [heard(&mut w1aw).await, heard(&mut w1aw).await],
        [
            Event::Arrived { topic: general(), member: dan.clone() },
            Event::Departed { topic: general(), member: dan },
        ]
    );
}

#[tokio::test]
async fn a_member_is_told_when_the_conference_closes() {
    let chatd = chatd(BOTH).await;
    let mut w1aw = seated(&chatd, "W1AW").await;
    chatd.served.cancel.cancel();
    assert_eq!(next(&mut w1aw).await, None);
}

#[tokio::test]
async fn a_post_is_kept_and_its_poster_is_one_of_the_users() {
    let chatd = chatd(BOTH).await;
    let client = &chatd.served.client;
    client.post(&id("K9WEB"), &general(), "hello".into()).await.unwrap();
    let history = client.history(&general()).await.unwrap();
    let [Down { event: Event::Said { from, text, .. }, .. }] = history.as_slice() else {
        panic!("one line: {history:?}")
    };
    assert_eq!((from.callsign.as_bstr(), text.as_bstr()), ("K9WEB".into(), "hello".into()));
    let k9web = User {
        id: id("K9WEB"),
        name: "K9WEB".into(),
        qth: BString::default(),
        node: id("N7LEM"),
        topic: Room::default(),
        via: Via::Local,
    };
    assert_eq!(client.users().await.unwrap(), [k9web]);
}

#[tokio::test]
async fn the_links_are_listed_and_a_station_is_a_partner_of_the_conference_that_links_to_it() {
    let chatd = chatd(BOTH).await;
    let client = &chatd.served.client;
    let links = client.links().await.unwrap();
    let [ChatLink { id: linked, alias: None, life }] = links.as_slice() else {
        panic!("one link: {links:?}")
    };
    assert_eq!(*linked, id("VK2DOT"));
    assert!(matches!(life, Life::Connecting | Life::Idle), "{life:?}");
    let mut partners = Vec::new();
    for conference in [Conference::Chat, Conference::Convers] {
        for caller in ["VK2DOT", "VK2DOT-1"] {
            partners.push(client.is_partner(&id(caller), conference).await.unwrap());
        }
    }
    assert_eq!(partners, [true, false, false, true]);
}

fn refusal<T>(answer: Result<T, Error>) -> (Code, String) {
    match answer {
        Err(Error::Status(status)) => (status.code(), status.message().to_owned()),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("not refused"),
    }
}

#[tokio::test]
async fn a_conference_the_station_does_not_run_is_refused_by_name() {
    let chatd = chatd("chat {\n}\n").await;
    let client = &chatd.served.client;
    let no_convers = (Code::Unavailable, "this station runs no Convers conference".to_owned());
    assert_eq!(refusal(client.sit(&id("KZ2X"), Conference::Convers).await), no_convers);
    assert_eq!(refusal(client.topics(Conference::Convers).await), no_convers);
}

fn raw(chatd: &Chatd) -> ConferencesClient<Channel> {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let incoming = tokio_stream::once(Ok::<_, std::io::Error>(ours)).chain(tokio_stream::pending());
    let router = crate::router(chatd.served.conferences.clone());
    tokio::spawn(router.serve_with_incoming(incoming));
    ConferencesClient::new(urf::dial::over(theirs))
}

fn why<T>(answer: Result<Response<T>, Status>) -> (Code, String) {
    let refused = answer.err().expect("refused");
    (refused.code(), refused.message().to_owned())
}

#[tokio::test]
async fn a_malformed_request_is_refused_with_its_reason() {
    let chatd = chatd(BOTH).await;
    let mut client = raw(&chatd);
    let invalid = |why: &str| (Code::InvalidArgument, why.to_owned());
    let unset = invalid("topic is unset");
    let room = Some(v1::Topic::from(&general()));

    let caller = "not a station".to_owned();
    let conference = v1::Conference::Chat.into();
    let (code, reason) =
        why(client.sit(v1::SitRequest { caller: caller.clone(), conference }).await);
    assert_eq!(code, Code::InvalidArgument);
    assert!(reason.starts_with("caller \"not a station\": "), "{reason}");
    let sit = v1::SitRequest { caller: "KZ2X".into(), conference: 0 };
    assert_eq!(why(client.sit(sit).await), invalid("a malformed conference"));

    let join = v1::JoinRequest { seat: 1, topic: None, attributes: None };
    assert_eq!(why(client.join(join).await), unset);
    let blank = v1::Topic { conference: Some(v1::topic::Conference::Chat(" ".into())) };
    let join = v1::JoinRequest { seat: 1, topic: Some(blank), attributes: None };
    assert_eq!(why(client.join(join).await), invalid("a malformed chat room"));
    let join = v1::JoinRequest { seat: 0, topic: room.clone(), attributes: None };
    let nobody = (Code::FailedPrecondition, "not joined".to_owned());
    assert_eq!(why(client.join(join).await), nobody, "a seat nobody has");

    assert_eq!(why(client.leave(v1::LeaveRequest { seat: 1, topic: None }).await), unset);
    let say = v1::SayRequest { seat: 1, topic: room.clone(), kind: 0, text: "hi".into(), to: None };
    assert_eq!(why(client.say(say.clone()).await), invalid("a malformed kind"));
    let say = v1::SayRequest { topic: None, kind: v1::Kind::Line.into(), ..say };
    assert_eq!(why(client.say(say).await), unset);
    let update = v1::UpdateRequest { seat: 1, topic: None, attributes: None };
    assert_eq!(why(client.update(update).await), unset);
    let invite = v1::InviteRequest { seat: 1, to: "KZ2X".into(), topic: None };
    assert_eq!(why(client.invite(invite).await), unset);
    let set = v1::SetTopicRequest { seat: 1, topic: None, text: "ragchew".into() };
    assert_eq!(why(client.set_topic(set).await), unset);
    assert_eq!(why(client.members(v1::MembersRequest { topic: None }).await), unset);
    assert_eq!(why(client.history(v1::HistoryRequest { topic: None }).await), unset);
    let topics = v1::TopicsRequest { conference: 0 };
    assert_eq!(why(client.topics(topics).await), invalid("a malformed conference"));

    let post = v1::PostRequest { caller: caller.clone(), topic: room, text: "hi".into() };
    assert_eq!(why(client.post(post).await).0, Code::InvalidArgument);
    let post = v1::PostRequest { caller: "KZ2X".into(), topic: None, text: "hi".into() };
    assert_eq!(why(client.post(post).await), unset);
    let partner = v1::IsPartnerRequest { caller, conference };
    assert_eq!(why(client.is_partner(partner).await).0, Code::InvalidArgument);
    let partner = v1::IsPartnerRequest { caller: "KZ2X".into(), conference: 0 };
    assert_eq!(why(client.is_partner(partner).await), invalid("a malformed conference"));
}
