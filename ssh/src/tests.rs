// SPDX-License-Identifier: ISC

use russh::client::{AuthResult, Config, Handle};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{MethodKind, MethodSet};
use tokio::io::DuplexStream;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::*;
use internet_utils::handler::Protocol as Named;
use testkit::stationd::Station;
use urf::station::testing::who;
use urf::telemetry::testing::{keep_warnings, warnings_about};
use urf_config::services::{Destination, Name};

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

type Served = JoinHandle<Result<(), russh::Error>>;

fn serving_for(station: &Station, destination: Destination) -> (DuplexStream, Served) {
    let remote = "192.0.2.7:4711".parse().unwrap();
    let given = station.given(Named::Ssh, "", remote, "127.0.0.1:22".parse().unwrap());
    let answering = station.answering(&given);
    let serves = Serves::Destination(destination);
    let (client, server) = tokio::io::duplex(64 * 1024);
    let served =
        tokio::spawn(serve(server, key(7), given, serves, answering, CancellationToken::new()));
    (client, served)
}

async fn connected_over(client: DuplexStream) -> Handle<Trusting> {
    let config = Arc::new(Config::default());
    russh::client::connect_stream(config, client, Trusting).await.unwrap()
}

async fn serving(station: &Station) -> (Handle<Trusting>, Served) {
    let (client, served) = serving_for(station, Destination::Node);
    (connected_over(client).await, served)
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

const ECHOES: &str = r#"
services {
    spawn "ECHOES" {
        command "/bin/sh" "-c" "echo up; read line; echo $line"
        address tcp "127.0.0.1" 8011
        attach "socket"
    }
}
"#;

async fn hears(channel: &mut Channel<russh::client::Msg>, expected: &str) {
    let mut heard = Vec::new();
    let hearing = async {
        while heard.len() < expected.len() {
            match channel.wait().await {
                Some(russh::ChannelMsg::Data { data }) => heard.extend_from_slice(&data),
                Some(_) => {}
                None => panic!("the channel closed before {expected:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), hearing).await.expect("it is said");
    assert_eq!(String::from_utf8(heard).unwrap(), expected);
}

async fn logs_in(station: &Station, session: &mut Handle<Trusting>) {
    station.users.auth.set_password(&who("KZ2X"), "hunter2").await.unwrap();
    assert!(session.authenticate_password("KZ2X", "hunter2").await.unwrap().success());
}

#[tokio::test]
async fn a_caller_who_logged_in_is_still_connected_after_an_hour_of_silence() {
    let station = Station::running().configured(ECHOES);
    let echoes = Destination::Service(Name::given("ECHOES"));
    let (client, _served) = serving_for(&station, echoes);
    let mut session = connected_over(client).await;
    logs_in(&station, &mut session).await;
    let mut channel = session.channel_open_session().await.unwrap();
    channel.request_shell(true).await.unwrap();
    hears(&mut channel, "up\n").await;
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(3600)).await;
    tokio::time::resume();
    channel.data(&b"73\n"[..]).await.unwrap();
    hears(&mut channel, "73\n").await;
}

#[tokio::test(start_paused = true)]
async fn a_client_that_has_not_logged_in_after_five_minutes_is_disconnected() {
    let station = Station::running();
    let (_session, served) = serving(&station).await;
    let connected = Instant::now();
    served.await.unwrap().unwrap();
    assert_eq!(connected.elapsed().as_secs(), 300);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_sends_nothing_at_all_is_disconnected_after_five_minutes() {
    let station = Station::running();
    let (_client, served) = serving_for(&station, Destination::Node);
    let connected = Instant::now();
    served.await.unwrap().unwrap();
    assert_eq!(connected.elapsed().as_secs(), 300);
}

#[tokio::test]
async fn a_caller_who_logs_in_just_before_five_minutes_are_up_is_kept() {
    let station = Station::running();
    let (mut session, served) = serving(&station).await;
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(290)).await;
    tokio::time::resume();
    logs_in(&station, &mut session).await;
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!served.is_finished());
    session.channel_open_session().await.unwrap();
}

const READS_NOTHING: &str = r#"
services {
    spawn "DEAF" {
        command "/bin/sh" "-c" "echo up; exec sleep 600"
        address tcp "127.0.0.1" 8012
        attach "socket"
    }
}
"#;

async fn passes(seconds: u64) {
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_program_that_reads_nothing_is_ended_two_minutes_after_its_channel_alone_is_closed() {
    let station = Station::running().configured(READS_NOTHING);
    let deaf = Destination::Service(Name::given("DEAF"));
    let (client, served) = serving_for(&station, deaf);
    let mut session = connected_over(client).await;
    logs_in(&station, &mut session).await;
    let mut channel = session.channel_open_session().await.unwrap();
    channel.request_shell(true).await.unwrap();
    hears(&mut channel, "up\n").await;
    channel.data(&vec![b'x'; 1536 * 1024][..]).await.unwrap();
    channel.close().await.unwrap();
    passes(110).await;
    let sessions = station.sessions();
    assert_eq!(sessions.list().await.unwrap().len(), 1);
    passes(15).await;
    let ended = async {
        while !sessions.list().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), ended).await.expect("the program ends");
    assert!(!served.is_finished());
}

struct Shells {
    circuit: Option<Circuit>,
    channel: Option<Channel<Msg>>,
    over: CancellationToken,
    carried: Option<tokio::sync::oneshot::Sender<()>>,
}

impl russh::server::Handler for Shells {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let (circuit, channel) = (self.circuit.take().unwrap(), self.channel.take().unwrap());
        let (over, carried) = (self.over.clone(), self.carried.take().unwrap());
        tokio::spawn(async move {
            carry(circuit, channel, over).await;
            let _ = carried.send(());
        });
        session.channel_success(id)
    }
}

struct Carried {
    session: Handle<Trusting>,
    channel: Channel<russh::client::Msg>,
    done: tokio::sync::oneshot::Receiver<()>,
}

async fn carried(circuit: Circuit, window: u32) -> Carried {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let over = CancellationToken::new();
    let (carried, done) = tokio::sync::oneshot::channel();
    let handler = Shells {
        circuit: Some(circuit),
        channel: None,
        over: over.clone(),
        carried: Some(carried),
    };
    let mut config = russh::server::Config::default();
    config.keys = vec![key(7)];
    let config = Arc::new(config);
    tokio::spawn(async move {
        let (_handle, session) =
            russh::server::start_stream(config, server, handler).await.unwrap();
        let _ = session.await;
        over.cancel();
    });
    let mut config = Config::default();
    config.window_size = window;
    let config = Arc::new(config);
    let mut session = russh::client::connect_stream(config, client, Trusting).await.unwrap();
    assert!(session.authenticate_none("KZ2X").await.unwrap().success());
    let mut channel = session.channel_open_session().await.unwrap();
    channel.request_shell(true).await.unwrap();
    while !matches!(channel.wait().await.unwrap(), russh::ChannelMsg::Success) {}
    Carried { session, channel, done }
}

#[tokio::test(start_paused = true)]
async fn a_channel_whose_client_takes_nothing_is_let_go_a_minute_after_the_program_ends() {
    let (ours, theirs) = pair(CIRCUIT_QUEUE);
    let caller = carried(ours, 1).await;
    theirs.send("73".into()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let ended = Instant::now();
    drop(theirs);
    caller.done.await.unwrap();
    assert_eq!(ended.elapsed().as_secs(), 60);
}

#[tokio::test(start_paused = true)]
async fn a_channel_is_let_go_a_minute_after_its_client_leaves_a_program_that_reads_nothing() {
    let (ours, theirs) = pair(1);
    let Carried { session, channel, done } = carried(ours, 1).await;
    theirs.send("73".into()).await.unwrap();
    for _ in 0..4 {
        channel.data(&b"typed\r"[..]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let left = Instant::now();
    drop((channel, session));
    done.await.unwrap();
    assert_eq!(left.elapsed().as_secs(), 60);
    assert!(theirs.send("73".into()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_client_that_sends_more_than_every_queue_holds_is_still_shown_output() {
    let (ours, mut theirs) = pair(CIRCUIT_QUEUE);
    let Carried { session: _session, mut channel, done: _done } = carried(ours, 2 << 20).await;
    let pasted = [b'x'; 64 * 1024];
    let both_ways = async {
        channel.data(&pasted[..]).await.unwrap();
        for _ in 0..1000 {
            channel.data(&b"typed\r"[..]).await.unwrap();
        }
        theirs.send("73".into()).await.unwrap();
        let (written, flushed) = tokio::sync::oneshot::channel();
        theirs.sender().flush(written).await.unwrap();
        flushed.await.unwrap();
        loop {
            if let russh::ChannelMsg::Data { data } = channel.wait().await.unwrap() {
                assert_eq!(data, "73");
                break;
            }
        }
        let mut typed = 0;
        while typed < pasted.len() + 6000 {
            let urf::circuit::Received::Data(data) = theirs.recv().await else {
                panic!("after {typed}")
            };
            typed += data.len();
        }
        assert_eq!(typed, pasted.len() + 6000);
    };
    tokio::time::timeout(Duration::from_secs(60), both_ways).await.expect("both directions move");
}
