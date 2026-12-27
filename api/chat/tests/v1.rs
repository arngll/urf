// SPDX-License-Identifier: ISC

use chat_api::v1;
use prost::Message;

fn round_trip<M: Message + Default + PartialEq + std::fmt::Debug>(message: &M) {
    let decoded = M::decode(message.encode_to_vec().as_slice()).unwrap();
    assert_eq!(&decoded, message);
}

fn room(name: &str) -> v1::Topic {
    v1::Topic { conference: Some(v1::topic::Conference::Chat(name.into())) }
}

fn member() -> v1::Member {
    v1::Member {
        callsign: "KZ2X".into(),
        node: Some(v1::Node { node: Some(v1::node::Node::Remote("N7LEM".into())) }),
        attributes: Some(v1::Attributes {
            name: "Dan".into(),
            qth: "Westchester".into(),
            personal: "hi".into(),
        }),
    }
}

#[test]
fn a_caller_sits_at_one_conference_and_is_answered_with_a_seat() {
    let sit = v1::SitRequest { caller: "KZ2X".into(), conference: v1::Conference::Convers.into() };
    assert_eq!(sit.encode_to_vec(), [0x0a, 4, b'K', b'Z', b'2', b'X', 0x10, 2]);
    round_trip(&sit);
    assert_eq!(v1::Seated { seat: 7 }.encode_to_vec(), [0x08, 7]);
}

#[test]
fn a_chat_topic_is_a_room_and_a_convers_topic_is_a_channel_number() {
    assert_eq!(room("hf").encode_to_vec(), [0x0a, 2, b'h', b'f']);
    let channel = v1::Topic { conference: Some(v1::topic::Conference::Convers(32)) };
    assert_eq!(channel.encode_to_vec(), [0x10, 32]);
}

#[test]
fn what_a_member_says_and_is_called_need_not_be_utf_8() {
    let said = v1::Said {
        topic: Some(v1::Topic {
            conference: Some(v1::topic::Conference::Chat(b"Fran\xE7ais".to_vec())),
        }),
        from: Some(v1::Member {
            callsign: b"Andr\xE9".to_vec(),
            node: None,
            attributes: Some(v1::Attributes {
                name: b"Andr\xE9".to_vec(),
                qth: b"Li\xE8ge".to_vec(),
                personal: b"\xE0 bient\xF4t".to_vec(),
            }),
        }),
        kind: v1::Kind::Line.into(),
        text: b"Tr\xE8s bien".to_vec(),
        to: Some(b"Ren\xE9".to_vec()),
    };
    round_trip(&said);
}

#[test]
fn every_conference_request_and_reply_round_trips() {
    let attributes = member().attributes;
    round_trip(&v1::EndpointRequest {});
    round_trip(&v1::EndpointReply { address: "ipc:///var/lib/urf/conferences.sock".into() });
    round_trip(&v1::JoinRequest {
        seat: 7,
        topic: Some(room("hf")),
        attributes: attributes.clone(),
    });
    round_trip(&v1::LeaveRequest { seat: 7, topic: Some(room("hf")) });
    round_trip(&v1::SayRequest {
        seat: 7,
        topic: Some(room("hf")),
        kind: v1::Kind::Action.into(),
        text: "waves".into(),
        to: Some("N7LEM".into()),
    });
    round_trip(&v1::UpdateRequest { seat: 7, topic: Some(room("hf")), attributes });
    round_trip(&v1::RenameRequest { seat: 7, name: "dan".into() });
    round_trip(&v1::InviteRequest { seat: 7, to: "N7LEM".into(), topic: Some(room("hf")) });
    round_trip(&v1::SetTopicRequest { seat: 7, topic: Some(room("hf")), text: "ragchew".into() });
    round_trip(&v1::MembersRequest { topic: Some(room("hf")) });
    round_trip(&v1::HistoryRequest { topic: Some(room("hf")) });
    round_trip(&v1::HistoryReply { said: Vec::new() });
    round_trip(&v1::TopicsRequest { conference: v1::Conference::Chat.into() });
    round_trip(&v1::Done {});
    round_trip(&v1::NodesRequest {});
    round_trip(&v1::NodeList {
        nodes: vec![v1::KnownNode {
            id: "N7LEM".into(),
            alias: "LEM".into(),
            version: Some("unode-0.1.0".into()),
            local: true,
        }],
    });
    round_trip(&v1::LinksRequest {});
    round_trip(&v1::LinkList {
        links: vec![v1::ChatLink {
            id: "VK2DOT".into(),
            alias: "RAZOR".into(),
            life: v1::Life::Linked.into(),
        }],
    });
    round_trip(&v1::RelinkRequest {});
    round_trip(&v1::UsersRequest {});
    round_trip(&v1::UserList {
        users: vec![v1::User {
            id: "G4ABC".into(),
            name: "Bob".into(),
            qth: "UK".into(),
            node: "VK2DOT".into(),
            topic: "General".into(),
            link: Some(0),
        }],
    });
    round_trip(&v1::PostRequest {
        caller: "K9WEB".into(),
        topic: Some(room("hf")),
        text: "hello".into(),
    });
    let partner =
        v1::IsPartnerRequest { caller: "VK2DOT".into(), conference: v1::Conference::Chat.into() };
    round_trip(&partner);
    round_trip(&v1::IsPartnerReply { partner: true });
    let joined = v1::Joined { topic: Some(room("hf")), members: vec![member(), member()] };
    round_trip(&joined);
    round_trip(&v1::TopicList { conference: v1::Conference::Chat.into(), topics: vec![joined] });
}

#[test]
fn a_member_here_is_known_by_their_seat() {
    let node = v1::Node { node: Some(v1::node::Node::Seat(7)) };
    assert_eq!(node.encode_to_vec(), [0x18, 7]);
    round_trip(&node);
}

#[test]
fn every_event_published_carries_its_time_origin_and_sequence() {
    use v1::down::Message as M;
    for message in [
        M::Arrived(v1::Arrived { topic: Some(room("hf")), member: Some(member()) }),
        M::Departed(v1::Departed { topic: Some(room("hf")), member: Some(member()) }),
        M::Said(v1::Said {
            topic: Some(room("hf")),
            from: Some(member()),
            kind: v1::Kind::Notice.into(),
            text: "topic changed".into(),
            to: None,
        }),
        M::Changed(v1::Changed { topic: Some(room("hf")), member: Some(member()) }),
        M::Invited(v1::Invited {
            topic: Some(room("hf")),
            from: Some(member()),
            to: "N7LEM".into(),
        }),
        M::TopicSet(v1::TopicSet {
            topic: Some(room("hf")),
            by: Some(member()),
            text: "ragchew".into(),
        }),
    ] {
        round_trip(&v1::Down {
            at: Some(prost_types::Timestamp { seconds: 1_760_000_000, nanos: 5 }),
            origin: Some(v1::Node { node: Some(v1::node::Node::Here(v1::Here {})) }),
            sequence: 41,
            message: Some(message),
        });
    }
}

#[test]
fn the_service_is_named_in_its_package() {
    assert_eq!(v1::conferences_server::SERVICE_NAME, "chat.v1.Conferences");
}
