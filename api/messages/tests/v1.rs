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
        readable: Some(CREATED),
        done: true,
    });
}

#[test]
fn a_message_is_listed_under_a_place_and_may_have_several() {
    let sent = v1::Place { area: "/N7LEM/SENT".into(), number: 12 };
    round_trip(&v1::Entry {
        place: Some(sent.clone()),
        header: Some(v1::Header { id: 7, ..Default::default() }),
    });
    round_trip(&v1::ListPlacesRequest { id: 7 });
    round_trip(&v1::ListPlacesReply {
        places: vec![v1::Place { area: "/K1ABC".into(), number: 7 }, sent],
    });
}

#[test]
fn a_mark_is_one_of_the_things_that_can_be_marked() {
    use v1::mark_request::Mark;
    use v1::message_reference::Reference;
    let mark = |mark| {
        let message = Some(v1::MessageReference { reference: Some(Reference::Id(5)) });
        v1::MarkRequest { message, mark: Some(mark), requester: None }.encode_to_vec()
    };
    assert_eq!(mark(Mark::Killed(true)), [0x0a, 2, 0x08, 5, 0x10, 1]);
    assert_eq!(mark(Mark::Killed(false)), [0x0a, 2, 0x08, 5, 0x10, 0]);
    assert_eq!(mark(Mark::Held(true)), [0x0a, 2, 0x08, 5, 0x18, 1]);
    assert_eq!(mark(Mark::Read(v1::ReadMark { at: None })), [0x0a, 2, 0x08, 5, 0x22, 0]);
}

fn kz2x() -> v1::Requester {
    v1::Requester { requester: Some(v1::requester::Requester::User("KZ2X".into())) }
}

#[test]
fn a_request_about_a_message_says_which_and_who_it_is_for() {
    use v1::message_reference::Reference;
    use v1::requester::Requester;
    let seventh = v1::Place { area: "/KZ2X".into(), number: 7 };
    let message = v1::MessageReference { reference: Some(Reference::Place(seventh)) };
    for requester in [
        Requester::User("KZ2X".into()),
        Requester::Sysop("KZ2X".into()),
        Requester::Anonymous(v1::Anonymous {}),
        Requester::Station(v1::Station {}),
        Requester::Handler("KZ2X".into()),
    ] {
        round_trip(&v1::MarkRequest {
            message: Some(message.clone()),
            mark: Some(v1::mark_request::Mark::Killed(true)),
            requester: Some(v1::Requester { requester: Some(requester) }),
        });
    }
    let numbers =
        v1::NumbersInArea { area: "/KZ2X".into(), spans: vec![v1::Span { first: 1, last: 7 }] };
    round_trip(&v1::FindPlacesRequest { numbers: Some(numbers), requester: Some(kz2x()) });
}

#[test]
fn the_requests_that_mark_a_message_shown_and_sent_keep_every_field() {
    round_trip(&v1::MarkShownRequest {
        place: Some(v1::Place { area: "/KZ2X".into(), number: 7 }),
        at: Some(CREATED),
        requester: Some(kz2x()),
    });
}

#[test]
fn a_selection_nests() {
    use v1::selection::Selection;
    let of = |selection| Box::new(v1::Selection { selection: Some(selection) });
    let mine_or_new_or_todo = Selection::Or(Box::new(v1::Pair {
        left: Some(of(Selection::Mine(v1::Mine {}))),
        right: Some(of(Selection::Or(Box::new(v1::Pair {
            left: Some(of(Selection::New(v1::New {}))),
            right: Some(of(Selection::Sequence("todo".into()))),
        })))),
    }));
    round_trip(&v1::ListRequest {
        which: Some(v1::list_request::Which::Selected(v1::Selected {
            selection: Some(*of(Selection::Last(Box::new(v1::Last {
                count: 5,
                of: Some(of(mine_or_new_or_todo)),
            })))),
            scope: Some(v1::Scope { requester: Some(kz2x()), killed: false }),
        })),
    });
}

#[test]
fn the_requests_about_a_users_sequences_keep_every_field() {
    round_trip(&v1::MarkSequenceRequest {
        name: "todo".into(),
        selected: Some(v1::Selected {
            selection: Some(v1::Selection {
                selection: Some(v1::selection::Selection::Numbered(v1::Numbered {
                    areas: vec![v1::NumbersInArea {
                        area: "/WX".into(),
                        spans: vec![v1::Span { first: 3, last: 3 }, v1::Span { first: 5, last: 9 }],
                    }],
                })),
            }),
            scope: Some(v1::Scope { requester: Some(kz2x()), killed: true }),
        }),
        mark: v1::SequenceMark::Delete.into(),
    });
    round_trip(&v1::MarkSequenceReply { changed: 2 });
    round_trip(&v1::ListSequencesRequest { operator: "KZ2X".into() });
    round_trip(&v1::ListSequencesReply {
        sequences: vec![v1::Sequence { area: "/WX".into(), name: "todo".into(), members: 2 }],
    });
    round_trip(&v1::ListCategoriesRequest { operator: Some("KZ2X".into()) });
    round_trip(&v1::ListCategoriesReply {
        categories: vec![v1::Category { name: "WX".into(), count: 3, new: 2, low: 1, high: 7 }],
    });
}

#[test]
fn the_requests_about_the_areas_a_user_makes_and_what_is_filed_in_them_keep_every_field() {
    let saved = || b"/KZ2X/SAVED".to_vec();
    let place = |area: &str, number| v1::Place { area: area.into(), number };
    let requester = Some(kz2x());
    round_trip(&v1::MakeAreaRequest { area: saved(), requester: requester.clone() });
    round_trip(&v1::RemoveAreaRequest { area: saved(), requester: requester.clone() });
    round_trip(&v1::ListMadeAreasRequest { callsign: "KZ2X".into(), requester: requester.clone() });
    round_trip(&v1::ListMadeAreasReply {
        areas: vec![v1::AreaCounts { area: saved(), count: 3, new: 2 }],
    });
    round_trip(&v1::ListAreaRequest { area: saved(), requester: requester.clone() });
    round_trip(&v1::ListAreaReply {
        next_number: 9,
        entries: vec![v1::Entry { place: Some(place("/KZ2X/SAVED", 7)), header: None }],
    });
    let places = vec![place("/WX", 4), place("/KZ2X", 7)];
    round_trip(&v1::FileRequest {
        places: places.clone(),
        into: saved(),
        requester: requester.clone(),
    });
    round_trip(&v1::FileReply { places: vec![place("/KZ2X/SAVED", 1), place("/KZ2X/SAVED", 2)] });
    round_trip(&v1::MoveRequest {
        places: places.clone(),
        into: saved(),
        requester: requester.clone(),
    });
    round_trip(&v1::MoveReply { places: vec![place("/KZ2X/SAVED", 1)] });
    round_trip(&v1::UnfileRequest { places, requester: requester.clone() });
    round_trip(&v1::DiscardRequest { area: saved(), ids: vec![1, 9], requester });
}

fn a_delivery() -> v1::Delivery {
    v1::Delivery {
        r#type: v1::MessageType::Personal.into(),
        from: "KZ2X".into(),
        dst: Some(to_vk2dot()),
        bid: None,
        subject: "Lunch".into(),
        body: vec![b'h', 0xe9],
        attachments: vec![v1::NewAttachment {
            name: "map.gif".into(),
            content_type: "image/gif".into(),
            data: vec![0, 0xff],
        }],
    }
}

fn a_proposal() -> v1::ProposedMessage {
    v1::ProposedMessage {
        format: v1::ProposalFormat::Binary.into(),
        r#type: v1::MessageType::Bulletin.into(),
        from: "KZ2X".into(),
        to: "WX".into(),
        at: "WW".into(),
        bid: "8_KZ2X".into(),
        size: 9,
    }
}

#[test]
fn a_question_about_an_address_and_its_answer_round_trip() {
    use v1::address_reply::Answer;
    let dst = || a_delivery().dst;
    round_trip(&v1::AddressRequest {
        caller: v1::Caller::Unproved.into(),
        r#type: v1::MessageType::Personal.into(),
        dst: dst(),
    });
    let unsent = v1::Unsent { why: Some(v1::unsent::Why::NotProved(v1::NotProved {})) };
    for answer in [
        Answer::Addressed(v1::Addressed { dst: dst(), home: None }),
        Answer::Addressed(v1::Addressed {
            dst: dst(),
            home: Some(v1::HomeSource::WhitePages.into()),
        }),
        Answer::Unsent(unsent),
    ] {
        round_trip(&v1::AddressReply { answer: Some(answer) });
    }
}

#[test]
fn a_message_submitted_or_received_is_answered_with_what_became_of_it() {
    use v1::unsent::Why;
    use v1::verdict::Verdict;
    let unsent = |why| Verdict::Unsent(v1::Unsent { why: Some(why) });
    round_trip(&v1::SubmitRequest {
        delivery: Some(a_delivery()),
        caller: v1::Caller::Proved.into(),
    });
    round_trip(&v1::ReceiveRequest {
        delivery: Some(a_delivery()),
        caller: v1::Caller::OverTheAir.into(),
    });
    round_trip(&v1::ReceiveFromInternetRequest { delivery: Some(a_delivery()) });
    for verdict in [
        Verdict::Stored(3),
        Verdict::Held(3),
        Verdict::Filtered(v1::Filtered {}),
        Verdict::DuplicateBid("1_KZ2X".into()),
        unsent(Why::NoGateway(v1::NoGateway {})),
        unsent(Why::NotACallsign("K1ABC-7".into())),
        unsent(Why::NoArea("SENT".into())),
        unsent(Why::NotProved(v1::NotProved {})),
        unsent(Why::Unanswered(v1::Unanswered {})),
    ] {
        let verdict = Some(v1::Verdict { verdict: Some(verdict) });
        round_trip(&v1::SubmitReply { verdict: verdict.clone() });
        round_trip(&v1::ReceiveReply { verdict });
    }
}

#[test]
fn proposals_and_what_is_decided_of_each_round_trip() {
    use v1::decision::Decision;
    use v1::proposal::Proposal;
    let encapsulated = v1::Encapsulated { bid: "8_KZ2X".into(), size: 9, compressed_size: 5 };
    let proposals = [Proposal::Message(a_proposal()), Proposal::Encapsulated(encapsulated)]
        .map(|proposal| v1::Proposal { proposal: Some(proposal) });
    round_trip(&v1::DecideRequest {
        proposals: proposals.into(),
        caller: v1::Caller::Unproved.into(),
    });
    let decisions = [
        Decision::Accept(v1::Accept {}),
        Decision::KnownBid(v1::KnownBid {}),
        Decision::Filtered(v1::Filtered {}),
        Decision::Defer(v1::Defer {}),
    ]
    .map(|decision| v1::Decision { decision: Some(decision) });
    round_trip(&v1::DecideReply { decisions: decisions.into() });
}

#[test]
fn what_a_session_sends_and_how_it_ended_round_trip() {
    use v1::end_session_request::Outcome;
    let partner = || "W1AW-1".to_owned();
    round_trip(&v1::ListOutgoingRequest { partner: partner() });
    round_trip(&v1::OutgoingMessage {
        id: 7,
        proposal: Some(a_proposal()),
        body: vec![b'h', 0xe9],
        created: Some(CREATED),
        subject: "Rain".into(),
        attachments: vec![v1::NewAttachment {
            name: "map.gif".into(),
            content_type: "image/gif".into(),
            data: vec![0, 0xff],
        }],
    });
    round_trip(&v1::ConfirmSentRequest { id: 7, partner: partner() });
    round_trip(&v1::NoteReachedRequest { partner: partner() });
    let round_trip_time = Some(prost_types::Duration { seconds: 3, nanos: 0 });
    for outcome in [
        Outcome::Delivered(v1::DeliveredOutcome { round_trip: round_trip_time, bytes: 40 }),
        Outcome::Failed(v1::FailedOutcome { round_trip: round_trip_time }),
    ] {
        round_trip(&v1::EndSessionRequest {
            partner: partner(),
            ids: vec![7, 8],
            outcome: Some(outcome),
        });
    }
}

#[test]
fn what_is_asked_and_told_of_the_partners_and_their_queues_round_trips() {
    use v1::forward_now_reply::Outcome as Called;
    use v1::queue_for_reply::Outcome;
    let partner = || "W1AW-1".to_owned();
    round_trip(&v1::RoutePendingReply { routed: 4 });
    round_trip(&v1::RerouteReply { routed: 5 });
    round_trip(&v1::RunHousekeepingReply {
        expiry: Some(v1::run_housekeeping_reply::Expiry::Expired(v1::Expired {
            messages: 1,
            non_delivery_reports: 2,
        })),
        removal: Some(v1::run_housekeeping_reply::Removal::Removed(v1::Removed {
            messages: 3,
            bids: 4,
        })),
    });
    round_trip(&v1::RunHousekeepingReply {
        expiry: Some(v1::run_housekeeping_reply::Expiry::NotExpired("disk full".to_owned())),
        removal: Some(v1::run_housekeeping_reply::Removal::NotRemoved("disk full".to_owned())),
    });
    let listed = v1::Partner { partner: partner(), queued: 2 };
    round_trip(&v1::ListPartnersReply { partners: vec![listed.clone()] });
    round_trip(&v1::GetPartnerRequest { partner: partner() });
    round_trip(&v1::GetPartnerReply { partner: Some(listed) });
    round_trip(&v1::GetOfferRequest { partner: partner() });
    round_trip(&v1::GetOfferReply {
        offer: Some(v1::Offer {
            sid: Some(v1::SidFlags {
                blocked: true,
                hierarchical: false,
                compressed: true,
                b1: false,
                b2: true,
                didadit: false,
            }),
            open_for: Some(prost_types::Duration { seconds: 120, nanos: 0 }),
            max_block_size: 10_000,
        }),
    });
    round_trip(&v1::QueueForRequest { partner: partner(), ids: vec![1, 9] });
    let queued = [(1, v1::QueuedOutcome::Queued), (9, v1::QueuedOutcome::NotFound)]
        .map(|(id, outcome)| v1::QueuedMessage { id, outcome: outcome.into() });
    for outcome in [
        Outcome::NotAPartner(v1::NotAPartner {}),
        Outcome::Queued(v1::QueuedMessages { messages: queued.into() }),
    ] {
        round_trip(&v1::QueueForReply { outcome: Some(outcome) });
    }
    round_trip(&v1::ForwardNowRequest { partner: partner() });
    for outcome in [
        Called::Started(v1::CallStarted {}),
        Called::AlreadyForwarding(v1::AlreadyForwarding {}),
        Called::NotAPartner(v1::NotAPartner {}),
        Called::Failed(v1::CallFailed { why: "cannot run rfmsgsfwd".to_owned() }),
    ] {
        round_trip(&v1::ForwardNowReply { outcome: Some(outcome) });
    }
    round_trip(&v1::RunQueueRequest { partner: partner() });
}

#[test]
fn the_services_are_named_in_their_package() {
    assert_eq!(v1::messages_server::SERVICE_NAME, "messages.v1.Messages");
    assert_eq!(v1::queue_server::SERVICE_NAME, "messages.v1.Queue");
    assert_eq!(v1::forward_server::SERVICE_NAME, "messages.v1.Forward");
    assert_eq!(v1::history_server::SERVICE_NAME, "messages.v1.History");
}
