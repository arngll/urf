// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use messagesd_client::forward::Command;
use messagesd_client::fwd_history::Outcome;
use urf::dial::Address;
use urf::packetd::Protocol;
use urf::stationd::lookup::Service;
use urf::telemetry::TelemetryConfig;
use urf_config::{ForwardRemoteConfig, MailConfig};
use urf_forward::test_util::tx_entry;

use super::program::{LONGEST, Rfmsgsfwd, Settings};
use super::*;

const WITHIN: Duration = Duration::from_secs(20);
const WITHOUT_ONE: Duration = Duration::from_millis(300);

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("rfmsgsfwd");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

struct Station {
    calls: mpsc::Sender<Call>,
    failed: UnboundedReceiver<station::Id>,
    placing: JoinHandle<()>,
    arriving: CancellationToken,
    stopping: CancellationToken,
}

async fn messagesd(
    mut asked: mpsc::Receiver<Command>,
    calls: mpsc::Receiver<Call>,
    failed: UnboundedSender<station::Id>,
) {
    let mut calls = Some(calls);
    while let Some(command) = asked.recv().await {
        match command {
            Command::PlaceCalls { reply } => {
                let _ = reply.send(Ok(calls.take().expect("asked once")));
            }
            Command::TxQueue { reply, .. } => {
                let _ = reply.send(Ok(vec![tx_entry(1, "BID1", "VK2DOT", b"hello")]));
            }
            Command::SessionEnded { remote, destinations, outcome, reply } => {
                assert_eq!(destinations, [urf_mail::message::At::new("NOAM").unwrap()]);
                assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
                failed.send(remote).unwrap();
                let _ = reply.send(Ok(()));
            }
            other => panic!("{other:?}"),
        }
    }
}

impl Station {
    fn with(path: PathBuf, longest: Duration) -> Self {
        let mail = MailConfig {
            forward_remotes: vec![
                ForwardRemoteConfig::new(id("W1AW-3")),
                ForwardRemoteConfig::new(id("VK2DOT")),
            ],
            ..MailConfig::default()
        };
        let messagesd_at = (Service::Messagesd, Address::Unix("/run/urf/messagesd.sock".into()));
        let program = Rfmsgsfwd::new(Settings {
            path,
            station: id("N7LEM"),
            mail: &mail,
            directory: [messagesd_at].into_iter().collect(),
            packet: Arc::new(Protocol::none()),
            telemetry: &TelemetryConfig::default(),
            longest,
        });
        let (commands, asked) = mpsc::channel(4);
        let (calls, placed) = mpsc::channel(4);
        let (tell, failed) = mpsc::unbounded_channel();
        tokio::spawn(messagesd(asked, placed, tell));
        let (arriving, stopping) = (CancellationToken::new(), CancellationToken::new());
        let placing = spawn(
            Setup {
                forward: Handle::new(commands),
                partners: mail.forward_remotes.iter().map(|partner| partner.id).collect(),
                program: Arc::new(program),
            },
            arriving.clone(),
            stopping.clone(),
        );
        Self { calls, failed, placing, arriving, stopping }
    }

    async fn call(&self, partner: &str) -> Called {
        let (reply, answer) = oneshot::channel();
        self.calls.send(Call { remote: id(partner), reply }).await.unwrap();
        tokio::time::timeout(WITHIN, answer).await.unwrap().unwrap().unwrap()
    }

    async fn told_failed(&mut self) -> station::Id {
        tokio::time::timeout(WITHIN, self.failed.recv()).await.unwrap().unwrap()
    }

    async fn is_told_of_no_failure(&mut self) -> bool {
        tokio::time::timeout(WITHOUT_ONE, self.failed.recv()).await.is_err()
    }

    async fn stop(self) {
        self.arriving.cancel();
        self.stopping.cancel();
        tokio::time::timeout(WITHIN, self.placing).await.unwrap().unwrap();
    }
}

async fn text_of(path: &Path) -> String {
    let written = async {
        loop {
            if let Some(text) = std::fs::read_to_string(path).ok().filter(|text| !text.is_empty()) {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(WITHIN, written).await.unwrap()
}

#[tokio::test]
async fn a_call_starts_the_program_with_the_partner_the_station_socket_and_its_stanza() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "cd {}\n{{ echo \"$@\"; [ -S /dev/fd/3 ] && echo station\n\
         env | grep '^URF_' | LC_ALL=C sort; }} > part\nmv part given",
        dir.path().display()
    );
    let station = Station::with(script(dir.path(), &body), LONGEST);
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(
        text_of(&dir.path().join("given")).await,
        "W1AW-3\nstation\nURF_STANZA=rfmsgsfwd {\nURF_STATION=N7LEM\n"
    );
    station.stop().await;
}

#[tokio::test]
async fn the_program_is_given_the_client_that_stationd_is_to_packetd() {
    let (double, _recorder) = urf::packet::double::Double::recording();
    let packetd = urf::packet::double::serve_at(double).await;
    let packet = Arc::new(Protocol::acting_for(&packetd, client(&[0x0A, 0xB1])).await);
    let dir = tempfile::tempdir().unwrap();
    let body =
        format!("cd {}\necho \"$URF_PACKETD_CLIENT\" > part\nmv part given", dir.path().display());
    let partner = ForwardRemoteConfig::new(id("W1AW"));
    let mail = MailConfig { forward_remotes: vec![partner], ..MailConfig::default() };
    let program = Rfmsgsfwd::new(Settings {
        path: script(dir.path(), &body),
        station: id("N7LEM"),
        mail: &mail,
        directory: stationd_session::station_socket::Directory::default(),
        packet,
        telemetry: &TelemetryConfig::default(),
        longest: LONGEST,
    });
    let ended = program.start(&id("W1AW"), CancellationToken::new()).unwrap();
    assert_eq!(tokio::time::timeout(WITHIN, ended).await, Ok(Ended::OutcomeTold));
    assert_eq!(text_of(&dir.path().join("given")).await, "0ab1\n");
}

fn client(descriptor: &'static [u8]) -> urf::station::wire::Client {
    urf::station::wire::Client::new(bytes::Bytes::from_static(descriptor)).unwrap()
}

#[tokio::test]
async fn a_partner_has_one_program_at_a_time_and_another_partner_has_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!("echo \"$1\" >> {}/started\nexec sleep 60", dir.path().display());
    let station = Station::with(script(dir.path(), &body), LONGEST);
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(text_of(&dir.path().join("started")).await, "W1AW-3\n");
    assert_eq!(station.call("W1AW-3").await, Called::AlreadyForwarding);
    assert_eq!(station.call("VK2DOT").await, Called::Started);
    assert_eq!(station.call("K1ABC").await, Called::NotAPartner);
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_ends_well_has_told_its_outcome_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut station = Station::with(script(dir.path(), "exit 0"), LONGEST);
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert!(station.is_told_of_no_failure().await);
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_fails_is_a_failed_call_and_the_partner_can_be_called_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut station = Station::with(script(dir.path(), "exit 1"), LONGEST);
    for _ in 0..2 {
        while station.call("W1AW-3").await == Called::AlreadyForwarding {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(station.told_failed().await, id("W1AW-3"));
    }
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_is_killed_is_a_failed_call() {
    let dir = tempfile::tempdir().unwrap();
    let mut station = Station::with(script(dir.path(), "kill -KILL $$"), LONGEST);
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(station.told_failed().await, id("W1AW-3"));
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_outlives_its_bound_is_ended_and_is_a_failed_call() {
    let dir = tempfile::tempdir().unwrap();
    let program = script(dir.path(), "exec sleep 60");
    let mut station = Station::with(program, Duration::from_millis(200));
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(station.told_failed().await, id("W1AW-3"));
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_cannot_be_started_is_a_failed_call() {
    let mut station = Station::with("/no/such/program".into(), LONGEST);
    assert_eq!(station.call("W1AW-3").await, Called::Failed);
    assert_eq!(station.told_failed().await, id("W1AW-3"));
    station.stop().await;
}

#[tokio::test]
async fn stopping_ends_the_programs_that_run() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "cd {}\ntrap 'echo > stopped; exit 0' TERM\necho > up\nwhile :; do sleep 0.1; done",
        dir.path().display()
    );
    let station = Station::with(script(dir.path(), &body), LONGEST);
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    text_of(&dir.path().join("up")).await;
    station.stop().await;
    assert_eq!(std::fs::read_to_string(dir.path().join("stopped")).unwrap(), "\n");
}

#[tokio::test]
async fn once_no_more_programs_are_started_the_one_that_runs_goes_on_until_it_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "cd {}\necho \"$1\" >> started\ntrap 'echo > stopped; exit 0' TERM\n\
         while :; do [ -e ask ] && echo > answered; sleep 0.1; done",
        dir.path().display()
    );
    let station = Station::with(script(dir.path(), &body), LONGEST);
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    text_of(&dir.path().join("started")).await;

    station.arriving.cancel();
    tokio::time::timeout(WITHIN, station.calls.closed()).await.expect("no more calls are taken");
    std::fs::write(dir.path().join("ask"), "").unwrap();
    text_of(&dir.path().join("answered")).await;
    assert!(!dir.path().join("stopped").exists());

    station.stop().await;
    assert_eq!(std::fs::read_to_string(dir.path().join("stopped")).unwrap(), "\n");
    assert_eq!(std::fs::read_to_string(dir.path().join("started")).unwrap(), "W1AW-3\n");
}

#[tokio::test(start_paused = true)]
async fn whoever_places_calls_asks_again_after_messagesd_has_restarted() {
    struct Nothing;
    impl Program for Nothing {
        fn start(
            &self,
            partner: &station::Id,
            _: CancellationToken,
        ) -> std::io::Result<BoxFuture<'static, Ended>> {
            panic!("asked to call {partner}")
        }
    }
    let (commands, mut received) = mpsc::channel(4);
    let stopping = CancellationToken::new();
    spawn(
        Setup {
            forward: Handle::new(commands),
            partners: HashSet::new(),
            program: Arc::new(Nothing),
        },
        stopping.clone(),
        stopping.clone(),
    );
    for _ in 0..2 {
        let asked = tokio::time::timeout(Duration::from_secs(60), received.recv()).await.unwrap();
        assert!(matches!(asked, Some(Command::PlaceCalls { .. })), "{asked:?}");
    }
    stopping.cancel();
}
