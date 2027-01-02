// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use prost::Message as _;

use super::*;

fn octets(most: usize) -> impl Strategy<Value = BString> {
    prop::collection::vec(any::<u8>(), 0..=most).prop_map(BString::from)
}

fn when() -> impl Strategy<Value = Timestamp> {
    (-60_000_000_000i64..250_000_000_000, 0i32..1_000_000_000)
        .prop_map(|(secs, nanos)| Timestamp::new(secs, nanos).unwrap())
}

fn call() -> impl Strategy<Value = station::Callsign> {
    "[KNW][0-9][A-Z]{1,3}".prop_map(|call| call.parse::<station::Callsign>().unwrap())
}

fn at_bbs() -> impl Strategy<Value = message::At> {
    let octet = prop_oneof![0x21u8..0x7f, 0x80u8..];
    prop::collection::vec(octet, 1..=12).prop_map(|text| message::At::new(text).unwrap())
}

fn home() -> impl Strategy<Value = Option<message::At>> {
    prop::option::of(at_bbs())
}

fn hier() -> impl Strategy<Value = Option<ha::Bbs>> {
    let bbs = ("[KNW][0-9][A-Z]{1,3}", "[A-Z]{2}", prop::sample::select(vec!["USA", "NOAM", "EU"]));
    let bbs = bbs
        .prop_map(|(call, area, widest)| ha::Bbs::new(format!("{call}.#{area}.{widest}")).unwrap());
    prop::option::of(bbs)
}

fn profiles() -> impl Strategy<Value = Profile> {
    (
        (call(), octets(12), home(), hier(), octets(12), octets(8)),
        (any::<bool>(), any::<u16>(), any::<u32>()),
        (prop::option::of(when()), when()),
    )
        .prop_map(|(named, counts, (last_connected, created))| {
            let (call, name, homebbs, hier, qth, zip) = named;
            let (expert, page_len, connects_in) = counts;
            Profile {
                call,
                name,
                homebbs,
                hier,
                qth,
                zip,
                expert,
                page_len,
                last_connected,
                created,
                connects_in,
            }
        })
}

fn said<T: std::fmt::Debug>(
    value: impl Strategy<Value = T>,
) -> impl Strategy<Value = Option<Said<T>>> {
    let source = prop::sample::select(vec![Source::Profile, Source::WhitePages]);
    prop::option::of((value, source).prop_map(|(value, source)| Said { value, source }))
}

fn known_of() -> impl Strategy<Value = Known> {
    (call(), said(octets(12)), said(at_bbs()), hier(), said(octets(12)), said(octets(8))).prop_map(
        |(call, name, homebbs, hier, qth, zip)| Known { call, name, homebbs, hier, qth, zip },
    )
}

fn changes() -> impl Strategy<Value = Change> {
    (
        prop::option::of(octets(12)),
        prop::option::of(home()),
        prop::option::of(hier()),
        prop::option::of(octets(12)),
        prop::option::of(octets(8)),
        prop::option::of(any::<u16>()),
        prop::option::of(any::<bool>()),
    )
        .prop_map(|(name, homebbs, hier, qth, zip, page_len, expert)| Change {
            name,
            homebbs,
            hier,
            qth,
            zip,
            page_len,
            expert,
        })
}

fn authorities() -> impl Strategy<Value = Type> {
    prop::sample::select(vec![Type::Guessed, Type::Inferred, Type::User])
}

fn records() -> impl Strategy<Value = Record> {
    (
        (call(), octets(12), authorities(), any::<bool>(), any::<u16>()),
        (prop::option::of(when()), prop::option::of(when())),
        (home(), octets(8), octets(12)),
        (home(), octets(8), octets(12)),
    )
        .prop_map(|(named, (last_modified, last_seen), first, second)| {
            let (callsign, name, wp_type, changed, seen_count) = named;
            let (first_homebbs, first_zip, first_qth) = first;
            let (second_homebbs, second_zip, second_qth) = second;
            Record {
                callsign,
                name,
                wp_type,
                changed,
                seen_count,
                last_modified,
                last_seen,
                first_homebbs,
                second_homebbs,
                first_zip,
                second_zip,
                first_qth,
                second_qth,
            }
        })
}

fn queries() -> impl Strategy<Value = Query> {
    prop_oneof![
        at_bbs().prop_map(Query::HomeBbs),
        octets(12).prop_map(Query::Area),
        octets(8).prop_map(Query::Zip),
    ]
}

fn over_the_wire<M: prost::Message + Default>(message: &M) -> M {
    M::decode(message.encode_to_vec().as_slice()).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_profile_reads_back_as_it_was(sent in profiles()) {
        let received = over_the_wire(&profile(&sent));
        prop_assert_eq!(read_profile(received), Ok(sent));
    }

    #[test]
    fn every_record_reads_back_as_it_was(sent in records()) {
        let received = over_the_wire(&record(&sent));
        prop_assert_eq!(read_record(received), Ok(sent));
    }

    #[test]
    fn every_query_and_its_answer_read_back_as_they_were(asked in queries(), found in known_of()) {
        let request = over_the_wire(&v1::KnownByRequest { query: Some(query(&asked)) });
        prop_assert_eq!(read_query(request.query), Ok(asked));
        let received = over_the_wire(&known(&found));
        prop_assert_eq!(read_known(received), Ok(found));
    }

    #[test]
    fn every_change_to_a_profile_reads_back_as_it_was(sent in changes()) {
        let callsign = "KZ2X".parse::<station::Callsign>().unwrap();
        let received = over_the_wire(&change(&callsign, &sent));
        prop_assert_eq!(&received.callsign, "KZ2X");
        prop_assert_eq!(read_change(received), Ok(sent));
    }

    #[test]
    fn every_update_reads_back_as_it_was(
        name in prop::option::of(octets(12)),
        homebbs in home(),
        qth in prop::option::of(octets(12)),
        zip in prop::option::of(octets(8)),
        by in authorities(),
        at in when(),
    ) {
        let info = UpdateInfo { name, homebbs, qth, zip };
        let callsign = "KZ2X".parse::<station::Callsign>().unwrap();
        let received = over_the_wire(&update(&callsign, by, &info, at));
        prop_assert_eq!(read_callsign("callsign", &received.callsign), Ok(callsign));
        prop_assert_eq!(read_authority(received.authority()), Ok(by));
        prop_assert_eq!(moment("at", received.at), Ok(at));
        let read = read_update(received).unwrap();
        prop_assert_eq!(
            (read.name, read.homebbs, read.qth, read.zip),
            (info.name, info.homebbs, info.qth, info.zip)
        );
    }

    #[test]
    fn every_code_reads_back_as_it_was(sent in (0u32..1_000_000).prop_map(Code::of)) {
        prop_assert_eq!(read_code(&sent.to_string()), Ok(sent));
    }

    #[test]
    fn any_text_is_a_code_or_is_refused(text in ".{0,8}") {
        if let Ok(code) = read_code(&text) {
            prop_assert_eq!(code.to_string(), text);
        }
    }

    #[test]
    fn no_bytes_that_decode_panic_a_reader(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        if let Ok(message) = v1::Profile::decode(bytes.as_slice()) {
            let _ = read_profile(message);
        }
        if let Ok(message) = v1::Record::decode(bytes.as_slice()) {
            let _ = read_record(message);
        }
        if let Ok(message) = v1::Known::decode(bytes.as_slice()) {
            let _ = read_known(message);
        }
        if let Ok(message) = v1::ChangeProfileRequest::decode(bytes.as_slice()) {
            let _ = read_change(message);
        }
        if let Ok(message) = v1::UpdateRequest::decode(bytes.as_slice()) {
            let _ = read_update(message);
        }
        if let Ok(message) = v1::KnownByRequest::decode(bytes.as_slice()) {
            let _ = read_query(message.query);
        }
        if let Ok(message) = v1::LogInReply::decode(bytes.as_slice()) {
            let _ = read_login(message);
        }
        if let Ok(message) = v1::Proven::decode(bytes.as_slice()) {
            let _ = read_keyed(message);
        }
    }
}

#[test]
fn every_set_of_flags_reads_back_as_it_was() {
    for (sent, sent_as) in [
        (Flags::empty(), vec![]),
        (Flags::KEY_ONLY, vec![1]),
        (Flags::DISABLED, vec![2]),
        (Flags::KEY_ONLY | Flags::DISABLED, vec![1, 2]),
    ] {
        assert_eq!(flags(sent), sent_as);
        assert_eq!(read_flags(&sent_as), Ok(sent));
    }
}

#[test]
fn every_set_of_roles_reads_back_as_it_was() {
    for (sent, sent_as) in [
        (vec![], vec![]),
        (vec![Role::Sysop], vec![1]),
        (vec![Role::TrafficHandler], vec![2]),
        (vec![Role::Sysop, Role::TrafficHandler], vec![1, 2]),
    ] {
        let sent: Roles = sent.into_iter().collect();
        assert_eq!(roles(sent), sent_as);
        assert_eq!(read_roles(&sent_as), Ok(sent));
    }
    assert_eq!(read_roles(&[2, 9]).unwrap_err().to_string(), "role: is absent");
}

#[test]
fn a_login_a_proof_and_a_code_each_say_which_roles_the_user_holds() {
    let handler = Roles::from(Role::TrafficHandler);
    let logged_in = v1::LoggedIn { callsign: "KZ2X".into(), roles: vec![2] };
    let reply = v1::LogInReply { answer: Some(v1::log_in_reply::Answer::LoggedIn(logged_in)) };
    assert_eq!(read_login(reply), Ok(Ok(Login { roles: handler })));
    let proven = v1::Proven { server_proof: vec![5], roles: vec![2], session_key: None };
    assert_eq!(read_proven(proven), Ok(Proven { server_proof: vec![5], roles: handler }));
    let accepted = v1::Accepted { roles: vec![2] };
    assert_eq!(read_accepted(&accepted), Ok(Login { roles: handler }));
}

#[test]
fn a_field_known_from_nowhere_is_refused_with_its_name() {
    let known = v1::Known {
        callsign: "KZ2X".into(),
        qth: Some(v1::Said { value: "Newington".into(), source: 0 }),
        ..v1::Known::default()
    };
    assert_eq!(read_known(known).unwrap_err().to_string(), "qth.source: is absent");
    let known = v1::Known {
        callsign: "KZ2X".into(),
        homebbs: Some(v1::Said { value: " ".into(), source: v1::Source::Profile.into() }),
        ..v1::Known::default()
    };
    assert_eq!(read_known(known).unwrap_err().to_string(), "homebbs: \" \" is not a BBS");
}

#[test]
fn a_hierarchical_address_that_is_not_one_is_refused_wherever_it_is_sent() {
    const REFUSED: &str = "hier: \"KZ2X.AMPR.ORG\" is not a hierarchical address";
    let hostname = || Some(b"KZ2X.AMPR.ORG".to_vec());
    let profile =
        v1::Profile { callsign: "KZ2X".into(), hier: hostname(), ..v1::Profile::default() };
    assert_eq!(read_profile(profile).unwrap_err().to_string(), REFUSED);
    let known = v1::Known { callsign: "KZ2X".into(), hier: hostname(), ..v1::Known::default() };
    assert_eq!(read_known(known).unwrap_err().to_string(), REFUSED);
    let change = v1::ChangeProfileRequest {
        callsign: "KZ2X".into(),
        hier: hostname(),
        ..v1::ChangeProfileRequest::default()
    };
    assert_eq!(read_change(change).unwrap_err().to_string(), REFUSED);
}

#[test]
fn a_reply_that_says_nothing_logs_nobody_in() {
    let malformed = |answer| read_login(v1::LogInReply { answer }).unwrap_err().to_string();
    assert_eq!(malformed(None), "answer: is absent");
    let refused = v1::log_in_reply::Answer::Refused(0);
    assert_eq!(malformed(Some(refused)), "refused: 0 names no refusal");
}
