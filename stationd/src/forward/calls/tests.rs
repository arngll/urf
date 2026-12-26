// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use messagesd::test_util::{served, served_with};
use messagesd_client::hadr;
use urf::dial::Address;
use urf::packetd::Protocol;
use urf::stationd::lookup::Service;
use urf::telemetry::TelemetryConfig;
use urf_config::{ForwardRemoteConfig, MailConfig};
use urf_mail::message::testing::{self, NOW, new_message};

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
    forward: Handle,
    hadr: hadr::Handle,
    failures: u32,
    placing: JoinHandle<()>,
    arriving: CancellationToken,
    stopping: CancellationToken,
}

impl Station {
    async fn with(path: PathBuf, longest: Duration) -> Self {
        let partners = ["W1AW-3", "VK2DOT"].map(|partner| ForwardRemoteConfig::new(id(partner)));
        let mail = MailConfig { forward_remotes: partners.to_vec(), ..MailConfig::default() };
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
        let messagesd = messagesd_that_also_knows_k1abc(mail);
        let forward = messagesd.forward(&[]);
        let (arriving, stopping) = (CancellationToken::new(), CancellationToken::new());
        let placing = spawn(
            Setup {
                forward: forward.clone(),
                partners: partners.iter().map(|partner| partner.id).collect(),
                program: Arc::new(program),
            },
            arriving.clone(),
            stopping.clone(),
        );
        let station =
            Self { forward, hadr: messagesd.hadr, failures: 0, placing, arriving, stopping };
        station.answers_for_k1abc(Called::NotAPartner).await;
        station
    }

    async fn answers_for_k1abc(&self, expected: Called) {
        let answered = async {
            while self.call("K1ABC").await != expected {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(WITHIN, answered).await.unwrap();
    }

    async fn call(&self, partner: &str) -> Called {
        let partner = id(partner);
        let called = self.forward.forward_now(&partner);
        tokio::time::timeout(WITHIN, called).await.unwrap().unwrap()
    }

    async fn told_failed(&mut self) -> station::Id {
        self.failures += 1;
        let told = async {
            loop {
                let history = self.hadr.destinations().await.unwrap();
                if let [continent] = &history[..]
                    && let [partner] = &continent.partners[..]
                    && partner.fail_count == self.failures
                {
                    assert_eq!((continent.dst.as_str(), partner.success_count), ("NA", 0));
                    return partner.id;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(WITHIN, told).await.unwrap()
    }

    async fn is_told_of_no_failure(&self) -> bool {
        tokio::time::sleep(WITHOUT_ONE).await;
        self.hadr.destinations().await.unwrap().is_empty()
    }

    async fn stop(self) {
        self.arriving.cancel();
        self.stopping.cancel();
        tokio::time::timeout(WITHIN, self.placing).await.unwrap().unwrap();
    }
}

fn messagesd_that_also_knows_k1abc(mut mail: MailConfig) -> messagesd_client::Client {
    mail.forward_remotes.push(ForwardRemoteConfig::new(id("K1ABC")));
    let messagesd = served_with(mail);
    let new = urf_mail::message::New {
        dst: testing::station("VK2DOT", "NOAM"),
        ..new_message(urf_mail::message::Type::Personal, "N7LEM", "VK2DOT", "Hello", NOW)
    };
    let queued = messagesd.stores.messages.create_message(new, "hello").unwrap();
    messagesd.stores.messages.enqueue_for_remotes(queued, vec![id("W1AW-3")], NOW).unwrap();
    messagesd.client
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
    let station = Station::with(script(dir.path(), &body), LONGEST).await;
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
    let station = Station::with(script(dir.path(), &body), LONGEST).await;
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
    let station = Station::with(script(dir.path(), "exit 0"), LONGEST).await;
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert!(station.is_told_of_no_failure().await);
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_fails_is_a_failed_call_and_the_partner_can_be_called_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut station = Station::with(script(dir.path(), "exit 1"), LONGEST).await;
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
    let mut station = Station::with(script(dir.path(), "kill -KILL $$"), LONGEST).await;
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(station.told_failed().await, id("W1AW-3"));
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_outlives_its_bound_is_ended_and_is_a_failed_call() {
    let dir = tempfile::tempdir().unwrap();
    let program = script(dir.path(), "exec sleep 60");
    let mut station = Station::with(program, Duration::from_millis(200)).await;
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(station.told_failed().await, id("W1AW-3"));
    station.stop().await;
}

#[tokio::test]
async fn a_program_that_cannot_be_started_is_a_failed_call() {
    let mut station = Station::with("/no/such/program".into(), LONGEST).await;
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
    let station = Station::with(script(dir.path(), &body), LONGEST).await;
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
    let station = Station::with(script(dir.path(), &body), LONGEST).await;
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    text_of(&dir.path().join("started")).await;

    station.arriving.cancel();
    station.answers_for_k1abc(Called::Failed).await;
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
    let forward = served().client.forward(&[]);
    let stopping = CancellationToken::new();
    spawn(
        Setup { forward: forward.clone(), partners: HashSet::new(), program: Arc::new(Nothing) },
        stopping.clone(),
        stopping.clone(),
    );
    for _ in 0..2 {
        let mut calls = forward.place_calls().await.unwrap();
        let call = tokio::time::timeout(Duration::from_secs(60), calls.recv()).await;
        assert!(matches!(call, Ok(None)), "{call:?}");
    }
    stopping.cancel();
}
