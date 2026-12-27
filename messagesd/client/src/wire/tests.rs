// SPDX-License-Identifier: ISC

use std::time::Duration;

use bstr::BString;
use jiff::Timestamp;
use messages_api::v1;
use proptest::prelude::*;
use prost::Message as _;
use tonic::Code;
use urf::station;
use urf_mail::Attachment;
use urf_mail::message::testing::{self, entry, name, selected};
use urf_mail::message::{self, Selection};

use super::*;
use crate::forward::{Called, Queued, Queuing, Unsendable};
use crate::fwd_history::{DestinationHistory, Outcome, PartnerStats};
use crate::message::AreaListing;
use crate::traffic::Refused;

fn moment() -> impl Strategy<Value = Timestamp> {
    (-60_000_000_000i64..250_000_000_000, 0i32..1_000_000_000)
        .prop_map(|(secs, nanos)| Timestamp::new(secs, nanos).unwrap())
}

fn kind() -> impl Strategy<Value = message::Type> {
    prop::sample::select(vec![
        message::Type::Personal,
        message::Type::Bulletin,
        message::Type::Traffic,
    ])
}

fn status() -> impl Strategy<Value = message::Status> {
    prop::sample::select(vec![
        message::Status::New,
        message::Status::Read,
        message::Status::Forwarded,
        message::Status::Killed,
        message::Status::Held,
        message::Status::Done,
    ])
}

fn email() -> impl Strategy<Value = urf_mail::email::Address> {
    "[a-z]{1,8}@[a-z]{1,8}\\.org".prop_map(|text| text.parse().unwrap())
}

fn destination() -> impl Strategy<Value = message::Destination> {
    prop_oneof![
        ("[A-Z0-9]{1,8}", prop::option::of("[A-Z0-9.#]{1,12}")).prop_map(|(to, at)| {
            message::Destination::Station {
                to: testing::recipient(&to),
                at: at.and_then(|at| message::At::new(&at)),
            }
        }),
        email().prop_map(message::Destination::Email),
    ]
}

fn originator() -> impl Strategy<Value = message::Originator> {
    prop_oneof![
        "[A-Z0-9]{1,8}".prop_map(|from| testing::originator(&from)),
        email().prop_map(message::Originator::Email),
    ]
}

fn bid() -> impl Strategy<Value = message::Bid> {
    "[!-~]{1,12}".prop_map(|text| message::Bid::new(&text).unwrap())
}

fn descriptor() -> impl Strategy<Value = message::Attachment> {
    (".{0,12}", ".{0,12}", 0usize..1 << 40).prop_map(|(name, content_type, size)| {
        message::Attachment { name: name.into(), content_type, size }
    })
}

fn headers() -> impl Strategy<Value = message::Header> {
    (
        (any::<u32>(), kind(), originator(), destination(), bid(), ".{0,40}", 0usize..1 << 40),
        (moment(), prop::array::uniform3(prop::option::of(moment()))),
        prop::collection::vec(descriptor(), 0..3),
        any::<[bool; 2]>(),
    )
        .prop_map(|(named, times, attachments, [killed, done])| {
            let (id, msg_type, from, dst, bid, subject, body_length) = named;
            let (created, [read_at, forwarded_at, readable_at]) = times;
            message::Header {
                id: message::Id(id),
                msg_type,
                from,
                dst,
                bid,
                subject: subject.into(),
                body_length,
                created,
                read_at,
                forwarded_at,
                attachments,
                killed,
                readable_at,
                done,
            }
        })
}

fn names() -> impl Strategy<Value = message::Name> {
    (area(), number()).prop_map(|(area, number)| message::Name { area, number })
}

fn number() -> impl Strategy<Value = message::Number> {
    (1u32..).prop_map(|n| message::Number::new(n).unwrap())
}

fn area() -> impl Strategy<Value = message::Area> {
    "(/[A-Z0-9]{1,8}){1,3}".prop_map(|name| name.parse().unwrap())
}

fn span() -> impl Strategy<Value = message::Span> {
    (number(), number()).prop_map(|(a, b)| message::Span::new(a.min(b), a.max(b)).unwrap())
}

fn numbered() -> impl Strategy<Value = message::Numbered> {
    (area(), prop::collection::vec(span(), 0..4))
        .prop_map(|(area, spans)| message::Numbered { area, spans })
}

fn leaf() -> impl Strategy<Value = Selection> {
    prop_oneof![
        Just(Selection::All),
        Just(Selection::New),
        "[a-m][a-z0-9]{0,8}".prop_map(|name| Selection::Sequence(name.parse().unwrap())),
        Just(Selection::Mine),
        prop::collection::vec(numbered(), 0..3).prop_map(Selection::Numbered),
        area().prop_map(Selection::Area),
        any::<u32>().prop_map(|id| Selection::Serial(message::Id(id))),
        "[A-Z0-9]{1,8}".prop_map(|call| Selection::From(testing::sender(&call))),
        "[A-Z0-9]{1,8}".prop_map(|call| Selection::To(testing::recipient(&call))),
        "[A-Z0-9.]{1,8}".prop_map(|bbs| Selection::At(message::At::new(&bbs).unwrap())),
        kind().prop_map(Selection::Kind),
        status().prop_map(Selection::Status),
        prop::option::of("[A-Z0-9]{1,8}")
            .prop_map(|to| Selection::Bulletins(to.map(|to| testing::recipient(&to)))),
        any::<u32>().prop_map(Selection::OlderThan),
        (-9999i16..=9999, 1i8..=12, 1i8..=28)
            .prop_map(|(year, month, day)| Selection::Since(jiff::civil::date(year, month, day))),
    ]
}

fn selections() -> impl Strategy<Value = Selection> {
    leaf().prop_recursive(5, 32, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Selection::And(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Selection::Or(Box::new(a), Box::new(b))),
            inner.clone().prop_map(|of| Selection::Not(Box::new(of))),
            inner.clone().prop_map(|of| Selection::Reversed(Box::new(of))),
            (0usize..1 << 40, inner).prop_map(|(n, of)| Selection::Last(n, Box::new(of))),
        ]
    })
}

fn partner() -> impl Strategy<Value = station::Id> {
    ("[KNW][0-9][A-Z]{1,3}", 0u8..16)
        .prop_map(|(call, ssid)| format!("{call}-{ssid}").parse::<station::Id>().unwrap())
}

fn stats() -> impl Strategy<Value = PartnerStats> {
    (partner(), any::<(u32, u32, u32, u64, u8)>()).prop_map(
        |(id, (rtt, success_count, fail_count, total_bytes, hops))| PartnerStats {
            id,
            avg_rtt: Duration::from_millis(u64::from(rtt)),
            success_count,
            fail_count,
            total_bytes,
            hops,
        },
    )
}

fn over_the_wire<M: prost::Message + Default>(message: &M) -> M {
    M::decode(message.encode_to_vec().as_slice()).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_header_reads_back_as_it_was(sent in headers()) {
        let received = over_the_wire(&header(&sent));
        prop_assert_eq!(read_header(received), Ok(sent));
    }

    #[test]
    fn every_entry_reads_back_as_it_was(name in names(), header in headers()) {
        let sent = message::Entry { name, header };
        let received = over_the_wire(&super::entry(&sent));
        prop_assert_eq!(read_entry(received), Ok(sent));
    }

    #[test]
    fn every_listing_of_an_area_reads_back_as_it_was(
        next_number in number(),
        entries in prop::collection::vec((names(), headers()), 0..4),
    ) {
        let entries =
            entries.into_iter().map(|(name, header)| message::Entry { name, header }).collect();
        let sent = AreaListing { next_number, entries };
        let received = over_the_wire(&filing::area_listing(&sent));
        prop_assert_eq!(filing::read_area_listing(received), Ok(sent));
    }

    #[test]
    fn every_selection_reads_back_as_it_was(sent in selections()) {
        let received = over_the_wire(&selection(&sent));
        prop_assert_eq!(read_selection(received), Ok(sent));
    }

    #[test]
    fn every_history_reads_back_as_it_was(
        dst in prop::collection::vec(any::<u8>(), 0..8).prop_map(BString::from),
        partners in prop::collection::vec(stats(), 0..4),
        selected_partner in prop::option::of(partner()),
    ) {
        let sent = DestinationHistory { dst, partners, selected_partner };
        let received = over_the_wire(&history(&sent));
        prop_assert_eq!(read_history(received), Ok(sent));
    }

    #[test]
    fn no_bytes_that_decode_panic_a_reader(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        if let Ok(message) = v1::Header::decode(bytes.as_slice()) {
            let _ = read_header(message);
        }
        if let Ok(message) = v1::Entry::decode(bytes.as_slice()) {
            let _ = read_entry(message);
        }
        if let Ok(message) = v1::ListAreaReply::decode(bytes.as_slice()) {
            let _ = filing::read_area_listing(message);
        }
        if let Ok(message) = v1::Selection::decode(bytes.as_slice()) {
            let _ = read_selection(message);
        }
        if let Ok(message) = v1::Delivery::decode(bytes.as_slice()) {
            let _ = forward::read_delivery(Some(message));
        }
        if let Ok(message) = v1::DestinationHistory::decode(bytes.as_slice()) {
            let _ = read_history(message);
        }
    }
}

#[test]
fn the_messages_of_a_listing_are_named_by_the_area_and_numbers_they_are_listed_under() {
    let listed = ["VK2DOT/3", "KZ2X/SENT/2", "VK2DOT/5"].map(|name| entry(name, lunch()));
    assert_eq!(
        read_selection(selection(&Selection::Listed(listed.to_vec()))),
        Ok(selected("VK2DOT/3,5 KZ2X/SENT/2"))
    );
}

#[test]
fn an_entry_without_a_place_or_a_header_is_refused() {
    let sent = super::entry(&entry("VK2DOT/3", lunch()));
    let unplaced = v1::Entry { place: None, ..sent.clone() };
    assert_eq!(read_entry(unplaced).unwrap_err().to_string(), "place: is absent");
    let unheaded = v1::Entry { header: None, ..sent };
    assert_eq!(read_entry(unheaded).unwrap_err().to_string(), "header: is absent");
}

#[test]
fn a_header_from_or_to_what_is_not_a_name_is_refused() {
    let from = v1::Header { from: "KZ2X\rK 1".into(), ..header(&lunch()) };
    assert_eq!(read_header(from).unwrap_err().to_string(), r#"from: "KZ2X\rK 1" is not a sender"#);
    let to = v1::StationDestination { to: "ALL\rK 1".into(), at: Vec::new() };
    let dst = v1::Destination { destination: Some(v1::destination::Destination::Station(to)) };
    let to = v1::Header { dst: Some(dst), ..header(&lunch()) };
    assert_eq!(
        read_header(to).unwrap_err().to_string(),
        r#"dst.station.to: "ALL\rK 1" is not an addressee"#
    );
}

#[test]
fn a_destination_at_what_is_not_a_bbs_is_refused_and_a_blank_one_is_none() {
    let at = |at: &str| {
        let to = v1::StationDestination { to: "K1ABC".into(), at: at.into() };
        let dst = v1::Destination { destination: Some(v1::destination::Destination::Station(to)) };
        read_header(v1::Header { dst: Some(dst), ..header(&lunch()) }).map(|header| header.dst)
    };
    assert_eq!(at(""), Ok(testing::station("K1ABC", "")));
    assert_eq!(
        at("W1\u{1b}AW").unwrap_err().to_string(),
        r#"dst.station.at: "W1\x1bAW" is not a BBS"#
    );
}

#[test]
fn a_proposal_at_what_is_not_a_bbs_is_refused() {
    use v1::proposal::Proposal as Wire;
    let sent = urf_forward::test_util::tx_entry(7, "7_N7LEM", "WX", b"rain").proposal;
    let mut sent = forward::proposal(&urf_forward::fbb::proposal::Proposal::Message(sent));
    let Some(Wire::Message(message)) = &mut sent.proposal else { panic!("{sent:?}") };
    message.at = "W1\u{1b}AW".into();
    assert_eq!(
        forward::read_proposals(vec![sent]).unwrap_err().to_string(),
        r#"proposals[0].at: "W1\x1bAW" is not a BBS"#
    );
}

#[test]
fn a_selection_of_what_is_not_a_name_is_refused() {
    use v1::selection::Selection as Wire;
    let refused =
        |which| read_selection(v1::Selection { selection: Some(which) }).unwrap_err().to_string();
    assert_eq!(refused(Wire::From("K 1".into())), r#"from: "K 1" is not a sender"#);
    assert_eq!(refused(Wire::To("K 1".into())), r#"to: "K 1" is not an addressee"#);
    assert_eq!(
        refused(Wire::Bulletins(v1::Bulletins { category: Some(Vec::new()) })),
        r#"bulletins.category: "" is not an addressee"#
    );
}

fn lunch() -> message::Header {
    urf_mail::message::testing::header(
        1,
        message::Type::Personal,
        "KZ2X",
        "VK2DOT",
        "Lunch",
        urf_mail::message::testing::NOW,
    )
}

#[test]
fn a_category_reads_back_as_it_was() {
    let sent = Category {
        name: testing::recipient("WX"),
        count: 3,
        new: 2,
        low: message::Number::FIRST,
        high: message::Number::new(7).unwrap(),
    };
    assert_eq!(read_category(&over_the_wire(&category(&sent))), Ok(sent));
}

#[test]
fn a_number_that_is_nought_and_a_range_that_runs_backwards_are_refused() {
    let unnumbered = v1::Place { area: "WX".into(), number: 0 };
    assert_eq!(read_place(&unnumbered).unwrap_err().to_string(), "place.number: is absent");
    let numbered = |first, last| {
        let spans = vec![v1::Span { first, last }];
        let areas = vec![v1::NumbersInArea { area: "WX".into(), spans }];
        let which = v1::selection::Selection::Numbered(v1::Numbered { areas });
        read_selection(v1::Selection { selection: Some(which) })
    };
    assert_eq!(numbered(2, 3), Ok(selected("WX/2-3")));
    assert_eq!(numbered(0, 3).unwrap_err().to_string(), "numbered.first: is absent");
    assert_eq!(numbered(3, 2).unwrap_err().to_string(), "numbered: 3-2 runs backwards");
}

#[test]
fn a_sequence_reads_back_as_it_was_and_one_without_a_name_is_refused() {
    for area in ["/WX", "/N7LEM/SENT"] {
        let sent =
            Sequence { area: testing::area(area), name: "todo".parse().unwrap(), members: 2 };
        assert_eq!(read_sequence(&over_the_wire(&sequence(&sent))), Ok(sent));
    }
    let sent = Sequence { area: testing::area("/WX"), name: "todo".parse().unwrap(), members: 2 };
    let unnamed = v1::Sequence { name: String::new(), ..sequence(&sent) };
    assert_eq!(
        read_sequence(&unnamed).unwrap_err().to_string(),
        "sequences.name: a sequence's name is a letter followed by letters and digits, not \"\""
    );
}

#[test]
fn an_area_that_is_no_path_is_refused_wherever_it_comes() {
    let place = v1::Place { area: "/WX/".into(), number: 1 };
    assert_eq!(
        read_place(&place).unwrap_err().to_string(),
        "place.area: \"/WX/\" is not the name of an area"
    );

    let selecting = |which| read_selection(v1::Selection { selection: Some(which) });
    let areas = vec![v1::NumbersInArea { area: "/".into(), spans: Vec::new() }];
    let numbered = v1::selection::Selection::Numbered(v1::Numbered { areas });
    assert_eq!(
        selecting(numbered).unwrap_err().to_string(),
        "numbered.area: \"/\" is not the name of an area"
    );
    let area = v1::selection::Selection::Area("/N7LEM//SENT".into());
    assert_eq!(
        selecting(area).unwrap_err().to_string(),
        "area: \"/N7LEM//SENT\" is not the name of an area"
    );

    let kept = Sequence { area: testing::area("/WX"), name: "todo".parse().unwrap(), members: 2 };
    let nowhere = v1::Sequence { area: Vec::new(), ..sequence(&kept) };
    assert_eq!(
        read_sequence(&nowhere).unwrap_err().to_string(),
        "sequences.area: \"\" is not the name of an area"
    );
}

#[test]
fn a_mark_reads_back_as_it_was_and_one_left_out_is_refused() {
    for sent in [SequenceMark::Add, SequenceMark::Delete] {
        assert_eq!(read_sequence_mark(sequence_mark(sent)), Ok(sent));
    }
    assert_eq!(
        read_sequence_mark(v1::SequenceMark::Unspecified).unwrap_err().to_string(),
        "mark: is absent"
    );
}

fn requesters() -> [Requester; 5] {
    let kz2x = station::testing::who("KZ2X");
    [
        Requester::User(kz2x),
        Requester::Handler(kz2x),
        Requester::Sysop(kz2x),
        Requester::Anonymous,
        Requester::Station,
    ]
}

#[test]
fn a_login_asks_as_the_sysop_or_else_as_a_traffic_handler_or_else_as_a_user() {
    use userd_client::auth::Role::{Sysop, TrafficHandler};
    let kz2x = station::testing::who("KZ2X");
    let asks = |roles: &[_]| Requester::logged_in(kz2x, roles.iter().copied().collect());
    assert_eq!(asks(&[]), Requester::User(kz2x));
    assert_eq!(asks(&[TrafficHandler]), Requester::Handler(kz2x));
    assert_eq!(asks(&[Sysop]), Requester::Sysop(kz2x));
    assert_eq!(asks(&[Sysop, TrafficHandler]), Requester::Sysop(kz2x));
}

#[test]
fn a_requester_reads_back_as_it_was_and_one_left_out_is_refused() {
    for sent in requesters() {
        assert_eq!(read_requester(Some(over_the_wire(&requester(sent)))), Ok(sent));
    }
    assert_eq!(read_requester(None).unwrap_err().to_string(), "requester: is absent");
    let nobody = v1::Requester { requester: None };
    assert_eq!(read_requester(Some(nobody)).unwrap_err().to_string(), "requester: is absent");
    let unknown = v1::Requester { requester: Some(v1::requester::Requester::User("?".into())) };
    assert_eq!(
        read_requester(Some(unknown)).unwrap_err().to_string(),
        "requester.user: \"?\" is not a callsign"
    );
}

#[test]
fn a_scope_reads_back_as_it_was() {
    for requester in requesters() {
        for killed in [false, true] {
            let sent = Scope { requester, killed };
            assert_eq!(read_scope(over_the_wire(&scope(&sent))), Ok(sent));
        }
    }
}

#[test]
fn a_reference_to_a_message_reads_back_as_it_was_and_one_left_out_is_refused() {
    for sent in [Reference::Id(message::Id(7)), Reference::Name(name("KZ2X/SENT/7"))] {
        assert_eq!(read_reference(Some(over_the_wire(&reference(&sent)))), Ok(sent));
    }
    assert_eq!(read_reference(None).unwrap_err().to_string(), "message: is absent");
}

#[test]
fn a_disposition_reads_back_as_it_was() {
    use urf_forward::fbb::proposal::Disposition;
    for sent in
        [Disposition::Accept, Disposition::Reject, Disposition::Defer, Disposition::Restart(512)]
    {
        let read = forward::read_disposition(over_the_wire(&forward::disposition(&sent)));
        assert_eq!(read, Ok(sent));
    }
}

#[test]
fn a_message_waiting_for_a_partner_reads_back_as_it_was() {
    let mut sent = urf_forward::test_util::tx_entry(7, "7_N7LEM", "WX", b"rain");
    sent.proposal.header.msg_type = message::Type::Bulletin;
    sent.proposal.header.at_bbs = message::At::new("WW");
    sent.subject = "Rain".into();
    sent.attachments =
        vec![Attachment::new("map.gif".into(), "image/gif".into(), &b"GIF89a\x00\xff"[..])];
    let read = forward::read_outgoing(over_the_wire(&forward::outgoing(sent.clone())));
    assert_eq!(read, Ok(sent));
}

#[test]
fn what_became_of_a_call_to_a_partner_reads_back_as_it_was() {
    let failed = Called::Failed("cannot run rfmsgsfwd".to_owned());
    for called in [Called::Started, Called::AlreadyForwarding, Called::NotAPartner, failed] {
        let read = forward::read_called(over_the_wire(&forward::called(called.clone())));
        assert_eq!(read.unwrap(), called);
    }
    let reply = v1::ForwardNowReply { outcome: None };
    assert_eq!(forward::read_called(reply).unwrap_err().to_string(), "outcome: is absent");
}

#[test]
fn what_became_of_queuing_messages_for_a_partner_reads_back_as_it_was() {
    let id = message::Id(7);
    let unsendable = [
        Unsendable::Killed,
        Unsendable::Held,
        Unsendable::Done,
        Unsendable::Claimed,
        Unsendable::ToInternet,
    ];
    let mut queued = vec![Queued::Queued(id), Queued::NotFound(message::Id(9))];
    queued.extend(unsendable.map(|why| Queued::Unsendable { id, why }));
    for sent in [Queuing::NotAPartner, Queuing::Queued(queued)] {
        let read = forward::read_queuing(over_the_wire(&forward::queuing(&sent)));
        assert_eq!(read, Ok(sent));
    }
    let unspecified = v1::QueuedMessage { id: 7, outcome: v1::QueuedOutcome::Unspecified.into() };
    let outcome =
        v1::queue_for_reply::Outcome::Queued(v1::QueuedMessages { messages: vec![unspecified] });
    let reply = v1::QueueForReply { outcome: Some(outcome) };
    assert_eq!(forward::read_queuing(reply).unwrap_err().to_string(), "outcome: is absent");
}

#[test]
fn a_line_break_in_a_delivery_is_read_as_a_space() {
    let read = forward::read_delivery(Some(v1::Delivery {
        r#type: v1::MessageType::Personal.into(),
        from: "N7LEM".into(),
        dst: Some(super::destination(&testing::station("VK2DOT", ""))),
        subject: "x\r/EX\rK 1".into(),
        attachments: vec![v1::NewAttachment { name: "a\nb".into(), ..Default::default() }],
        ..Default::default()
    }))
    .unwrap();
    assert_eq!(read.subject.as_bstr(), "x /EX K 1");
    assert_eq!(read.attachments[0].name.as_bstr(), "a b");
}

#[test]
fn an_outcome_reads_back_as_it_was() {
    let rtt = Duration::from_millis(1_250);
    let w1aw = "W1AW-1".parse::<station::Id>().unwrap();
    for sent in [Outcome::Delivered { rtt, bytes: 40 }, Outcome::Failed { rtt }] {
        let messages = [message::Id(7), message::Id(8)];
        let request = over_the_wire(&forward::session_ended(&w1aw, &messages, sent));
        let ended = forward::read_session_ended(request).unwrap();
        assert_eq!((ended.remote, ended.outcome), (w1aw, sent));
        assert_eq!(ended.messages, messages);
    }
}

#[test]
fn each_refusal_reaches_the_client_as_the_error_it_was() {
    let bid = message::Bid::new("1_N7LEM").unwrap();
    let three = message::Id(3);
    let w1aw = station::testing::who("W1AW");
    let radiogram = |why| Refusal::Radiogram { id: three, why };
    for (refused, code) in [
        (Refusal::NotFound(three), Code::NotFound),
        (Refusal::NoneAt(name("KZ2X/SENT/7")), Code::NotFound),
        (Refusal::NotYours(three), Code::PermissionDenied),
        (Refusal::WrongState(three), Code::FailedPrecondition),
        (Refusal::NotAHandler, Code::PermissionDenied),
        (radiogram(Refused::TaggedAlready), Code::FailedPrecondition),
        (radiogram(Refused::NotARadiogram), Code::FailedPrecondition),
        (radiogram(Refused::NotWaiting), Code::FailedPrecondition),
        (radiogram(Refused::ClaimedBy(w1aw)), Code::FailedPrecondition),
        (radiogram(Refused::NotClaimed), Code::FailedPrecondition),
        (radiogram(Refused::NoDisposition), Code::FailedPrecondition),
        (radiogram(Refused::Done), Code::FailedPrecondition),
        (Refusal::NoAttachment { id: three, index: 2 }, Code::NotFound),
        (Refusal::NextIdTaken { wanted: three, max: message::Id(9) }, Code::FailedPrecondition),
        (Refusal::DuplicateBid(bid), Code::AlreadyExists),
        (Refusal::TooLarge { size: 11, limit: 10 }, Code::ResourceExhausted),
        (Refusal::AreaNotYours(testing::area("/KZ2X/SAVED")), Code::PermissionDenied),
        (Refusal::NotMakeable(testing::area("/KZ2X/2026")), Code::InvalidArgument),
        (Refusal::AreaExists(testing::area("/KZ2X/SAVED")), Code::AlreadyExists),
        (Refusal::NoSuchArea(testing::area("/KZ2X/SAVED")), Code::NotFound),
        (Refusal::AreaNotEmpty(testing::area("/KZ2X/SAVED")), Code::FailedPrecondition),
        (Refusal::NotFiledIn(testing::area("/KZ2X/SENT")), Code::FailedPrecondition),
        (Refusal::LastPlace(name("KZ2X/SAVED/7")), Code::FailedPrecondition),
    ] {
        let status = refusal(&refused);
        assert_eq!(status.code(), code, "{refused}");
        assert_eq!(format!("{:?}", error(status)), format!("{:?}", Error::Refused(refused)));
    }
}

#[test]
fn a_failure_of_the_store_reaches_the_client_as_what_messagesd_says_of_it() {
    let status = Status::internal("the store's thread is gone");
    assert_eq!(error(status).to_string(), "messagesd: the store's thread is gone");
}

#[test]
fn a_status_that_only_seems_to_be_a_refusal_is_a_failure() {
    let mut status = refusal(&Refusal::NotFound(message::Id(3)));
    status = Status::new(status.code(), status.message());
    assert_eq!(error(status).to_string(), "messagesd: message 3 not found");
}
