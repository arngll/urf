// SPDX-License-Identifier: ISC

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use internet_utils::handler::Protocol;
use russh::ChannelMsg;
use russh::client::{Config, Handle, Msg};
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use testkit::stationd::{Program, Running, Station};
use urf::station::testing::who;
use urf::stationd::lookup::Service;
use urf_config::listener::{Serves, Ssh};
use urf_config::services::{Destination, Name};
use urf_mail::message::{New, Type};
use userd_client::auth::Flags;

const WITHIN: Duration = Duration::from_secs(20);
const SERVICES: &str = r#"services {
    spawn "HI" {
        command "/bin/sh" "-c" "echo hello $URF_REMOTE_USER $URF_AUTHENTICATED; read line; echo $line"
        address tcp "127.0.0.1" 8011
        attach "socket"
    }
    spawn "WAITS" {
        command "/bin/sh" "-c" "trap 'echo ended; exit 0' TERM; echo up; while :; do sleep 0.1; done"
        address tcp "127.0.0.1" 8012
        attach "socket"
    }
    spawn "SIZE" {
        command "/bin/sh" "-c" "trap 'stty size; exit 0' WINCH; stty size; while :; do sleep 0.1; done"
        address tcp "127.0.0.1" 8013
        attach "pty"
    }
}
"#;

struct Trusting(PrivateKey);

impl russh::client::Handler for Trusting {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else { return Ok(false) };
        Ok(key.key_data() == self.0.public_key().key_data())
    }
}

fn key(seed: u8) -> PrivateKey {
    Ed25519Keypair::from_seed(&[seed; 32]).into()
}

fn serves(service: &'static str) -> Serves {
    Serves::Destination(Destination::Service(Name::given(service)))
}

struct Served {
    station: Station,
    dir: tempfile::TempDir,
}

impl Served {
    async fn running() -> Self {
        Self::by(Station::running()).await
    }

    async fn by(station: Station) -> Self {
        let station = station.configured(SERVICES);
        station.users.auth.set_password(&who("KZ2X"), "hunter2").await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let text = key(7).to_openssh(LineEnding::LF).unwrap();
        std::fs::write(dir.path().join("ssh_host_key"), text).unwrap();
        Self { station, dir }
    }

    async fn ssh(&self, serves: Serves) -> (Handle<Trusting>, Running) {
        let stanza = Ssh { host_key: self.dir.path().join("ssh_host_key"), serves }.stanza();
        let Program { client, running } =
            self.station.starts(env!("CARGO_BIN_EXE_ssh"), Protocol::Ssh, &stanza).await;
        let config = Arc::new(Config::default());
        let session = russh::client::connect_stream(config, client, Trusting(key(7)));
        (tokio::time::timeout(WITHIN, session).await.unwrap().unwrap(), running)
    }

    async fn logged_in(&self, service: &'static str) -> (Handle<Trusting>, Running) {
        let (mut session, running) = self.ssh(serves(service)).await;
        let admitted = session.authenticate_password("KZ2X", "hunter2").await.unwrap();
        assert!(admitted.success());
        (session, running)
    }
}

struct Shell(russh::Channel<Msg>);

impl Shell {
    async fn on(channel: russh::Channel<Msg>) -> Self {
        let mut shell = Self(channel);
        shell.0.request_shell(true).await.unwrap();
        assert!(matches!(shell.next().await, Some(ChannelMsg::Success)));
        shell
    }

    async fn next(&mut self) -> Option<ChannelMsg> {
        loop {
            let next = tokio::time::timeout(WITHIN, self.0.wait()).await.expect("in time");
            if !matches!(next, Some(ChannelMsg::WindowAdjusted { .. })) {
                return next;
            }
        }
    }

    async fn says(&mut self, expected: &str) {
        let mut heard = Vec::new();
        while heard.len() < expected.len() {
            match self.next().await {
                Some(ChannelMsg::Data { data }) => heard.extend_from_slice(&data),
                other => panic!("{other:?} after {heard:?}"),
            }
        }
        assert_eq!(String::from_utf8(heard).unwrap(), expected);
    }

    async fn rest(&mut self) -> String {
        let mut heard = Vec::new();
        loop {
            match self.next().await {
                Some(ChannelMsg::Data { data }) => heard.extend_from_slice(&data),
                Some(ChannelMsg::Close) | None => return String::from_utf8(heard).unwrap(),
                Some(_) => {}
            }
        }
    }
}

#[tokio::test]
async fn a_password_gets_a_shell_that_runs_the_service() {
    let served = Served::running().await;
    let (session, running) = served.logged_in("HI").await;
    let mut shell = Shell::on(session.channel_open_session().await.unwrap()).await;
    shell.says("hello KZ2X true\n").await;
    shell.0.data(&b"73\n"[..]).await.unwrap();
    assert_eq!(shell.rest().await, "73\n");
    drop((shell, session));
    assert!(running.ended().await.success());
}

#[tokio::test]
async fn a_registered_key_gets_a_shell_and_another_key_is_refused() {
    let served = Served::running().await;
    let line = key(1).public_key().to_openssh().unwrap();
    served.station.users.auth.set_ssh_keys(&who("KZ2X"), &line).await.unwrap();
    let (mut session, _running) = served.ssh(serves("HI")).await;
    let presents = |seed| PrivateKeyWithHashAlg::new(Arc::new(key(seed)), None);
    assert!(!session.authenticate_publickey("KZ2X", presents(2)).await.unwrap().success());
    assert!(session.authenticate_publickey("KZ2X", presents(1)).await.unwrap().success());
    let mut shell = Shell::on(session.channel_open_session().await.unwrap()).await;
    shell.says("hello KZ2X true\n").await;
}

#[tokio::test]
async fn a_wrong_password_and_a_password_of_one_who_is_key_only_are_refused() {
    let served = Served::running().await;
    let (mut session, _running) = served.ssh(serves("HI")).await;
    assert!(!session.authenticate_password("KZ2X", "wrong").await.unwrap().success());
    served.station.users.auth.set_flags(&who("KZ2X"), Flags::KEY_ONLY).await.unwrap();
    assert!(!session.authenticate_password("KZ2X", "hunter2").await.unwrap().success());
}

#[tokio::test]
async fn a_password_and_a_registered_key_are_refused_while_userd_does_not_answer() {
    let served = Served::by(Station::running().away(Service::Userd)).await;
    let line = key(1).public_key().to_openssh().unwrap();
    served.station.users.auth.set_ssh_keys(&who("KZ2X"), &line).await.unwrap();
    let (mut session, _running) = served.ssh(serves("HI")).await;
    let registered = PrivateKeyWithHashAlg::new(Arc::new(key(1)), None);
    assert!(!session.authenticate_publickey("KZ2X", registered).await.unwrap().success());
    assert!(!session.authenticate_password("KZ2X", "hunter2").await.unwrap().success());
}

#[tokio::test]
async fn only_the_operator_logs_in_on_the_operators_port_and_has_no_sftp_there() {
    let served = Served::running().await;
    served.station.users.auth.set_password(&who("K1ABC"), "s3cret").await.unwrap();
    let (mut session, _running) = served.ssh(Serves::Operator(who("K1ABC"))).await;
    assert!(!session.authenticate_password("KZ2X", "hunter2").await.unwrap().success());
    assert!(session.authenticate_password("K1ABC", "s3cret").await.unwrap().success());
    let mut channel = Shell(session.channel_open_session().await.unwrap());
    channel.0.request_subsystem(true, "sftp").await.unwrap();
    assert!(matches!(channel.next().await, Some(ChannelMsg::Failure)));
}

#[tokio::test]
async fn a_programs_pseudo_terminal_has_the_clients_size_and_follows_it() {
    let served = Served::running().await;
    let (session, _running) = served.logged_in("SIZE").await;
    let channel = session.channel_open_session().await.unwrap();
    channel.request_pty(false, "xterm", 80, 24, 0, 0, &[]).await.unwrap();
    let mut shell = Shell::on(channel).await;
    shell.says("24 80\r\n").await;
    shell.0.window_change(132, 43, 0, 0).await.unwrap();
    assert_eq!(shell.rest().await, "43 132\r\n");
}

#[tokio::test]
async fn the_sftp_subsystem_lists_and_reads_a_file() {
    testkit_cargo::build(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        &["--package", "urf-sftp", "--bin", "sftp"],
    );
    let served = Served::running().await;
    let new = New {
        msg_type: Type::Bulletin,
        from: urf_mail::message::testing::originator("W1AW"),
        dst: urf_mail::message::testing::station("WX", ""),
        bid: None,
        subject: "x".into(),
        created: jiff::Timestamp::UNIX_EPOCH,
        attachments: Vec::new(),
        held: false,
    };
    served.station.store.messages.create_message(new, "weather").unwrap();
    let (session, running) = served.logged_in("HI").await;
    let channel = session.channel_open_session().await.unwrap();
    channel.request_subsystem(true, "sftp").await.unwrap();
    let sftp = russh_sftp::client::SftpSession::new(channel.into_stream()).await.unwrap();
    let names: Vec<String> =
        sftp.read_dir("/WX").await.unwrap().map(|entry| entry.file_name().to_string()).collect();
    assert_eq!(names, ["1_x.txt"]);
    assert_eq!(
        String::from_utf8(sftp.read("/WX/1_x.txt").await.unwrap()).unwrap(),
        "From: <w1aw@n7lem>\r\n\
         To: <wx@n7lem>\r\n\
         Subject: x\r\n\
         Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
         Message-ID: <1@n7lem>\r\n\
         \r\n\
         weather"
    );
    drop((sftp, session));
    assert!(running.ended().await.success());
}

#[tokio::test]
async fn telling_ssh_to_stop_ends_the_program_it_started_and_the_connection() {
    let served = Served::running().await;
    let (session, running) = served.logged_in("WAITS").await;
    let mut shell = Shell::on(session.channel_open_session().await.unwrap()).await;
    shell.says("up\n").await;
    running.is_told_to_stop();
    assert_eq!(shell.rest().await, "ended\n");
    assert!(running.ended().await.success());
}
