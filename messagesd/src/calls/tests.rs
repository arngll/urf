// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use messagesd_client::forward::Handle;
use urf::dial::Address;
use urf::station::wire::Client;
use urf::stationd::lookup::Service;
use urf::stationd::testing::stationd::Stationd;
use urf_config::{ForwardRemoteConfig, MailConfig};
use urf_mail::message::testing::{self, NOW, new_message};

use super::program::{LONGEST, Rfmsgsfwd, Settings};
use super::*;
use crate::store::Stores;
use crate::test_util::{served_as, stores};

const WITHIN: Duration = Duration::from_secs(20);
const WITHOUT_ONE: Duration = Duration::from_millis(300);

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn stopping() -> Called {
    Called::Failed("the station is shutting down".to_owned())
}

fn script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("rfmsgsfwd");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn mail() -> MailConfig {
    let partners = ["W1AW-3", "VK2DOT"].map(|partner| ForwardRemoteConfig::new(id(partner)));
    MailConfig { forward_remotes: partners.to_vec(), ..MailConfig::default() }
}

fn registered() -> Stationd {
    Stationd::registered_as(Client::made([0x0A, 0xB1]))
}

async fn running(stationd: &Stationd, path: PathBuf, longest: Duration) -> crate::Station {
    let messagesd_at = (Service::Messagesd, Address::Unix("/run/urf/messagesd.sock".into()));
    let program = Rfmsgsfwd::new(Settings {
        path,
        station: id("N7LEM"),
        mail: &mail(),
        directory: [messagesd_at].into_iter().collect(),
        stationd: stationd.socket().await,
        longest,
    });
    crate::Station {
        mail: mail(),
        program: Arc::new(program),
        ..crate::test_util::station(&id("N7LEM"))
    }
}

fn stores_with_a_message_for_w1aw_3() -> Stores {
    let stores = stores();
    let new = urf_mail::message::New {
        dst: testing::station("VK2DOT", "NOAM"),
        ..new_message(urf_mail::message::Type::Personal, "N7LEM", "VK2DOT", "Hello", NOW)
    };
    let queued = stores.messages.create_message(new, "hello").unwrap();
    stores.messages.enqueue_for_remotes(queued, vec![id("W1AW-3")], NOW).unwrap();
    stores
}

struct Station {
    messagesd: messagesd_client::Client,
    forward: Handle,
    failures: u32,
}

impl Station {
    async fn with(path: PathBuf, longest: Duration) -> Self {
        Self::started_by(&registered(), path, longest).await
    }

    async fn started_by(stationd: &Stationd, path: PathBuf, longest: Duration) -> Self {
        let station = running(stationd, path, longest).await;
        let served = served_as(stores_with_a_message_for_w1aw_3(), station);
        let messagesd = served.client;
        Self { forward: messagesd.forward(), messagesd, failures: 0 }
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
                let history = self.messagesd.hadr.destinations().await.unwrap();
                if let [continent] = &history[..]
                    && let [partner] = &continent.partners[..]
                    && partner.fail_count == self.failures
                {
                    assert_eq!((&continent.dst, partner.success_count), (&"NA".into(), 0));
                    return partner.id;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(WITHIN, told).await.unwrap()
    }

    async fn is_told_of_no_failure(&self) -> bool {
        tokio::time::sleep(WITHOUT_ONE).await;
        self.messagesd.hadr.destinations().await.unwrap().is_empty()
    }

    async fn stop(self) {
        tokio::time::timeout(WITHIN, self.messagesd.quiesce()).await.unwrap().unwrap();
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
    let station = Station::with(script(dir.path(), &body), LONGEST).await;
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(
        text_of(&dir.path().join("given")).await,
        "W1AW-3\nstation\nURF_PACKETD_CLIENT=0ab1\nURF_STANZA=rfmsgsfwd {\nURF_STATION=N7LEM\n"
    );
    station.stop().await;
}

#[tokio::test]
async fn each_program_is_given_the_packetd_client_that_stationd_has_when_it_is_started() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "cd {}\necho \"$URF_PACKETD_CLIENT\" > part.$1\nmv part.$1 $1",
        dir.path().display()
    );
    let stationd = registered();
    let station = Station::started_by(&stationd, script(dir.path(), &body), LONGEST).await;
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(text_of(&dir.path().join("W1AW-3")).await, "0ab1\n");
    stationd.registers_as(Client::made([0x0C]));
    assert_eq!(station.call("VK2DOT").await, Called::Started);
    assert_eq!(text_of(&dir.path().join("VK2DOT")).await, "0c\n");
    station.stop().await;
}

#[tokio::test]
async fn a_call_while_stationd_has_no_packetd_client_fails_and_starts_no_program() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!("echo \"$URF_PACKETD_CLIENT\" >> {}/started", dir.path().display());
    let stationd = Stationd::default();
    let mut station = Station::started_by(&stationd, script(dir.path(), &body), LONGEST).await;
    let why = "stationd is not registered with packetd";
    assert_eq!(station.call("W1AW-3").await, Called::Failed(why.to_owned()));
    assert_eq!(station.told_failed().await, id("W1AW-3"));
    assert!(!dir.path().join("started").exists());

    stationd.registers_as(Client::made([0x0C]));
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    assert_eq!(text_of(&dir.path().join("started")).await, "0c\n");
    station.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_call_while_stationd_does_not_answer_fails_after_five_seconds_and_starts_no_program() {
    let dir = tempfile::tempdir().unwrap();
    let program = script(dir.path(), &format!("echo > {}/started", dir.path().display()));
    let stationd = Stationd::that_does_not_answer();
    let mut station = Station::started_by(&stationd, program, LONGEST).await;
    let began = Instant::now();
    let why = "stationd: no reply within 5s";
    assert_eq!(station.call("W1AW-3").await, Called::Failed(why.to_owned()));
    assert_eq!(began.elapsed().as_secs(), 5);
    assert_eq!(station.told_failed().await, id("W1AW-3"));
    assert!(!dir.path().join("started").exists());
    station.stop().await;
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
    let why = "cannot run /no/such/program: No such file or directory (os error 2)";
    assert_eq!(station.call("W1AW-3").await, Called::Failed(why.to_owned()));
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

    station.forward.stop_forwarding().await.unwrap();
    assert_eq!(station.call("VK2DOT").await, stopping());
    std::fs::write(dir.path().join("ask"), "").unwrap();
    text_of(&dir.path().join("answered")).await;
    assert!(!dir.path().join("stopped").exists());

    station.stop().await;
    assert_eq!(std::fs::read_to_string(dir.path().join("stopped")).unwrap(), "\n");
    assert_eq!(std::fs::read_to_string(dir.path().join("started")).unwrap(), "W1AW-3\n");
}

#[tokio::test]
async fn a_messagesd_that_is_told_to_stop_ends_its_programs_and_records_no_failure() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "cd {}\ntrap 'echo > stopped; exit 1' TERM\necho > up\nwhile :; do sleep 0.1; done",
        dir.path().display()
    );
    let station = running(&registered(), script(dir.path(), &body), LONGEST).await;
    let crate::Started { router, programs } =
        crate::start(stores_with_a_message_for_w1aw_3(), station).unwrap();
    let socket = urf::stationd::testing::serving::on_this_runtime(router);
    let messagesd = messagesd_client::Client::over(socket).unwrap();
    let station = Station { forward: messagesd.forward(), messagesd, failures: 0 };
    assert_eq!(station.call("W1AW-3").await, Called::Started);
    text_of(&dir.path().join("up")).await;

    tokio::time::timeout(WITHIN, programs.end()).await.unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("stopped")).unwrap(), "\n");
    assert_eq!(station.call("VK2DOT").await, stopping());
    assert!(station.is_told_of_no_failure().await);
}
