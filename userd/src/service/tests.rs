// SPDX-License-Identifier: ISC

use rand::SeedableRng;
use rand::rngs::StdRng;
use tonic::{Code, Request, Status};
use urf::types::crypto::srp;
use urf::types::station::testing::who;
use urf::types::user::Profile;
use urf::types::user::testing::NOW;
use user_api::v1;
use user_api::v1::accounts_client::AccountsClient;
use user_api::v1::accounts_server::Accounts as _;
use user_api::v1::log_in_reply::Answer;
use user_api::v1::profiles_client::ProfilesClient;
use user_api::v1::white_pages_client::WhitePagesClient;

use super::accounts::Accounts;
use crate::identity::{CHALLENGE_TTL, Local, store};
use crate::test_util::password_hash;
use userd_client::auth::Role;
use userd_client::wire;

fn accounts() -> Accounts {
    let identity = Local::with_rng(store::Handle::in_memory(), StdRng::seed_from_u64(1));
    Accounts { identity, password_hash: password_hash() }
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
    let client = srp::ClientSession::new(
        &mut StdRng::seed_from_u64(2),
        callsign.as_bytes(),
        password.as_bytes(),
    );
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

struct Raw {
    runtime: tokio::runtime::Runtime,
    channel: tonic::transport::Channel,
}

fn raw() -> Raw {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let socket = crate::test_util::socket();
    let channel = runtime.block_on(async {
        socket.set_nonblocking(true).unwrap();
        urf::dial::over(tokio::net::UnixStream::from_std(socket).unwrap())
    });
    Raw { runtime, channel }
}

fn refused<T: std::fmt::Debug>(reply: Result<T, Status>) -> String {
    let status = reply.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    status.message().to_owned()
}

#[test]
fn a_malformed_request_about_an_account_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw();
    let mut accounts = AccountsClient::new(channel);
    let nobody = || "not a call".to_owned();
    let not_a_callsign = "callsign: \"not a call\" is not a callsign";
    let request = v1::LogInRequest { callsign: nobody(), password: "x".into() };
    assert_eq!(refused(runtime.block_on(accounts.log_in(request))), not_a_callsign);
    let request = v1::ChallengeRequest { callsign: nobody() };
    assert_eq!(refused(runtime.block_on(accounts.challenge(request))), not_a_callsign);
    let request = v1::SetPasswordRequest { callsign: nobody(), password: "x".into() };
    assert_eq!(refused(runtime.block_on(accounts.set_password(request))), not_a_callsign);
    let request = v1::GrantRequest { callsign: "KZ2X".into(), role: 0 };
    assert_eq!(refused(runtime.block_on(accounts.grant(request))), "role: is absent");
    let request = v1::RevokeRequest { callsign: "KZ2X".into(), role: 9 };
    assert_eq!(refused(runtime.block_on(accounts.revoke(request))), "role: is absent");
    let request = v1::SetFlagsRequest { callsign: "KZ2X".into(), flags: vec![2, 9] };
    assert_eq!(refused(runtime.block_on(accounts.set_flags(request))), "flags[1]: 9 names no flag");
}

#[test]
fn a_malformed_request_about_a_profile_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw();
    let mut profiles = ProfilesClient::new(channel);
    let profile = || wire::profile(&Profile::new(&who("KZ2X"), NOW));
    for (profile, why) in [
        (None, "profile: is absent"),
        (
            Some(v1::Profile { callsign: String::new(), ..profile() }),
            "profile.callsign: \"\" is not a callsign",
        ),
        (
            Some(v1::Profile { page_length: 70_000, ..profile() }),
            "profile.page_length: 70000 is more than 65535",
        ),
        (Some(v1::Profile { created: None, ..profile() }), "profile.created: is absent"),
    ] {
        let reply = runtime.block_on(profiles.put(v1::PutProfileRequest { profile }));
        assert_eq!(refused(reply), why);
    }
    let request = v1::GetOrCreateProfileRequest { callsign: "KZ2X".into(), now: None };
    assert_eq!(refused(runtime.block_on(profiles.get_or_create(request))), "now: is absent");
    let request = v1::KnownByRequest { query: None };
    assert_eq!(refused(runtime.block_on(profiles.known_by(request))), "query: is absent");
}

#[test]
fn a_malformed_white_pages_update_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw();
    let mut white_pages = WhitePagesClient::new(channel);
    let update = v1::UpdateRequest {
        callsign: "KZ2X".into(),
        authority: v1::Authority::User.into(),
        at: Some(wire::timestamp(NOW)),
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
    assert!(client.auth.is_sysop(&who("KZ2X")).await);
    assert!(!client.auth.is_sysop(&who("K1ABC")).await);
}

#[test]
fn a_login_after_the_last_that_can_be_counted_leaves_the_count_as_it_is() {
    let profiles = crate::test_util::served().client.profiles;
    let full = Profile {
        connects_in: u32::MAX,
        last_connected: Some(NOW),
        ..Profile::new(&who("KZ2X"), NOW)
    };
    profiles.put(&full).unwrap();
    profiles.record_login(&who("KZ2X"), NOW).unwrap();
    assert_eq!(profiles.all_profiles().unwrap(), [full]);
}
