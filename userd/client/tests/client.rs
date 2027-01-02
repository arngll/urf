// SPDX-License-Identifier: ISC

use std::ops::ControlFlow;
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use rand::SeedableRng;
use rand::rngs::StdRng;
use urf::calls;
use urf::dial::Address;
use urf::station::testing::who;
use urf::transport::Protocol;
use urf_mail::{ha, message};
use userd::identity::totp::Secret;
use userd::test_util::{Served, client_withholding, listening, served, withholding};
use userd_client::auth::{Challenge, Flags, Login, Refused, Role};
use userd_client::profile::testing::NOW;
use userd_client::sessions::{Opened, Opening, Terminal};
use userd_client::srp;
use userd_client::{Checked, Client, Error, PasswordLogin, WriteError, profile, wp};

const BOUND: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_password_logs_its_user_in_and_nobody_else() {
    let auth = served().client.auth;
    auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    assert_eq!(auth.log_in("TEST", &who("K1ABC"), "hunter2").await.unwrap(), Ok(Login::default()));
    assert_eq!(
        auth.log_in("TEST", &who("K1ABC"), "nope").await.unwrap(),
        Err(Refused::WrongPassword)
    );
    assert_eq!(
        auth.log_in("TEST", &who("W1AW"), "hunter2").await.unwrap(),
        Err(Refused::WrongPassword)
    );

    auth.grant(&who("K1ABC"), Role::Sysop).await.unwrap();
    assert_eq!(
        auth.log_in("TEST", &who("K1ABC"), "hunter2").await.unwrap(),
        Ok(Login { roles: Role::Sysop.into() })
    );
    auth.revoke(&who("K1ABC"), Role::Sysop).await.unwrap();
    assert!(!auth.describe(&who("K1ABC")).await.unwrap().is_sysop());

    auth.grant(&who("K1ABC"), Role::TrafficHandler).await.unwrap();
    assert_eq!(
        auth.log_in("TEST", &who("K1ABC"), "hunter2").await.unwrap(),
        Ok(Login { roles: Role::TrafficHandler.into() })
    );

    auth.set_flags(&who("K1ABC"), Flags::DISABLED).await.unwrap();
    assert_eq!(auth.flags(&who("K1ABC")).await.unwrap(), Flags::DISABLED);
    assert_eq!(
        auth.log_in("TEST", &who("K1ABC"), "hunter2").await.unwrap(),
        Err(Refused::Disabled)
    );
    auth.set_flags(&who("K1ABC"), Flags::KEY_ONLY).await.unwrap();
    assert_eq!(auth.flags(&who("K1ABC")).await.unwrap(), Flags::KEY_ONLY);

    assert!(auth.describe(&who("K1ABC")).await.unwrap().has_password);
    auth.set_password(&who("K1ABC"), "").await.unwrap();
    assert!(!auth.describe(&who("K1ABC")).await.unwrap().has_password);
    assert_eq!(auth.log_in("TEST", &who("K1ABC"), "").await.unwrap(), Err(Refused::WrongPassword));
}

#[tokio::test]
async fn the_right_password_logs_a_connection_in_with_the_roles_of_the_user() {
    let auth = served().client.auth;
    auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    auth.grant(&who("K1ABC"), Role::Sysop).await.unwrap();
    let mut login = PasswordLogin::new(auth, "TEST");
    assert_eq!(
        login.check(&who("K1ABC"), "hunter2").await,
        Checked::LoggedIn(Login { roles: Role::Sysop.into() })
    );
}

#[tokio::test(start_paused = true)]
async fn the_tenth_wrong_password_of_a_connection_is_refused_and_ends_it() {
    let auth = served().client.auth;
    auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let mut login = PasswordLogin::new(auth, "TEST");
    let start = tokio::time::Instant::now();
    for _ in 0..9 {
        assert_eq!(
            login.check(&who("K1ABC"), "wrong").await,
            Checked::Refused(ControlFlow::Continue(()))
        );
    }
    assert_eq!(start.elapsed(), Duration::from_secs(105));
    assert_eq!(login.check(&who("K1ABC"), "wrong").await, Checked::Refused(ControlFlow::Break(())));
    assert_eq!(start.elapsed(), Duration::from_secs(105));
}

#[tokio::test(start_paused = true)]
async fn a_disabled_user_and_a_name_that_is_no_callsign_count_as_wrong_passwords_do() {
    let auth = served().client.auth;
    auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    auth.set_password(&who("W1AW"), "hunter2").await.unwrap();
    auth.set_flags(&who("W1AW"), Flags::DISABLED).await.unwrap();
    let mut login = PasswordLogin::new(auth, "TEST");
    let start = tokio::time::Instant::now();
    let refused = Checked::Refused(ControlFlow::Continue(()));
    assert_eq!(login.check(&who("K1ABC"), "wrong").await, refused);
    assert_eq!(login.check(&who("W1AW"), "hunter2").await, refused);
    assert_eq!(login.refuse().await, ControlFlow::Continue(()));
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(login.refuse().await, ControlFlow::Continue(()));
    assert_eq!(start.elapsed(), Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn a_login_that_succeeds_ends_the_count_of_failed_ones() {
    let auth = served().client.auth;
    auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let mut login = PasswordLogin::new(auth, "TEST");
    let start = tokio::time::Instant::now();
    let refused = Checked::Refused(ControlFlow::Continue(()));
    for _ in 0..4 {
        assert_eq!(login.check(&who("K1ABC"), "wrong").await, refused);
    }
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(login.check(&who("K1ABC"), "hunter2").await, Checked::LoggedIn(Login::default()));
    for _ in 0..3 {
        assert_eq!(login.check(&who("K1ABC"), "wrong").await, refused);
    }
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(login.check(&who("K1ABC"), "wrong").await, refused);
    assert_eq!(start.elapsed(), Duration::from_secs(10));
}

#[tokio::test(start_paused = true)]
async fn a_login_that_userd_does_not_answer_is_not_counted_as_a_failed_one() {
    let (client, _asked) = client_withholding(&["LogIn"]);
    let mut login = PasswordLogin::new(client.auth, "TEST");
    let start = tokio::time::Instant::now();
    for _ in 0..3 {
        assert_eq!(login.check(&who("K1ABC"), "hunter2").await, Checked::Unanswered);
    }
    assert_eq!(start.elapsed(), Duration::from_secs(15));
    assert_eq!(login.refuse().await, ControlFlow::Continue(()));
    assert_eq!(start.elapsed(), Duration::from_secs(15));
}

#[tokio::test]
async fn the_ssh_keys_set_are_the_keys_read() {
    let auth = served().client.auth;
    assert_eq!(auth.ssh_keys(&who("K1ABC")).await.unwrap(), "");
    auth.set_ssh_keys(&who("K1ABC"), "ssh-ed25519 AAAA one\nssh-ed25519 BBBB two").await.unwrap();
    assert_eq!(
        auth.ssh_keys(&who("K1ABC")).await.unwrap(),
        "ssh-ed25519 AAAA one\nssh-ed25519 BBBB two"
    );
}

fn answer(challenge: &Challenge, password: &str) -> (Vec<u8>, Vec<u8>, srp::Proved) {
    let mut rng = StdRng::seed_from_u64(2);
    let client = srp::ClientSession::new(&mut rng, &who("K1ABC"), password.as_bytes());
    let a_pub = client.public_ephemeral().to_vec();
    let (m1, proved) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
    (a_pub, m1, proved)
}

#[tokio::test]
async fn an_srp_proof_says_whether_the_caller_is_sysop_and_only_a_keyed_one_has_the_key() {
    let auth = served().client.auth;
    auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    auth.grant(&who("K1ABC"), Role::Sysop).await.unwrap();

    let challenge = auth.challenge(&who("K1ABC")).await.unwrap().unwrap();
    let (a_pub, m1, proved) = answer(&challenge, "hunter2");
    let proven = auth.check_proof(challenge.token, &a_pub, &m1).await.unwrap().unwrap();
    proved.verify_server(&proven.server_proof).unwrap();
    assert_eq!(proven.roles, Role::Sysop.into());
    assert_eq!(auth.check_proof(challenge.token, &a_pub, &m1).await.unwrap(), None);

    let challenge = auth.challenge(&who("K1ABC")).await.unwrap().unwrap();
    let (a_pub, m1, proved) = answer(&challenge, "hunter2");
    let keyed = auth.finish_srp_keyed(challenge.token, &a_pub, &m1).await.unwrap().unwrap();
    proved.verify_server(&keyed.server_proof).unwrap();
    assert_eq!(keyed.session_key, proved.session_key());

    let challenge = auth.challenge(&who("K1ABC")).await.unwrap().unwrap();
    let (a_pub, m1, _) = answer(&challenge, "hunter3");
    assert_eq!(auth.check_proof(challenge.token, &a_pub, &m1).await.unwrap(), None);
    assert_eq!(auth.challenge(&who("W1AW")).await.unwrap(), None);
}

#[tokio::test]
async fn a_one_time_password_is_accepted_once_and_says_whether_the_caller_is_sysop() {
    let Served { client: Client { auth, .. }, stores } = served();
    assert!(!auth.describe(&who("K1ABC")).await.unwrap().has_totp);
    assert_eq!(auth.check_code(&who("K1ABC"), "276857".parse().unwrap()).await.unwrap(), None);

    stores.identity.set_totp(&who("K1ABC"), &Secret::from(*b"12345678901234567890")).unwrap();
    assert!(auth.describe(&who("K1ABC")).await.unwrap().has_totp);
    let checked =
        async |code: &str| auth.check_code(&who("K1ABC"), code.parse().unwrap()).await.unwrap();
    assert_eq!(checked("276857").await, Some(Login::default()));
    auth.grant(&who("K1ABC"), Role::Sysop).await.unwrap();
    assert_eq!(checked("921300").await, Some(Login { roles: Role::Sysop.into() }));
    assert_eq!(checked("921300").await, None);
}

#[tokio::test]
async fn a_profile_changed_is_the_profile_read_back() {
    let profiles = served().client.profiles;
    assert_eq!(profiles.get(&who("W1AW")).await.unwrap(), None);
    profiles.change(&who("W1AW"), &profile::Change::default()).await.unwrap();
    assert_eq!(
        profiles.get(&who("W1AW")).await.unwrap(),
        Some(profile::Profile::new(&who("W1AW"), NOW))
    );

    let change = profile::Change {
        name: Some("Hiram".into()),
        homebbs: Some(message::At::new("W1AW.AMPR.ORG")),
        hier: Some(ha::Bbs::new("W1AW.CT.USA.NOAM")),
        qth: Some("Newington".into()),
        zip: Some("06111".into()),
        page_len: Some(24),
        expert: Some(true),
    };
    profiles.change(&who("W1AW"), &change).await.unwrap();
    let changed = profile::Profile {
        name: "Hiram".into(),
        homebbs: message::At::new("W1AW.AMPR.ORG"),
        hier: ha::Bbs::new("W1AW.CT.USA.NOAM"),
        qth: "Newington".into(),
        zip: "06111".into(),
        page_len: 24,
        expert: true,
        ..profile::Profile::new(&who("W1AW"), NOW)
    };
    assert_eq!(profiles.get(&who("W1AW")).await.unwrap(), Some(changed.clone()));

    let later = NOW + SignedDuration::from_secs(60);
    profiles.record_login(&who("W1AW"), later).await.unwrap();
    let seen = profile::Profile { last_connected: Some(later), connects_in: 1, ..changed };
    assert_eq!(profiles.all_profiles().await.unwrap(), [seen]);
    assert_eq!(profiles.profile_count().await.unwrap(), 1);
}

#[tokio::test]
async fn a_white_pages_entry_updated_is_found_and_is_known_of() {
    let Client { profiles, wp, .. } = served().client;
    assert_eq!(wp.lookup(&who("VK2DOT")).await.unwrap(), None);
    let info = wp::UpdateInfo {
        name: Some("Dot".into()),
        homebbs: message::At::new("VK2RZA.NSW.AUS.OC"),
        qth: Some("Sydney".into()),
        zip: None,
    };
    assert!(wp.update(&who("VK2DOT"), wp::Type::User, &info, NOW).await.unwrap());
    let earlier = NOW - SignedDuration::from_secs(60);
    assert!(!wp.update(&who("VK2DOT"), wp::Type::User, &info, earlier).await.unwrap());

    let record = wp::Record {
        name: "Dot".into(),
        wp_type: wp::Type::User,
        changed: true,
        seen_count: 2,
        last_modified: Some(NOW),
        last_seen: Some(NOW),
        first_homebbs: message::At::new("VK2RZA.NSW.AUS.OC"),
        second_homebbs: message::At::new("VK2RZA.NSW.AUS.OC"),
        first_qth: "Sydney".into(),
        second_qth: "Sydney".into(),
        ..wp::Record::new(who("VK2DOT"))
    };
    assert_eq!(wp.lookup(&who("VK2DOT")).await.unwrap().as_ref(), Some(&record));
    assert_eq!(wp.all_records().await.unwrap(), std::slice::from_ref(&record));
    assert_eq!(wp.record_count().await.unwrap(), 1);
    assert_eq!(
        wp.lookup_homebbs(&who("VK2DOT")).await.unwrap(),
        message::At::new("VK2RZA.NSW.AUS.OC")
    );
    let said = |value: &str| {
        Some(profile::Said { value: value.into(), source: profile::Source::WhitePages })
    };
    let dot = profile::Known {
        call: who("VK2DOT"),
        name: said("Dot"),
        homebbs: Some(profile::Said {
            value: message::At::new("VK2RZA.NSW.AUS.OC").unwrap(),
            source: profile::Source::WhitePages,
        }),
        hier: None,
        qth: said("Sydney"),
        zip: None,
    };
    let known = async |query| profiles.known_by(&query).await.unwrap();
    assert_eq!(profiles.known(&who("VK2DOT")).await.unwrap(), Some(dot.clone()));
    assert_eq!(profiles.known(&who("KZ2X")).await.unwrap(), None);
    assert_eq!(profiles.home_address(&who("VK2DOT")).await.unwrap(), dot.homebbs);
    assert_eq!(profiles.home_address(&who("KZ2X")).await.unwrap(), None);
    assert_eq!(known(profile::Query::Area("AUS.OC".into())).await, [dot]);
    assert_eq!(known(profile::Query::Zip("06111".into())).await, []);

    wp.clear_changed(&[record]).await.unwrap();
    assert!(!wp.lookup(&who("VK2DOT")).await.unwrap().unwrap().changed);
}

#[tokio::test]
async fn a_user_is_at_the_hierarchical_address_they_gave_and_else_at_their_home_bbs() {
    let profiles = served().client.profiles;
    let in_the_profile = |home: &str| {
        let value = message::At::new(home).unwrap();
        Some(profile::Said { value, source: profile::Source::Profile })
    };
    let named =
        profile::Change { homebbs: Some(message::At::new("KZ2X.AMPR.ORG")), ..Default::default() };
    profiles.change(&who("KZ2X"), &named).await.unwrap();
    assert_eq!(profiles.home_address(&who("KZ2X")).await.unwrap(), in_the_profile("KZ2X.AMPR.ORG"));
    let placed =
        profile::Change { hier: Some(ha::Bbs::new("KZ2X.#EMA.MA.USA.NOAM")), ..Default::default() };
    profiles.change(&who("KZ2X"), &placed).await.unwrap();
    assert_eq!(
        profiles.home_address(&who("KZ2X")).await.unwrap(),
        in_the_profile("KZ2X.#EMA.MA.USA.NOAM")
    );
}

#[tokio::test]
async fn a_home_bbs_heard_of_is_stood_by_after_a_month() {
    let wp = served().client.wp;
    let at = |home: &str| wp::UpdateInfo { homebbs: message::At::new(home), ..Default::default() };
    wp.update(&who("W1AW"), wp::Type::User, &at("N7LEM"), NOW).await.unwrap();
    wp.update(&who("W1AW"), wp::Type::Inferred, &at("VK2DOT"), NOW).await.unwrap();
    wp.housekeeping(NOW + SignedDuration::from_hours(29 * 24)).await.unwrap();
    assert_eq!(wp.lookup_homebbs(&who("W1AW")).await.unwrap(), message::At::new("N7LEM"));
    wp.housekeeping(NOW + SignedDuration::from_hours(30 * 24)).await.unwrap();
    assert_eq!(wp.lookup_homebbs(&who("W1AW")).await.unwrap(), message::At::new("VK2DOT"));
}

async fn nobody_gets_in(client: &Client) {
    let asked = Instant::now();
    let auth = &client.auth;
    let refused = [
        auth.log_in("TEST", &who("K1ABC"), "hunter2").await.map(drop),
        auth.challenge(&who("K1ABC")).await.map(drop),
        auth.check_code(&who("K1ABC"), "921300".parse().unwrap()).await.map(drop),
        auth.describe(&who("K1ABC")).await.map(drop),
        auth.flags(&who("K1ABC")).await.map(drop),
        auth.ssh_keys(&who("K1ABC")).await.map(drop),
        client.profiles.get(&who("K1ABC")).await.map(drop),
        client.wp.lookup(&who("K1ABC")).await.map(drop),
    ];
    for refused in refused {
        assert!(matches!(&refused, Err(Error::Call(_))), "{refused:?}");
    }
    assert!(asked.elapsed() < BOUND, "{:?}", asked.elapsed());
}

#[tokio::test]
async fn nobody_is_logged_in_when_nothing_is_at_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    nobody_gets_in(&Client::at(&Address::Unix(dir.path().join("userd")))).await;
}

#[tokio::test]
async fn a_call_when_nothing_is_at_the_socket_is_an_error_that_names_userd_and_the_cause() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::at(&Address::Unix(dir.path().join("userd")));
    let error = client.profiles.profile_count().await.unwrap_err();
    assert!(matches!(&error, Error::Call(calls::Error::Refused(_))), "{error:?}");
    assert_eq!(error.to_string(), "userd: No such file or directory (os error 2)");
}

#[tokio::test]
async fn nobody_is_logged_in_by_a_userd_that_does_not_answer_in_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd");
    let _silent = UnixListener::bind(&path).unwrap();
    let client = Client::at_within(&Address::Unix(path), Duration::from_millis(100));
    assert_eq!(
        client.profiles.profile_count().await.unwrap_err().to_string(),
        "userd: no reply within 100ms"
    );
    nobody_gets_in(&client).await;
}

#[tokio::test]
async fn a_write_that_userd_does_not_answer_in_time_may_still_be_made() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd");
    let _silent = UnixListener::bind(&path).unwrap();
    let client = Client::at_within(&Address::Unix(path), Duration::from_millis(100));
    let (auth, k1abc) = (&client.auth, who("K1ABC"));
    let written = [
        auth.set_password(&k1abc, "hunter2").await,
        auth.set_ssh_keys(&k1abc, "").await,
        auth.set_flags(&k1abc, Flags::DISABLED).await,
        auth.grant(&k1abc, Role::Sysop).await,
        auth.revoke(&k1abc, Role::Sysop).await,
        client.profiles.change(&k1abc, &profile::Change::default()).await,
    ];
    for written in written {
        assert!(matches!(&written, Err(WriteError::Unanswered)), "{written:?}");
    }
    assert_eq!(
        WriteError::Unanswered.to_string(),
        "userd did not answer; the change may still be made. Check before trying again."
    );
}

#[tokio::test]
async fn a_write_whose_connection_ends_before_userd_replies_may_still_be_made() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd");
    let (serving, mut asked) = withholding(UnixListener::bind(&path).unwrap(), &["SetPassword"]);
    let auth = Client::at(&Address::Unix(path)).auth;
    let k1abc = who("K1ABC");
    let userd_ends = async move {
        assert_eq!(asked.recv().await.as_deref(), Some("SetPassword"));
        drop(serving);
    };
    let (written, ()) = tokio::join!(auth.set_password(&k1abc, "hunter2"), userd_ends);
    assert!(matches!(&written, Err(WriteError::Unanswered)), "{written:?}");
}

#[tokio::test]
async fn a_write_when_nothing_is_at_the_socket_has_failed() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::at(&Address::Unix(dir.path().join("userd")));
    let error = client.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap_err();
    assert!(matches!(&error, WriteError::Failed(Error::Call(_))), "{error:?}");
    assert_eq!(error.to_string(), "userd: No such file or directory (os error 2)");
}

#[tokio::test]
async fn a_challenge_is_forgotten_when_userd_restarts_and_the_password_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd");
    let listener = UnixListener::bind(&path).unwrap();
    let auth = Client::at(&Address::Unix(path)).auth;

    let first = listening(listener.try_clone().unwrap(), dir.path());
    auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let challenge = auth.challenge(&who("K1ABC")).await.unwrap().unwrap();
    let (a_pub, m1, _) = answer(&challenge, "hunter2");
    drop(first);
    let _second = listening(listener, dir.path());

    let checked = auth.check_proof(challenge.token, &a_pub, &m1).await;
    assert!(!matches!(checked, Ok(Some(_))), "{checked:?}");
    let _ = auth.describe(&who("K1ABC")).await;
    let challenge = auth.challenge(&who("K1ABC")).await.unwrap().unwrap();
    let (a_pub, m1, _) = answer(&challenge, "hunter2");
    assert!(auth.check_proof(challenge.token, &a_pub, &m1).await.unwrap().is_some());
    assert_eq!(auth.log_in("TEST", &who("K1ABC"), "hunter2").await.unwrap(), Ok(Login::default()));
}

#[tokio::test]
async fn a_session_is_shown_what_it_is_told_until_it_ends_even_after_its_terminal_has_gone() {
    let sessions = userd::test_util::sessions();
    let opening = Opening {
        number: None,
        caller: who("KZ2X").into(),
        protocol: Protocol::Telnet,
        service: "node".to_owned(),
        pid: None,
        since: Timestamp::UNIX_EPOCH,
        remote: None,
        port: None,
        terminal: Terminal::Holder,
    };
    let Opened { seat, mut told } = sessions.open(&opening).await.unwrap();
    sessions.tell(seat.number(), "first\n").await.unwrap();
    sessions.tell(seat.number(), "second\n").await.unwrap();
    seat.hang_up().await.unwrap();

    let mut shown = Vec::new();
    let showing = told.show(|text| {
        shown.push(text);
        std::future::ready(false)
    });
    tokio::time::timeout(BOUND, showing).await.expect("the session has ended");
    assert_eq!(shown, ["first\n", "second\n"]);
}
