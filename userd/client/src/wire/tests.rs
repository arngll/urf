// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use prost::Message as _;

use super::*;

fn when() -> impl Strategy<Value = Timestamp> {
    (-60_000_000_000i64..250_000_000_000, 0i32..1_000_000_000)
        .prop_map(|(secs, nanos)| Timestamp::new(secs, nanos).unwrap())
}

fn call() -> impl Strategy<Value = station::Callsign> {
    "[KNW][0-9][A-Z]{1,3}".prop_map(|call| station::Callsign::new(&call).unwrap())
}

fn home() -> impl Strategy<Value = Option<message::At>> {
    prop::option::of("[A-Z0-9.#]{1,12}".prop_map(|text| message::At::new(&text).unwrap()))
}

fn profiles() -> impl Strategy<Value = Profile> {
    (
        (call(), ".{0,12}", home(), ".{0,12}", ".{0,8}"),
        (any::<bool>(), any::<u16>(), any::<u32>(), any::<u32>()),
        (prop::option::of(when()), when()),
    )
        .prop_map(|(named, counts, (last_connected, created))| {
            let (call, name, homebbs, qth, zip) = named;
            let (expert, page_len, last_listed, connects_in) = counts;
            Profile {
                call,
                name,
                homebbs,
                qth,
                zip,
                expert,
                page_len,
                last_listed: message::Id(last_listed),
                last_connected,
                created,
                connects_in,
            }
        })
}

fn known_of() -> impl Strategy<Value = Known> {
    let source = prop::sample::select(vec![Source::Profile, Source::WhitePages]);
    (call(), ".{0,12}", home(), ".{0,12}", ".{0,8}", source).prop_map(
        |(call, name, homebbs, qth, zip, source)| Known { call, name, homebbs, qth, zip, source },
    )
}

fn authorities() -> impl Strategy<Value = Type> {
    prop::sample::select(vec![Type::Guessed, Type::Inferred, Type::User])
}

fn records() -> impl Strategy<Value = Record> {
    (
        (call(), ".{0,12}", authorities(), any::<bool>(), any::<u16>()),
        (prop::option::of(when()), prop::option::of(when())),
        (home(), ".{0,8}", ".{0,12}"),
        (home(), ".{0,8}", ".{0,12}"),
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
        "[A-Z0-9.#]{1,12}".prop_map(|at| Query::HomeBbs(message::At::new(&at).unwrap())),
        ".{0,12}".prop_map(Query::Area),
        ".{0,8}".prop_map(Query::Zip),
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
    fn every_update_reads_back_as_it_was(
        name in prop::option::of(".{0,12}"),
        homebbs in home(),
        qth in prop::option::of(".{0,12}"),
        zip in prop::option::of(".{0,8}"),
        by in authorities(),
        at in when(),
    ) {
        let info = UpdateInfo { name, homebbs, qth, zip };
        let callsign = station::Callsign::new("KZ2X").unwrap();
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
fn a_reply_that_says_nothing_logs_nobody_in() {
    let malformed = |answer| read_login(v1::LogInReply { answer }).unwrap_err().to_string();
    assert_eq!(malformed(None), "answer: is absent");
    let refused = v1::log_in_reply::Answer::Refused(0);
    assert_eq!(malformed(Some(refused)), "refused: 0 names no refusal");
}
