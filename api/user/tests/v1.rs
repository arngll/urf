// SPDX-License-Identifier: ISC

use prost::Message;
use user_api::v1;

fn round_trip<M: Message + Default + PartialEq + std::fmt::Debug>(message: &M) {
    let decoded = M::decode(message.encode_to_vec().as_slice()).unwrap();
    assert_eq!(&decoded, message);
}

const SINCE: prost_types::Timestamp = prost_types::Timestamp { seconds: 1_760_000_000, nanos: 0 };

#[test]
fn an_opened_session_names_its_caller_and_how_the_caller_arrived() {
    round_trip(&v1::OpenRequest {
        caller: "KZ2X-7".into(),
        protocol: v1::Protocol::Ax25.into(),
        service: "node".into(),
        since: Some(SINCE),
        remote: "KZ2X-7".into(),
        port: "vhf0".into(),
        terminal: v1::Terminal::Holder.into(),
        number: Some(3),
        pid: Some(4242),
    });
    let opened = v1::SessionEvent {
        event: Some(v1::session_event::Event::Opened(v1::Opened { number: 3 })),
    };
    assert_eq!(opened.encode_to_vec(), [0x0a, 2, 0x08, 3]);
    round_trip(&opened);
    round_trip(&v1::SessionEvent {
        event: Some(v1::session_event::Event::Told(v1::Told { text: b"Tr\xE8s bien\n".into() })),
    });
}

#[test]
fn a_listed_session_has_what_it_is_doing_and_the_call_it_placed() {
    let session = v1::Session {
        number: 1,
        caller: "KZ2X-7".into(),
        protocol: v1::Protocol::Ax25.into(),
        service: "node".into(),
        pid: Some(4242),
        since: Some(SINCE),
        remote: "KZ2X-7".into(),
        port: "vhf0".into(),
        doing: "call".into(),
        placed: Some(v1::Placed {
            protocol: v1::Protocol::Netrom.into(),
            called: "N7LEM".into(),
            port: String::new(),
        }),
    };
    round_trip(&v1::ListReply { sessions: vec![session.clone(), session] });
}

#[test]
fn every_other_request_names_the_session_by_number() {
    assert_eq!(v1::HangUpRequest { number: 5 }.encode_to_vec(), [0x08, 5]);
    assert_eq!(v1::StartedRequest { number: 5, pid: 9 }.encode_to_vec(), [0x08, 5, 0x10, 9]);
    assert_eq!(
        v1::DoingRequest { number: 5, doing: "FBB".into(), refuses_lines: true }.encode_to_vec(),
        [0x08, 5, 0x12, 3, b'F', b'B', b'B', 0x18, 1]
    );
    assert_eq!(
        v1::TellRequest { number: 5, text: "hi".into() }.encode_to_vec(),
        [0x08, 5, 0x12, 2, b'h', b'i']
    );
    assert_eq!(v1::HearRequest { number: 5 }.encode_to_vec(), [0x08, 5]);
    round_trip(&v1::CallPlacedRequest { number: 5, placed: Some(v1::Placed::default()) });
    assert_eq!(v1::CallEndedRequest { number: 5, call: 2 }.encode_to_vec(), [0x08, 5, 0x10, 2]);
}

#[test]
fn a_password_login_answers_with_the_callsign_and_its_roles_or_with_a_refusal() {
    assert_eq!(
        v1::LogInRequest { callsign: "KZ2X".into(), password: "pw".into() }.encode_to_vec(),
        [0x0a, 4, b'K', b'Z', b'2', b'X', 0x12, 2, b'p', b'w']
    );
    round_trip(&v1::LogInReply {
        answer: Some(v1::log_in_reply::Answer::LoggedIn(v1::LoggedIn {
            callsign: "KZ2X".into(),
            roles: vec![v1::Role::Sysop.into()],
        })),
    });
    let disabled = v1::LogInReply {
        answer: Some(v1::log_in_reply::Answer::Refused(v1::LogInRefusal::Disabled.into())),
    };
    assert_eq!(disabled.encode_to_vec(), [0x10, 2]);
}

#[test]
fn a_challenge_is_answered_by_its_token_and_a_proof_has_a_key_only_when_there_is_one() {
    round_trip(&v1::ChallengeReply {
        challenge: Some(v1::Challenge { salt: vec![1], public_ephemeral: vec![2], token: 7 }),
    });
    round_trip(&v1::ProveRequest {
        token: 7,
        public_ephemeral: vec![3],
        proof: vec![4],
        session_key: true,
    });
    let proven = v1::ProveReply {
        proven: Some(v1::Proven { server_proof: vec![5], roles: Vec::new(), session_key: None }),
    };
    assert_eq!(proven.encode_to_vec(), [0x0a, 3, 0x0a, 1, 5]);
    assert_eq!(v1::ProveReply { proven: None }.encode_to_vec(), Vec::<u8>::new());
}

#[test]
fn a_code_is_sent_with_its_leading_zeros_and_is_answered_with_roles_or_with_nothing() {
    assert_eq!(
        v1::CheckCodeRequest { callsign: "KZ2X".into(), code: "081804".into() }.encode_to_vec(),
        [0x0a, 4, b'K', b'Z', b'2', b'X', 0x12, 6, b'0', b'8', b'1', b'8', b'0', b'4']
    );
    let accepted =
        v1::CheckCodeReply { accepted: Some(v1::Accepted { roles: vec![v1::Role::Sysop.into()] }) };
    assert_eq!(accepted.encode_to_vec(), [0x0a, 3, 0x0a, 1, 1]);
    assert_eq!(v1::CheckCodeReply { accepted: None }.encode_to_vec(), Vec::<u8>::new());
}

#[test]
fn a_description_says_whether_the_user_has_a_totp_secret() {
    let described = v1::DescribeReply { has_totp: true, ..v1::DescribeReply::default() };
    assert_eq!(described.encode_to_vec(), [0x20, 1]);
}

#[test]
fn a_profile_and_a_white_pages_record_keep_every_field() {
    round_trip(&v1::GetProfileReply {
        profile: Some(v1::Profile {
            callsign: "KZ2X".into(),
            name: b"Ren\xE9".into(),
            homebbs: "N7LEM.WA.USA.NOAM".into(),
            qth: b"Montr\xE9al".into(),
            zip: "98101".into(),
            expert: true,
            page_length: 24,
            last_connected: Some(SINCE),
            created: Some(SINCE),
            connects: 3,
            hier: Some("N7LEM.#WWA.WA.USA.NOAM".into()),
        }),
    });
    round_trip(&v1::LookUpReply {
        record: Some(v1::Record {
            callsign: "KZ2X".into(),
            name: b"Ren\xE9".into(),
            authority: v1::Authority::User.into(),
            changed: true,
            seen: 4,
            last_modified: Some(SINCE),
            last_seen: Some(SINCE),
            stated: Some(v1::Whereabouts {
                homebbs: "N7LEM".into(),
                qth: b"Montr\xE9al".into(),
                zip: "98101".into(),
            }),
            heard: Some(v1::Whereabouts::default()),
        }),
    });
}

#[test]
fn a_change_to_a_profile_tells_a_field_left_alone_from_a_field_set_to_nothing() {
    round_trip(&v1::ChangeProfileRequest {
        callsign: "KZ2X".into(),
        name: Some("Hiram".into()),
        homebbs: Some("N7LEM.WA.USA.NOAM".into()),
        qth: Some("Seattle".into()),
        zip: Some("98101".into()),
        page_length: Some(24),
        expert: Some(true),
        hier: Some("N7LEM.#WWA.WA.USA.NOAM".into()),
    });
    let alone = v1::ChangeProfileRequest { callsign: "KZ2X".into(), ..Default::default() };
    assert_eq!(alone.encode_to_vec(), [0x0a, 4, b'K', b'Z', b'2', b'X']);
    round_trip(&alone);
    let emptied = v1::ChangeProfileRequest {
        callsign: "KZ2X".into(),
        name: Some(Vec::new()),
        homebbs: Some(Vec::new()),
        qth: Some(Vec::new()),
        zip: Some(Vec::new()),
        page_length: Some(0),
        expert: Some(false),
        hier: Some(Vec::new()),
    };
    assert_eq!(
        emptied.encode_to_vec(),
        [
            0x0a, 4, b'K', b'Z', b'2', b'X', 0x12, 0, 0x1a, 0, 0x22, 0, 0x2a, 0, 0x30, 0, 0x38, 0,
            0x42, 0
        ]
    );
    round_trip(&emptied);
}

#[test]
fn what_is_known_of_a_callsign_says_where_each_field_came_from() {
    assert_eq!(
        v1::FindKnownRequest { callsign: "KZ2X".into() }.encode_to_vec(),
        [0x0a, 4, b'K', b'Z', b'2', b'X']
    );
    let said = |value: &[u8], source: v1::Source| {
        Some(v1::Said { value: value.into(), source: source.into() })
    };
    round_trip(&v1::FindKnownReply {
        known: Some(v1::Known {
            callsign: "KZ2X".into(),
            name: said(b"Hiram", v1::Source::Profile),
            homebbs: said(b"N7LEM.WA.USA.NOAM", v1::Source::WhitePages),
            qth: said(b"Seattle", v1::Source::Profile),
            zip: said(b"98101", v1::Source::WhitePages),
            hier: Some("N7LEM.#WWA.WA.USA.NOAM".into()),
        }),
    });
    round_trip(&v1::FindKnownReply {
        known: Some(v1::Known { callsign: "KZ2X".into(), ..v1::Known::default() }),
    });
    assert_eq!(v1::FindKnownReply { known: None }.encode_to_vec(), Vec::<u8>::new());
}

#[test]
fn the_services_are_named_in_their_package() {
    assert_eq!(v1::sessions_server::SERVICE_NAME, "user.v1.Sessions");
    assert_eq!(v1::accounts_server::SERVICE_NAME, "user.v1.Accounts");
    assert_eq!(v1::profiles_server::SERVICE_NAME, "user.v1.Profiles");
    assert_eq!(v1::white_pages_server::SERVICE_NAME, "user.v1.WhitePages");
}
