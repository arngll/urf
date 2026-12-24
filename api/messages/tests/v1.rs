// SPDX-License-Identifier: ISC

use messages_api::v1;
use prost::Message;

fn round_trip<M: Message + Default + PartialEq + std::fmt::Debug>(message: &M) {
    let decoded = M::decode(message.encode_to_vec().as_slice()).unwrap();
    assert_eq!(&decoded, message);
}

const CREATED: prost_types::Timestamp = prost_types::Timestamp { seconds: 1_760_000_000, nanos: 5 };

fn to_vk2dot() -> v1::Destination {
    v1::Destination {
        destination: Some(v1::destination::Destination::Station(v1::StationDestination {
            to: "VK2DOT".into(),
            at: "N7LEM".into(),
        })),
    }
}

#[test]
fn a_new_message_goes_with_its_body_and_its_attachments() {
    round_trip(&v1::CreateRequest {
        r#type: v1::MessageType::Personal.into(),
        from: "KZ2X".into(),
        dst: Some(to_vk2dot()),
        bid: Some("1_N7LEM".into()),
        subject: "Lunch".into(),
        created: Some(CREATED),
        held: true,
        body: "noon?\n".into(),
        attachments: vec![v1::NewAttachment {
            name: "map.gif".into(),
            content_type: "image/gif".into(),
            data: vec![0, 0xff],
        }],
    });
}

#[test]
fn a_header_has_all_that_the_store_knows_of_a_message_but_its_text() {
    round_trip(&v1::Header {
        id: 7,
        r#type: v1::MessageType::Bulletin.into(),
        from: "SMTP:dan@example.net".into(),
        dst: Some(v1::Destination {
            destination: Some(v1::destination::Destination::Email("ann@example.org".into())),
        }),
        bid: "7_N7LEM".into(),
        subject: "Lunch".into(),
        body_length: 6,
        created: Some(CREATED),
        read: Some(CREATED),
        forwarded: Some(CREATED),
        attachments: vec![v1::AttachmentDescriptor {
            name: "map.gif".into(),
            content_type: "image/gif".into(),
            size: 2,
        }],
        killed: true,
        held: true,
        delivered: true,
    });
}

#[test]
fn a_mark_is_one_of_the_things_that_can_be_marked() {
    use v1::mark_request::Mark;
    let mark = |mark| v1::MarkRequest { id: 5, mark: Some(mark) }.encode_to_vec();
    assert_eq!(mark(Mark::Killed(true)), [0x08, 5, 0x10, 1]);
    assert_eq!(mark(Mark::Killed(false)), [0x08, 5, 0x10, 0]);
    assert_eq!(mark(Mark::Held(true)), [0x08, 5, 0x18, 1]);
    assert_eq!(mark(Mark::Read(v1::ReadMark { at: None })), [0x08, 5, 0x22, 0]);
    assert_eq!(mark(Mark::Delivered(v1::Delivered {})), [0x08, 5, 0x2a, 0]);
}

#[test]
fn a_selection_nests() {
    use v1::selection::Selection;
    let of = |selection| Box::new(v1::Selection { selection: Some(selection) });
    let mine_or_new = Selection::Or(Box::new(v1::Pair {
        left: Some(of(Selection::Mine(v1::Mine {}))),
        right: Some(of(Selection::New(v1::New {}))),
    }));
    round_trip(&v1::ListRequest {
        which: Some(v1::list_request::Which::Selected(Box::new(v1::Selected {
            selection: Some(of(Selection::Last(Box::new(v1::Last {
                count: 5,
                of: Some(of(mine_or_new)),
            })))),
            scope: Some(v1::Scope {
                operator: "KZ2X".into(),
                sysop: false,
                last_listed: 3,
                now: Some(CREATED),
                killed: false,
            }),
        }))),
    });
}

#[test]
fn the_services_are_named_in_their_package() {
    assert_eq!(v1::messages_server::SERVICE_NAME, "messages.v1.Messages");
    assert_eq!(v1::queue_server::SERVICE_NAME, "messages.v1.Queue");
    assert_eq!(v1::history_server::SERVICE_NAME, "messages.v1.History");
}
