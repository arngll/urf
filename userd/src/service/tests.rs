// SPDX-License-Identifier: ISC

use bstr::{BString, ByteSlice};
use rand::SeedableRng;
use rand::rngs::StdRng;
use tonic::Request;
use urf::station;
use urf::station::testing::who;
use urf::stationd::testing::serving::{Raw, raw, refused};
use urf::time::Clock;
use urf_mail::{ha, message};
use user_api::v1;
use user_api::v1::accounts_client::AccountsClient;
use user_api::v1::accounts_server::Accounts as _;
use user_api::v1::log_in_reply::Answer;
use user_api::v1::profiles_client::ProfilesClient;
use user_api::v1::white_pages_client::WhitePagesClient;
use userd_client::profile::testing::NOW;
use userd_client::profile::{Change, Known, Profile, Query, Said, Source};
use userd_client::srp;
use userd_client::wp::{Record, Type, UpdateInfo};

use super::accounts::Accounts;
use crate::identity::totp::Secret;
use crate::identity::{CHALLENGE_TTL, Local, store};
use crate::test_util::{password_hash, socket};
use userd_client::Client;
use userd_client::auth::Role;

fn accounts() -> Accounts {
    accounts_in(store::Handle::in_memory())
}

fn accounts_in(store: store::Handle) -> Accounts {
    let identity = Local::with_rng(store, StdRng::seed_from_u64(1));
    Accounts { identity, password_hash: password_hash(), clock: Clock::fixed(NOW) }
}

async fn has_password(accounts: &Accounts, callsign: &str, password: &str) {
    let request =
        v1::SetPasswordRequest { callsign: callsign.into(), password: password.to_owned() };
    accounts.set_password(Request::new(request)).await.unwrap();
}

async fn logged_in(accounts: &Accounts, callsign: &str, password: &str) -> Option<Answer> {
    let request = v1::LogInRequest { callsign: callsign.into(), password: password.to_owned() };
    accounts.log_in(Request::new(request)).await.unwrap().into_inner().answer
}

const WRONG_PASSWORD: Option<Answer> =
    Some(Answer::Refused(v1::LogInRefusal::WrongPassword as i32));

#[tokio::test]
async fn a_login_is_answered_with_what_was_proven_or_why_not() {
    let accounts = accounts();
    has_password(&accounts, "K1ABC", "hunter2").await;
    let proven = |roles| Some(Answer::LoggedIn(v1::LoggedIn { callsign: "K1ABC".into(), roles }));
    assert_eq!(logged_in(&accounts, "K1ABC", "hunter2").await, proven(vec![]));
    assert_eq!(logged_in(&accounts, "k1abc", "hunter2").await, proven(vec![]));
    assert_eq!(logged_in(&accounts, "K1ABC", "hunter3").await, WRONG_PASSWORD);
    assert_eq!(logged_in(&accounts, "K1ABC", "").await, WRONG_PASSWORD);
    assert_eq!(logged_in(&accounts, "W1AW", "hunter2").await, WRONG_PASSWORD);

    let sysop = v1::GrantRequest { callsign: "K1ABC".into(), role: v1::Role::Sysop.into() };
    accounts.grant(Request::new(sysop)).await.unwrap();
    assert_eq!(
        logged_in(&accounts, "K1ABC", "hunter2").await,
        proven(vec![v1::Role::Sysop as i32])
    );

    let disabled =
        v1::SetFlagsRequest { callsign: "K1ABC".into(), flags: vec![v1::Flag::Disabled.into()] };
    accounts.set_flags(Request::new(disabled)).await.unwrap();
    let refused = Some(Answer::Refused(v1::LogInRefusal::Disabled as i32));
    assert_eq!(logged_in(&accounts, "K1ABC", "hunter2").await, refused);
    assert_eq!(logged_in(&accounts, "K1ABC", "hunter3").await, refused);
}

struct Proof {
    request: v1::ProveRequest,
    proved: srp::Proved,
}

async fn proof(accounts: &Accounts, callsign: &str, password: &str) -> Proof {
    let request = v1::ChallengeRequest { callsign: callsign.to_owned() };
    let challenge = accounts.challenge(Request::new(request)).await.unwrap().into_inner();
    let v1::Challenge { salt, public_ephemeral, token } = challenge.challenge.unwrap();
    let client =
        srp::ClientSession::new(&mut StdRng::seed_from_u64(2), &who(callsign), password.as_bytes());
    let a_pub = client.public_ephemeral().to_vec();
    let (proof, proved) = client.process_challenge(&salt, &public_ephemeral).unwrap();
    let request = v1::ProveRequest { token, public_ephemeral: a_pub, proof, session_key: false };
    Proof { request, proved }
}

async fn proven(accounts: &Accounts, request: v1::ProveRequest) -> Option<v1::Proven> {
    accounts.prove(Request::new(request)).await.unwrap().into_inner().proven
}

#[tokio::test]
async fn a_challenge_is_proven_once_and_the_key_is_sent_only_when_it_is_asked_for() {
    let accounts = accounts();
    has_password(&accounts, "K1ABC", "hunter2").await;

    let Proof { request, proved } = proof(&accounts, "K1ABC", "hunter2").await;
    let answer = proven(&accounts, request.clone()).await.unwrap();
    proved.verify_server(&answer.server_proof).unwrap();
    assert_eq!((answer.roles, answer.session_key), (vec![], None));
    assert_eq!(proven(&accounts, request).await, None, "a state is used once");

    let Proof { request, proved } = proof(&accounts, "K1ABC", "hunter2").await;
    let request = v1::ProveRequest { session_key: true, ..request };
    let answer = proven(&accounts, request).await.unwrap();
    assert_eq!(answer.session_key.as_deref(), Some(proved.session_key()));
}

#[tokio::test]
async fn a_proof_of_the_wrong_password_uses_the_challenge_up() {
    let accounts = accounts();
    has_password(&accounts, "K1ABC", "hunter2").await;
    let Proof { request: right, .. } = proof(&accounts, "K1ABC", "hunter2").await;
    let wrong = v1::ProveRequest { proof: vec![0; 32], ..right.clone() };
    assert_eq!(proven(&accounts, wrong).await, None);
    assert_eq!(proven(&accounts, right).await, None);
}

#[tokio::test]
async fn a_token_no_challenge_has_proves_nothing() {
    let accounts = accounts();
    let request = v1::ProveRequest { token: 7, ..v1::ProveRequest::default() };
    assert_eq!(proven(&accounts, request).await, None);
}

#[tokio::test(start_paused = true)]
async fn a_challenge_not_answered_in_time_proves_nothing() {
    let accounts = accounts();
    has_password(&accounts, "K1ABC", "hunter2").await;
    let Proof { request, .. } = proof(&accounts, "K1ABC", "hunter2").await;
    tokio::time::advance(CHALLENGE_TTL).await;
    assert_eq!(proven(&accounts, request).await, None);
}

#[tokio::test]
async fn a_user_with_no_password_is_given_no_challenge() {
    let request = v1::ChallengeRequest { callsign: "W1AW".into() };
    let reply = accounts().challenge(Request::new(request)).await.unwrap().into_inner();
    assert_eq!(reply, v1::ChallengeReply { challenge: None });
}

#[tokio::test]
async fn a_code_is_answered_once_with_the_roles_of_the_user_who_gave_it() {
    let store = store::Handle::in_memory();
    store.set_totp(&who("K1ABC"), &Secret::from(*b"12345678901234567890")).unwrap();
    let accounts = accounts_in(store);
    let sysop = v1::GrantRequest { callsign: "K1ABC".into(), role: v1::Role::Sysop.into() };
    accounts.grant(Request::new(sysop)).await.unwrap();
    let checked = async |callsign: &str, code: &str| {
        let request = v1::CheckCodeRequest { callsign: callsign.into(), code: code.into() };
        accounts.check_code(Request::new(request)).await.unwrap().into_inner().accepted
    };
    assert_eq!(checked("W1AW", "921300").await, None, "W1AW has no secret");
    let sysop = Some(v1::Accepted { roles: vec![v1::Role::Sysop as i32] });
    assert_eq!(checked("K1ABC", "921300").await, sysop);
    assert_eq!(checked("K1ABC", "921300").await, None, "a code is used once");
}

#[tokio::test]
async fn a_right_code_straight_after_a_wrong_one_is_answered_as_a_wrong_one_is() {
    let store = store::Handle::in_memory();
    store.set_totp(&who("K1ABC"), &Secret::from(*b"12345678901234567890")).unwrap();
    let accounts = accounts_in(store);
    let checked = async |code: &str| {
        let request = v1::CheckCodeRequest { callsign: "K1ABC".into(), code: code.into() };
        accounts.check_code(Request::new(request)).await.unwrap().into_inner()
    };
    assert_eq!(checked("136087").await, v1::CheckCodeReply { accepted: None });
    assert_eq!(checked("921300").await, v1::CheckCodeReply { accepted: None });
}

#[test]
fn a_malformed_request_about_an_account_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut accounts = AccountsClient::new(channel);
    let nobody = || "not a call".to_owned();
    let not_a_callsign = "callsign: \"not a call\" is not a callsign";
    let request = v1::LogInRequest { callsign: nobody(), password: "x".into() };
    assert_eq!(refused(runtime.block_on(accounts.log_in(request))), not_a_callsign);
    let request = v1::ChallengeRequest { callsign: nobody() };
    assert_eq!(refused(runtime.block_on(accounts.challenge(request))), not_a_callsign);
    let request = v1::SetPasswordRequest { callsign: nobody(), password: "x".into() };
    assert_eq!(refused(runtime.block_on(accounts.set_password(request))), not_a_callsign);
    let request = v1::CheckCodeRequest { callsign: nobody(), code: "921300".into() };
    assert_eq!(refused(runtime.block_on(accounts.check_code(request))), not_a_callsign);
    let request = v1::CheckCodeRequest { callsign: "KZ2X".into(), code: "92130".into() };
    assert_eq!(
        refused(runtime.block_on(accounts.check_code(request))),
        "code: \"92130\" is not six digits"
    );
    let request = v1::GrantRequest { callsign: "KZ2X".into(), role: 0 };
    assert_eq!(refused(runtime.block_on(accounts.grant(request))), "role: is absent");
    let request = v1::RevokeRequest { callsign: "KZ2X".into(), role: 9 };
    assert_eq!(refused(runtime.block_on(accounts.revoke(request))), "role: is absent");
    let request = v1::SetFlagsRequest { callsign: "KZ2X".into(), flags: vec![2, 9] };
    assert_eq!(refused(runtime.block_on(accounts.set_flags(request))), "flags[1]: 9 names no flag");
}

#[test]
fn a_malformed_request_about_a_profile_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut profiles = ProfilesClient::new(channel);
    let change = || v1::ChangeProfileRequest { callsign: "KZ2X".into(), ..Default::default() };
    for (request, why) in [
        (
            v1::ChangeProfileRequest { callsign: String::new(), ..change() },
            "callsign: \"\" is not a callsign",
        ),
        (
            v1::ChangeProfileRequest { homebbs: Some(" ".into()), ..change() },
            "homebbs: \" \" is not a BBS",
        ),
        (
            v1::ChangeProfileRequest { hier: Some("KZ2X.AMPR.ORG".into()), ..change() },
            "hier: \"KZ2X.AMPR.ORG\" is not a hierarchical address",
        ),
        (
            v1::ChangeProfileRequest { page_length: Some(70_000), ..change() },
            "page_length: 70000 is more than 65535",
        ),
    ] {
        assert_eq!(refused(runtime.block_on(profiles.change(request))), why);
    }
    let request = v1::GetProfileRequest { callsign: "KZ2X".into() };
    let reply = runtime.block_on(profiles.get(request)).unwrap().into_inner();
    assert_eq!(reply, v1::GetProfileReply { profile: None }, "a change refused makes no profile");
    let request = v1::FindKnownRequest { callsign: "not a call".into() };
    assert_eq!(
        refused(runtime.block_on(profiles.find_known(request))),
        "callsign: \"not a call\" is not a callsign"
    );
    let request = v1::KnownByRequest { query: None };
    assert_eq!(refused(runtime.block_on(profiles.known_by(request))), "query: is absent");
}

#[test]
fn a_malformed_white_pages_update_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut white_pages = WhitePagesClient::new(channel);
    let update = v1::UpdateRequest {
        callsign: "KZ2X".into(),
        authority: v1::Authority::User.into(),
        at: Some(urf::time::wire_timestamp(NOW)),
        ..v1::UpdateRequest::default()
    };
    for (request, why) in [
        (v1::UpdateRequest { authority: 0, ..update.clone() }, "authority: is absent"),
        (v1::UpdateRequest { authority: 9, ..update.clone() }, "authority: is absent"),
        (v1::UpdateRequest { at: None, ..update.clone() }, "at: is absent"),
        (
            v1::UpdateRequest { homebbs: Some(" ".into()), ..update.clone() },
            "homebbs: \" \" is not a BBS",
        ),
    ] {
        assert_eq!(refused(runtime.block_on(white_pages.update(request))), why);
    }
    assert!(runtime.block_on(white_pages.update(update)).unwrap().into_inner().accepted);
}

#[tokio::test]
async fn the_service_answers_its_client() {
    let client = crate::test_util::served().client;
    client.auth.grant(&who("KZ2X"), Role::Sysop).await.unwrap();
    assert!(client.auth.describe(&who("KZ2X")).await.unwrap().is_sysop());
    assert!(!client.auth.describe(&who("K1ABC")).await.unwrap().is_sysop());

    client.auth.grant(&who("K1ABC"), Role::TrafficHandler).await.unwrap();
    let handler = client.auth.describe(&who("K1ABC")).await.unwrap();
    assert_eq!(handler.roles, Role::TrafficHandler.into());
    assert!(!handler.is_sysop());
}

fn at(text: &str) -> message::At {
    message::At::new(text).unwrap()
}

fn hier(text: &str) -> ha::Bbs {
    ha::Bbs::new(text).unwrap()
}

fn users() -> Client {
    crate::test_util::served().client
}

#[tokio::test]
async fn a_change_to_the_home_bbs_leaves_the_rest_of_the_profile_as_it_was() {
    let profiles = users().profiles;
    let everything = Change {
        name: Some("Hiram".into()),
        homebbs: Some(Some(at("W1AW.AMPR.ORG"))),
        hier: Some(Some(hier("W1AW.CT.USA.NOAM"))),
        qth: Some("Newington".into()),
        zip: Some("06111".into()),
        page_len: Some(24),
        expert: Some(true),
    };
    profiles.change(&who("KZ2X"), &everything).await.unwrap();
    profiles.change(&who("KZ2X"), &homed("N7LEM.AMPR.ORG")).await.unwrap();
    let expected = Profile {
        name: "Hiram".into(),
        homebbs: Some(at("N7LEM.AMPR.ORG")),
        hier: Some(hier("W1AW.CT.USA.NOAM")),
        qth: "Newington".into(),
        zip: "06111".into(),
        page_len: 24,
        expert: true,
        ..Profile::new(&who("KZ2X"), NOW)
    };
    assert_eq!(profiles.get(&who("KZ2X")).await.unwrap(), Some(expected));
}

#[tokio::test]
async fn a_field_set_to_nothing_is_cleared_in_the_profile_and_kept_in_the_white_pages() {
    let Client { profiles, wp, .. } = users();
    let given = Change {
        name: Some("Hiram".into()),
        homebbs: Some(Some(at("W1AW"))),
        hier: Some(Some(hier("W1AW.CT.USA.NOAM"))),
        qth: Some("Newington".into()),
        zip: Some("06111".into()),
        page_len: Some(24),
        expert: Some(true),
    };
    profiles.change(&who("KZ2X"), &given).await.unwrap();
    let emptied = Change {
        name: Some(BString::default()),
        homebbs: Some(None),
        hier: Some(None),
        qth: Some(BString::default()),
        zip: Some(BString::default()),
        page_len: Some(0),
        expert: Some(false),
    };
    profiles.change(&who("KZ2X"), &emptied).await.unwrap();
    assert_eq!(
        profiles.get(&who("KZ2X")).await.unwrap(),
        Some(Profile { page_len: 0, ..Profile::new(&who("KZ2X"), NOW) })
    );
    let kept = Record {
        name: "Hiram".into(),
        wp_type: Type::User,
        changed: true,
        seen_count: 2,
        last_modified: Some(NOW),
        last_seen: Some(NOW),
        first_homebbs: Some(at("W1AW.CT.USA.NOAM")),
        second_homebbs: Some(at("W1AW.CT.USA.NOAM")),
        first_qth: "Newington".into(),
        second_qth: "Newington".into(),
        first_zip: "06111".into(),
        second_zip: "06111".into(),
        ..Record::new(who("KZ2X"))
    };
    assert_eq!(wp.lookup(&who("KZ2X")).await.unwrap(), Some(kept));
}

#[tokio::test]
async fn a_change_for_a_callsign_with_no_profile_makes_one_at_userds_time() {
    let profiles = users().profiles;
    profiles.change(&who("KZ2X"), &Change::default()).await.unwrap();
    assert_eq!(profiles.get(&who("KZ2X")).await.unwrap(), Some(Profile::new(&who("KZ2X"), NOW)));
}

#[tokio::test]
async fn a_change_to_how_the_user_sees_the_bbs_is_no_news_to_the_white_pages() {
    let Client { profiles, wp, .. } = users();
    let longer = Change { page_len: Some(48), expert: Some(true), ..Change::default() };
    profiles.change(&who("KZ2X"), &longer).await.unwrap();
    assert_eq!(
        profiles.get(&who("KZ2X")).await.unwrap(),
        Some(Profile { page_len: 48, expert: true, ..Profile::new(&who("KZ2X"), NOW) })
    );
    assert_eq!(wp.lookup(&who("KZ2X")).await.unwrap(), None);
}

fn named(name: &str) -> Change {
    Change { name: Some(name.into()), ..Change::default() }
}

fn homed(homebbs: &str) -> Change {
    Change { homebbs: Some(Some(at(homebbs))), ..Change::default() }
}

fn placed(address: Option<ha::Bbs>) -> Change {
    Change { hier: Some(address), ..Change::default() }
}

fn living_in(qth: &str) -> Change {
    Change { qth: Some(qth.into()), ..Change::default() }
}

fn zipped(zip: &str) -> Change {
    Change { zip: Some(zip.into()), ..Change::default() }
}

fn said_once(callsign: station::Callsign) -> Record {
    Record {
        wp_type: Type::User,
        changed: true,
        seen_count: 1,
        last_modified: Some(NOW),
        last_seen: Some(NOW),
        ..Record::new(callsign)
    }
}

async fn recorded_after(change: &Change) -> Option<Record> {
    let Client { profiles, wp, .. } = users();
    profiles.change(&who("KZ2X"), change).await.unwrap();
    wp.lookup(&who("KZ2X")).await.unwrap()
}

#[tokio::test]
async fn the_white_pages_take_a_name_from_the_user() {
    let expected = Record { name: "Hiram".into(), ..said_once(who("KZ2X")) };
    assert_eq!(recorded_after(&named("Hiram")).await, Some(expected));
}

#[tokio::test]
async fn the_white_pages_take_a_home_bbs_from_the_user_as_both_copies() {
    let expected = Record {
        first_homebbs: Some(at("W1AW.CT.USA.NOAM")),
        second_homebbs: Some(at("W1AW.CT.USA.NOAM")),
        ..said_once(who("KZ2X"))
    };
    assert_eq!(recorded_after(&homed("W1AW.CT.USA.NOAM")).await, Some(expected));
}

fn said_to_be_at(home: &str) -> Record {
    Record {
        first_homebbs: Some(at(home)),
        second_homebbs: Some(at(home)),
        ..said_once(who("KZ2X"))
    }
}

#[tokio::test]
async fn the_white_pages_take_the_hierarchical_address_and_not_the_home_bbs_given_with_it() {
    let both = Change {
        homebbs: Some(Some(at("KZ2X.AMPR.ORG"))),
        hier: Some(Some(hier("KZ2X.#EMA.MA.USA.NOAM"))),
        ..Change::default()
    };
    assert_eq!(recorded_after(&both).await, Some(said_to_be_at("KZ2X.#EMA.MA.USA.NOAM")));
}

#[tokio::test]
async fn the_white_pages_take_the_hierarchical_address_a_new_home_bbs_leaves_in_the_profile() {
    let Client { profiles, wp, .. } = users();
    let address = placed(Some(hier("KZ2X.#EMA.MA.USA.NOAM")));
    profiles.change(&who("KZ2X"), &address).await.unwrap();
    profiles.change(&who("KZ2X"), &homed("KZ2X.AMPR.ORG")).await.unwrap();
    assert_eq!(
        wp.lookup(&who("KZ2X")).await.unwrap(),
        Some(Record { seen_count: 2, ..said_to_be_at("KZ2X.#EMA.MA.USA.NOAM") })
    );
}

#[tokio::test]
async fn the_white_pages_take_the_home_bbs_when_the_hierarchical_address_is_removed() {
    let Client { profiles, wp, .. } = users();
    let address = placed(Some(hier("KZ2X.#EMA.MA.USA.NOAM")));
    profiles.change(&who("KZ2X"), &homed("KZ2X.AMPR.ORG")).await.unwrap();
    profiles.change(&who("KZ2X"), &address).await.unwrap();
    profiles.change(&who("KZ2X"), &placed(None)).await.unwrap();
    assert_eq!(
        wp.lookup(&who("KZ2X")).await.unwrap(),
        Some(Record { seen_count: 3, ..said_to_be_at("KZ2X.AMPR.ORG") })
    );
}

#[tokio::test]
async fn a_change_of_name_says_nothing_to_the_white_pages_of_where_the_user_is() {
    let Client { profiles, wp, .. } = users();
    let address = placed(Some(hier("KZ2X.#EMA.MA.USA.NOAM")));
    profiles.change(&who("KZ2X"), &address).await.unwrap();
    wp.update(&who("KZ2X"), Type::User, &heard(), NOW).await.unwrap();
    profiles.change(&who("KZ2X"), &named("Hiram")).await.unwrap();
    let record = wp.lookup(&who("KZ2X")).await.unwrap().unwrap();
    assert_eq!((record.name, record.first_homebbs), ("Hiram".into(), Some(at("VK2DOT"))));
}

#[tokio::test]
async fn the_white_pages_take_a_location_from_the_user_as_both_copies() {
    let expected = Record {
        first_qth: "Newington".into(),
        second_qth: "Newington".into(),
        ..said_once(who("KZ2X"))
    };
    assert_eq!(recorded_after(&living_in("Newington")).await, Some(expected));
}

#[tokio::test]
async fn the_white_pages_take_a_postal_code_from_the_user_as_both_copies() {
    let expected =
        Record { first_zip: "06111".into(), second_zip: "06111".into(), ..said_once(who("KZ2X")) };
    assert_eq!(recorded_after(&zipped("06111")).await, Some(expected));
}

fn heard() -> UpdateInfo {
    UpdateInfo {
        name: Some("Percy".into()),
        homebbs: Some(at("VK2DOT")),
        qth: Some("Sydney".into()),
        zip: Some("2000".into()),
    }
}

#[tokio::test]
async fn what_the_user_says_replaces_only_that_field_of_what_was_inferred() {
    let Client { profiles, wp, .. } = users();
    let earlier = NOW - jiff::SignedDuration::from_secs(60);
    wp.update(&who("KZ2X"), Type::Inferred, &heard(), earlier).await.unwrap();
    profiles.change(&who("KZ2X"), &homed("W1AW")).await.unwrap();
    let expected = Record {
        name: "Percy".into(),
        wp_type: Type::User,
        changed: true,
        seen_count: 2,
        last_modified: Some(NOW),
        last_seen: Some(NOW),
        first_homebbs: Some(at("W1AW")),
        second_homebbs: Some(at("W1AW")),
        first_qth: "Sydney".into(),
        second_qth: "Sydney".into(),
        first_zip: "2000".into(),
        second_zip: "2000".into(),
        ..Record::new(who("KZ2X"))
    };
    assert_eq!(wp.lookup(&who("KZ2X")).await.unwrap(), Some(expected));
}

#[tokio::test]
async fn a_newer_white_pages_record_refuses_a_change_that_the_profile_takes() {
    let Client { profiles, wp, .. } = users();
    let later = NOW + jiff::SignedDuration::from_secs(60);
    wp.update(&who("KZ2X"), Type::User, &heard(), later).await.unwrap();
    profiles.change(&who("KZ2X"), &homed("W1AW")).await.unwrap();
    assert_eq!(
        profiles.get(&who("KZ2X")).await.unwrap(),
        Some(Profile { homebbs: Some(at("W1AW")), ..Profile::new(&who("KZ2X"), NOW) })
    );
    let expected = Record {
        name: "Percy".into(),
        wp_type: Type::User,
        changed: true,
        seen_count: 2,
        last_modified: Some(later),
        last_seen: Some(later),
        first_homebbs: Some(at("VK2DOT")),
        second_homebbs: Some(at("VK2DOT")),
        first_qth: "Sydney".into(),
        second_qth: "Sydney".into(),
        first_zip: "2000".into(),
        second_zip: "2000".into(),
        ..Record::new(who("KZ2X"))
    };
    assert_eq!(wp.lookup(&who("KZ2X")).await.unwrap(), Some(expected));
}

#[tokio::test]
async fn a_callsign_is_known_by_its_profile_where_that_speaks_and_else_by_the_white_pages() {
    let Client { profiles, wp, .. } = users();
    let earlier = NOW - jiff::SignedDuration::from_secs(60);
    profiles.change(&who("KZ2X"), &named("Hiram")).await.unwrap();
    wp.update(&who("KZ2X"), Type::Inferred, &heard(), NOW).await.unwrap();
    wp.update(&who("W1AW"), Type::Inferred, &heard(), earlier).await.unwrap();

    let from_white_pages =
        |value: &str| Some(Said { value: value.into(), source: Source::WhitePages });
    let vk2dot = Some(Said { value: at("VK2DOT"), source: Source::WhitePages });
    let kz2x = Known {
        call: who("KZ2X"),
        name: Some(Said { value: "Hiram".into(), source: Source::Profile }),
        homebbs: vk2dot.clone(),
        hier: None,
        qth: from_white_pages("Sydney"),
        zip: from_white_pages("2000"),
    };
    let w1aw = Known {
        call: who("W1AW"),
        name: from_white_pages("Percy"),
        homebbs: vk2dot,
        hier: None,
        qth: from_white_pages("Sydney"),
        zip: from_white_pages("2000"),
    };
    assert_eq!(profiles.known(&who("KZ2X")).await.unwrap(), Some(kz2x.clone()));
    assert_eq!(profiles.known(&who("W1AW")).await.unwrap(), Some(w1aw.clone()));
    assert_eq!(profiles.known(&who("K1ABC")).await.unwrap(), None);
    assert_eq!(profiles.known_by(&Query::HomeBbs(at("VK2DOT"))).await.unwrap(), [kz2x, w1aw]);
}

#[tokio::test]
async fn the_directory_answers_by_callsign_by_home_bbs_and_by_area() {
    let Client { profiles, wp, .. } = users();
    let entered = async |call: &str, homebbs: &str, zip: &str| {
        let info = UpdateInfo {
            homebbs: message::At::new(homebbs),
            zip: Some(zip.into()),
            ..Default::default()
        };
        wp.update(&who(call), Type::User, &info, NOW).await.unwrap();
    };
    entered("K1ABC", "W1AW.CT.USA.NOAM", "06111").await;
    entered("N7LEM", "W1AW.CT.USA.NOAM", "98101").await;
    entered("VK2DOT", "VK2AAA.NSW.AUS.OC", "2000").await;
    let calls = async |query: Query| -> Vec<String> {
        let found = profiles.known_by(&query).await.unwrap();
        found.into_iter().map(|known| known.call.to_string()).collect()
    };

    assert_eq!(wp.lookup(&who("K1ABC")).await.unwrap().unwrap().first_zip, "06111");
    assert_eq!(wp.lookup(&who("K9ZZZ")).await.unwrap(), None);
    assert_eq!(
        calls(Query::HomeBbs(at("W1AW.CT.USA.NOAM"))).await,
        ["K1ABC", "N7LEM"],
        "the whole home BBS names the stations at it"
    );
    assert_eq!(
        calls(Query::HomeBbs(at("W1AW"))).await,
        ["K1ABC", "N7LEM"],
        "and so does the BBS callsign alone"
    );
    assert_eq!(
        calls(Query::HomeBbs(at("USA.NOAM"))).await,
        [] as [String; 0],
        "an area is not a home BBS: /AT asks for one BBS"
    );
    assert_eq!(
        calls(Query::Area("USA.NOAM".into())).await,
        ["K1ABC", "N7LEM"],
        "/HOME asks for an area"
    );
    assert_eq!(
        calls(Query::Area("OC".into())).await,
        ["VK2DOT"],
        "a continent is an area like any other"
    );
    assert_eq!(calls(Query::Zip("2000".into())).await, ["VK2DOT"]);
    assert_eq!(calls(Query::Zip("99999".into())).await, [] as [String; 0]);
}

#[tokio::test]
async fn a_station_is_found_by_its_home_bbs_and_by_its_hierarchical_address() {
    let profiles = users().profiles;
    let both = Change {
        homebbs: Some(Some(at("KZ2X.AMPR.ORG"))),
        hier: Some(Some(hier("W1AW.#EMA.MA.USA.NOAM"))),
        ..Change::default()
    };
    profiles.change(&who("KZ2X"), &both).await.unwrap();
    let kz2x = Known {
        call: who("KZ2X"),
        name: None,
        homebbs: Some(Said { value: at("KZ2X.AMPR.ORG"), source: Source::Profile }),
        hier: Some(hier("W1AW.#EMA.MA.USA.NOAM")),
        qth: None,
        zip: None,
    };
    for query in [
        Query::HomeBbs(at("KZ2X")),
        Query::HomeBbs(at("KZ2X.AMPR.ORG")),
        Query::HomeBbs(at("W1AW")),
        Query::HomeBbs(at("W1AW.#EMA.MA.USA.NOAM")),
        Query::Area("AMPR.ORG".into()),
        Query::Area("MA.USA.NOAM".into()),
    ] {
        assert_eq!(
            profiles.known_by(&query).await.unwrap(),
            std::slice::from_ref(&kz2x),
            "{query:?}"
        );
    }
    assert_eq!(profiles.known_by(&Query::Area("EU".into())).await.unwrap(), []);
}

#[tokio::test]
async fn the_directory_answers_from_profiles_before_the_white_pages() {
    let Client { profiles, .. } = users();
    profiles.change(&who("K1ABC"), &homed("KZ2X")).await.unwrap();
    profiles.change(&who("K1ABC"), &named("Dan")).await.unwrap();

    let found = profiles.known_by(&Query::HomeBbs(at("KZ2X"))).await.unwrap();
    assert_eq!(found.len(), 1, "the station said so itself: {found:?}");
    assert_eq!(found[0].call, who("K1ABC"));
    assert_eq!(found[0].name, Some(Said { value: "Dan".into(), source: Source::Profile }));
    assert_eq!(profiles.known(&who("K1ABC")).await.unwrap().as_ref(), Some(&found[0]));
}

#[tokio::test]
async fn what_a_user_says_of_themselves_is_kept_and_found_octet_for_octet() {
    let Client { profiles, wp, .. } = users();
    let home = message::At::new(b"M\xDCLLER.BY.DEU.EU").unwrap();
    let said = Change {
        name: Some(b"Ren\xE9".into()),
        homebbs: Some(Some(home.clone())),
        qth: Some(b"M\xFCnchen".into()),
        zip: Some(b"\xFC8".into()),
        ..Change::default()
    };
    profiles.change(&who("KZ2X"), &said).await.unwrap();

    let profile = profiles.get(&who("KZ2X")).await.unwrap().unwrap();
    assert_eq!(
        (profile.name, profile.homebbs, profile.qth, profile.zip),
        (b"Ren\xE9".into(), Some(home.clone()), b"M\xFCnchen".into(), b"\xFC8".into())
    );
    let record = wp.lookup(&who("KZ2X")).await.unwrap().unwrap();
    assert_eq!(
        (record.name, record.first_homebbs, record.first_qth, record.first_zip),
        (b"Ren\xE9".into(), Some(home), b"M\xFCnchen".into(), b"\xFC8".into())
    );

    let found = async |query: Query| -> Vec<BString> {
        let found = profiles.known_by(&query).await.unwrap();
        found.into_iter().filter_map(|known| known.name).map(|name| name.value).collect()
    };
    let home_bbs = |home: &[u8]| Query::HomeBbs(message::At::new(home).unwrap());
    assert_eq!(found(home_bbs(b"M\xDCLLER.BY.DEU.EU")).await, [b"Ren\xE9".as_bstr()]);
    assert_eq!(found(home_bbs(b"m\xDCller")).await, [b"Ren\xE9".as_bstr()]);
    assert_eq!(found(Query::Area("deu.eu".into())).await, [b"Ren\xE9".as_bstr()]);
    assert_eq!(found(Query::Zip(b"\xFC8".into())).await, [b"Ren\xE9".as_bstr()]);
    assert_eq!(found(Query::Zip(b"\xE48".into())).await, [""; 0]);
}
