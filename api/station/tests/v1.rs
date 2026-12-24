// SPDX-License-Identifier: ISC

use prost::Message;
use station_api::v1;

fn round_trip<M: Message + Default + PartialEq + std::fmt::Debug>(message: &M) {
    let decoded = M::decode(message.encode_to_vec().as_slice()).unwrap();
    assert_eq!(&decoded, message);
}

fn kz2x() -> v1::Address {
    v1::Address { callsign: "KZ2X".into(), ssid: 7 }
}

#[test]
fn a_set_names_the_output_offset_and_is_answered_with_the_input_offset() {
    let set = v1::SetModeRequest { mode: v1::Mode::Raw.into(), output: 300 };
    assert_eq!(set.encode_to_vec(), [0x08, 2, 0x10, 0xac, 0x02]);
    assert_eq!(v1::Applied { input: 5 }.encode_to_vec(), [0x08, 5]);
    round_trip(&set);
    round_trip(&v1::SetEchoRequest { echo: v1::Echo::None.into(), output: 1 });
    round_trip(&v1::SetCharsetRequest { charset: v1::Charset::Utf8.into(), output: 2 });
    round_trip(&v1::DrainRequest { output: 9 });
    round_trip(&v1::DrainReply {});
    round_trip(&v1::GetRequest {});
    round_trip(&v1::Terminal {
        mode: v1::Mode::Cooked.into(),
        echo: v1::Echo::Character.into(),
        line_ending: v1::LineEnding::Crlf.into(),
        charset: v1::Charset::Ascii.into(),
        input: 12,
        output: 34,
    });
}

#[test]
fn every_forward_request_and_reply_round_trips() {
    let remote = || Some(kz2x());
    round_trip(&v1::ReceiveMessageRequest {
        delivery: Some(v1::Delivery {
            r#type: v1::MessageType::Bulletin.into(),
            from: "KZ2X".into(),
            to: "ALL".into(),
            at: "WW".into(),
            bid: "1_KZ2X".into(),
            subject: "test".into(),
            body: b"body".to_vec(),
            attachments: vec![v1::Attachment {
                name: "a.txt".into(),
                content_type: "text/plain".into(),
                data: b"x".to_vec(),
            }],
        }),
    });
    round_trip(&v1::ReceiveMessageReply {
        outcome: Some(v1::receive_message_reply::Outcome::Stored(17)),
    });
    round_trip(&v1::ReceiveMessageReply {
        outcome: Some(v1::receive_message_reply::Outcome::Rejected(
            v1::receive_message_reply::Rejection::DuplicateBid.into(),
        )),
    });
    round_trip(&v1::DispositionsRequest {
        proposals: vec![
            v1::Proposal {
                proposal: Some(v1::proposal::Proposal::Message(v1::ProposedMessage {
                    format: v1::Format::Binary.into(),
                    r#type: v1::MessageType::Personal.into(),
                    from: "KZ2X".into(),
                    to: "N7LEM".into(),
                    at: "N7LEM".into(),
                    bid: "2_KZ2X".into(),
                    size: 1200,
                })),
            },
            v1::Proposal {
                proposal: Some(v1::proposal::Proposal::Encapsulated(v1::Encapsulated {
                    bid: "3_KZ2X".into(),
                    size: 100,
                    compressed_size: 80,
                })),
            },
        ],
    });
    use v1::disposition::Disposition as D;
    round_trip(&v1::DispositionsReply {
        dispositions: [
            D::Accept(v1::Accept {}),
            D::Reject(v1::Reject {}),
            D::Defer(v1::Defer {}),
            D::Restart(512),
        ]
        .into_iter()
        .map(|d| v1::Disposition { disposition: Some(d) })
        .collect(),
    });
    round_trip(&v1::PartnerRequest { remote: remote() });
    round_trip(&v1::ReachedReply {});
    round_trip(&v1::SessionEndedRequest {
        remote: remote(),
        destinations: vec!["WW".into()],
        rtt: Some(prost_types::Duration { seconds: 3, nanos: 0 }),
        outcome: Some(v1::session_ended_request::Outcome::Delivered(4096)),
    });
    round_trip(&v1::SessionEndedRequest {
        remote: remote(),
        destinations: Vec::new(),
        rtt: None,
        outcome: Some(v1::session_ended_request::Outcome::Failed(v1::Failed {})),
    });
    round_trip(&v1::SessionEndedReply {});
    round_trip(&v1::ForwardNowReply { called: v1::forward_now_reply::Called::Started.into() });
    round_trip(&v1::RoutePendingRequest {});
    round_trip(&v1::RoutePendingReply { routed: 2 });
    round_trip(&v1::RunHousekeepingRequest {});
    round_trip(&v1::RunHousekeepingReply {
        expired: 1,
        purged: 2,
        bids_removed: 3,
        old_logs_deleted: 4,
        non_delivery_reports: 5,
    });
    round_trip(&v1::PartnersRequest {});
    round_trip(&v1::PartnersReply { partners: vec![v1::Partner { remote: remote(), queued: 3 }] });
    round_trip(&v1::PartnerReply { partner: Some(v1::Partner { remote: remote(), queued: 0 }) });
    round_trip(&v1::TxQueueReply {
        entries: vec![v1::TxEntry {
            proposal: Some(v1::ProposedMessage {
                format: v1::Format::Ascii.into(),
                r#type: v1::MessageType::Traffic.into(),
                from: "KZ2X".into(),
                to: "NTSNY".into(),
                at: "NTSNY".into(),
                bid: "4_KZ2X".into(),
                size: 10,
            }),
            message: 4,
            body: b"0123456789".to_vec(),
            created: Some(prost_types::Timestamp { seconds: 1_760_000_000, nanos: 0 }),
            subject: "QTC".into(),
        }],
    });
    round_trip(&v1::ConfirmSentRequest { message: 4, remote: remote() });
    round_trip(&v1::ConfirmSentReply {});
    round_trip(&v1::QueueForRequest { remote: remote(), messages: vec![4, 5] });
    round_trip(&v1::QueueForReply {
        outcome: Some(v1::queue_for_reply::Outcome::Queued(v1::QueuedList {
            messages: vec![
                v1::Queued { message: 4, found: true },
                v1::Queued { message: 5, found: false },
            ],
        })),
    });
    round_trip(&v1::QueueForReply {
        outcome: Some(v1::queue_for_reply::Outcome::NotAPartner(v1::NotAPartner {})),
    });
    round_trip(&v1::RerouteRequest {});
    round_trip(&v1::RerouteReply { routed: 3 });
    round_trip(&v1::IsPartnerReply { partner: true });
    round_trip(&v1::OfferReply {
        offer: Some(v1::Offer {
            sid: Some(v1::SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                b1: true,
                b2: false,
                didadit: true,
            }),
            open_for: Some(prost_types::Duration { seconds: 120, nanos: 0 }),
        }),
    });
}

#[test]
fn a_lookup_names_a_service_and_is_answered_with_its_address() {
    let find = v1::FindRequest { service: v1::Service::Chatd.into() };
    assert_eq!(find.encode_to_vec(), [0x08, 3]);
    round_trip(&find);
    round_trip(&v1::FindReply { address: "unix:/run/urf/chatd.sock".into() });
}

#[test]
fn the_services_are_named_in_their_package() {
    assert_eq!(v1::lookup_server::SERVICE_NAME, "station.v1.Lookup");
    assert_eq!(v1::tty_server::SERVICE_NAME, "station.v1.Tty");
    assert_eq!(v1::forward_server::SERVICE_NAME, "station.v1.Forward");
}
