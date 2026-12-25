// SPDX-License-Identifier: ISC

use russh::client::{AuthResult, Config, Handle};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{MethodKind, MethodSet};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::*;
use internet_utils::handler::Protocol as Named;
use testkit::stationd::Station;
use urf::station::testing::who;
use urf::telemetry::testing::{keep_warnings, warnings_about};
use urf_config::services::Destination;

struct Trusting;

impl russh::client::Handler for Trusting {
    type Error = russh::Error;

    async fn check_server_key(&mut self, _: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

fn key(seed: u8) -> PrivateKey {
    Ed25519Keypair::from_seed(&[seed; 32]).into()
}

async fn serving(station: &Station) -> (Handle<Trusting>, JoinHandle<Result<(), russh::Error>>) {
    let remote = "192.0.2.7:4711".parse().unwrap();
    let given = station.given(Named::Ssh, "", remote, "127.0.0.1:22".parse().unwrap());
    let answering = station.answering(&given);
    let serves = Serves::Destination(Destination::Node);
    let (client, server) = tokio::io::duplex(64 * 1024);
    let served =
        tokio::spawn(serve(server, key(7), given, serves, answering, CancellationToken::new()));
    let config = Arc::new(Config::default());
    (russh::client::connect_stream(config, client, Trusting).await.unwrap(), served)
}

async fn connected(station: &Station) -> Handle<Trusting> {
    serving(station).await.0
}

async fn is_refused_after(session: &mut Handle<Trusting>, seconds: u64) {
    let presented = Instant::now();
    assert!(!session.authenticate_password("first.last", "wrong").await.unwrap().success());
    assert_eq!(presented.elapsed(), Duration::from_secs(seconds));
}

fn may_go_on_with(answer: AuthResult) -> MethodSet {
    match answer {
        AuthResult::Failure { remaining_methods, partial_success: false } => remaining_methods,
        other => panic!("not refused: {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_may_give_a_key_or_a_password_before_and_after_a_refused_password() {
    let station = Station::running();
    let mut session = connected(&station).await;
    let asked = session.authenticate_none("first.last").await.unwrap();
    assert_eq!(*may_go_on_with(asked), [MethodKind::PublicKey, MethodKind::Password]);
    let first = session.authenticate_password("first.last", "wrong").await.unwrap();
    assert_eq!(*may_go_on_with(first), [MethodKind::PublicKey, MethodKind::Password]);
    let second = session.authenticate_password("first.last", "wrong").await.unwrap();
    assert_eq!(*may_go_on_with(second), [MethodKind::PublicKey, MethodKind::Password]);
}

#[tokio::test(start_paused = true)]
async fn the_fourth_wrong_password_is_answered_after_five_seconds() {
    let station = Station::running();
    let mut session = connected(&station).await;
    for seconds in [1, 1, 1, 5] {
        is_refused_after(&mut session, seconds).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_tenth_wrong_password_is_answered_and_the_connection_closes() {
    let station = Station::running();
    let (mut session, served) = serving(&station).await;
    for seconds in [1, 1, 1, 5, 10, 15, 20, 25, 30, 1] {
        is_refused_after(&mut session, seconds).await;
    }
    let ended = tokio::time::timeout(Duration::from_secs(5), served).await;
    ended.expect("the server hangs up").unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_client_that_asks_for_the_methods_first_still_has_ten_passwords() {
    let station = Station::running();
    let mut session = connected(&station).await;
    assert!(!session.authenticate_none("first.last").await.unwrap().success());
    for seconds in [1, 1, 1, 5, 10, 15, 20, 25, 30, 1] {
        is_refused_after(&mut session, seconds).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_password_is_refused_when_userd_does_not_describe_the_user_within_five_seconds() {
    keep_warnings();
    let (station, _asked) = Station::running().withholding(&["Describe"]);
    let mut session = connected(&station).await;
    let presented = Instant::now();
    assert!(!session.authenticate_password("G4KLX", "hunter2").await.unwrap().success());
    assert_eq!(presented.elapsed(), Duration::from_secs(5));
    assert_eq!(
        warnings_about("G4KLX"),
        ["G4KLX cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test]
async fn a_password_is_refused_when_userd_does_not_check_it_within_five_seconds() {
    let (station, mut asked) = Station::running().withholding(&["LogIn"]);
    let mut session = connected(&station).await;
    let presented = Instant::now();
    let reaches_userd = async {
        assert_eq!(asked.recv().await.as_deref(), Some("Describe"));
        assert_eq!(asked.recv().await.as_deref(), Some("LogIn"));
        tokio::time::pause();
    };
    let (answer, ()) =
        tokio::join!(session.authenticate_password("KZ2X", "hunter2"), reaches_userd);
    assert!(!answer.unwrap().success());
    assert_eq!(presented.elapsed().as_secs(), 5);
}

#[tokio::test(start_paused = true)]
async fn a_registered_key_is_refused_when_userd_does_not_give_the_keys_within_five_seconds() {
    keep_warnings();
    let (station, _asked) = Station::running().withholding(&["SshKeys"]);
    let line = key(1).public_key().to_openssh().unwrap();
    let auth = station.users.auth.clone();
    let registering = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current().block_on(auth.set_ssh_keys(&who("VK2DOT"), &line))
    });
    registering.await.unwrap().unwrap();
    let mut session = connected(&station).await;
    let registered = PrivateKeyWithHashAlg::new(Arc::new(key(1)), None);
    let presented = Instant::now();
    assert!(!session.authenticate_publickey("VK2DOT", registered).await.unwrap().success());
    assert_eq!(presented.elapsed(), Duration::from_secs(5));
    assert_eq!(
        warnings_about("VK2DOT"),
        ["VK2DOT cannot be checked: userd did not answer within 5s"]
    );
}
