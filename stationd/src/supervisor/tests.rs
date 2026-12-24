// SPDX-License-Identifier: ISC

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};

use super::*;

const WITHIN: Duration = Duration::from_secs(20);
const S: Duration = Duration::from_secs(1);

#[test]
fn a_service_that_keeps_failing_is_started_after_longer_and_longer_waits() {
    let mut restarts = Restarts::default();
    let waits: Vec<_> = (0..8).map(|_| restarts.after(S, false)).collect();
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60].map(|n| Some(S * n)));
}

#[test]
fn a_service_that_stayed_up_a_minute_is_started_after_a_second_again() {
    let mut restarts = Restarts::default();
    for _ in 0..3 {
        restarts.after(S, false);
    }
    assert_eq!(restarts.after(S * 60 - Duration::from_millis(1), false), Some(S * 8));
    assert_eq!(restarts.after(S * 60, false), Some(S));
    assert_eq!(restarts.after(S, false), Some(S * 2));
}

#[test]
fn a_service_that_ends_while_the_station_stops_is_left_down() {
    let mut restarts = Restarts::default();
    assert_eq!(restarts.after(S, true), None);
    assert_eq!(restarts.after(S * 3600, true), None);
}

#[test]
fn a_service_logs_as_the_station_is_configured_to_where_the_environment_does_not_say() {
    let telemetry = TelemetryConfig {
        otlp_endpoint: Some("http://localhost:4317".to_owned()),
        service_name: Some("n7lem".to_owned()),
        log_filter: "debug".to_owned(),
    };
    assert_eq!(
        environment(&telemetry, |_| false),
        [
            ("RUST_LOG", "debug".to_owned()),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4317".to_owned()),
        ]
    );
    assert_eq!(
        environment(&telemetry, |name| name == "RUST_LOG"),
        [("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4317".to_owned())]
    );
    assert_eq!(
        environment(&TelemetryConfig::default(), |_| false),
        [("RUST_LOG", "info".to_owned())]
    );
}

fn script(dir: &Path, service: Service, body: &str) -> Program {
    let path = dir.join(format!("{service}.sh"));
    std::fs::write(&path, format!("#!/bin/sh\ncd {}\n{body}\n", dir.display())).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    Program { service, path, stanza: format!("{service} {{}}\n"), takes_descriptors: false }
}

fn supervised(dir: &Path, programs: Vec<Program>) -> Supervisor {
    let packetd = (Service::Packetd, "unix:/run/packetd.sock".parse().unwrap());
    Supervisor::start(&dir.join("sockets"), programs, [packetd], &TelemetryConfig::default())
        .unwrap()
}

async fn holds(path: PathBuf, wanted: impl Fn(&str) -> bool) -> String {
    let read = async {
        loop {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if wanted(&text) {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(WITHIN, read)
        .await
        .unwrap_or_else(|_| panic!("{}: {:?}", path.display(), std::fs::read_to_string(&path)))
}

const UNTIL_KILLED: &str = "while :; do sleep 0.1; done";

#[tokio::test]
async fn every_services_socket_is_there_before_the_first_service_starts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sockets")).unwrap();
    std::fs::write(dir.path().join("sockets/userd.sock"), "left by an earlier run").unwrap();
    let programs = vec![
        script(dir.path(), Service::Userd, &format!("ls sockets > listed\n{UNTIL_KILLED}")),
        script(dir.path(), Service::Chatd, UNTIL_KILLED),
    ];
    let supervisor = supervised(dir.path(), programs);
    let listed = holds(dir.path().join("listed"), |text| text.lines().count() == 2).await;
    assert_eq!(listed, "chatd.sock\nuserd.sock\n");
    std::os::unix::net::UnixStream::connect(dir.path().join("sockets/userd.sock")).unwrap();
    supervisor.stop().await;
}

#[tokio::test]
async fn a_service_reads_its_own_block_and_then_end_of_file() {
    let dir = tempfile::tempdir().unwrap();
    let programs = vec![script(
        dir.path(),
        Service::Userd,
        &format!("cat > read\necho end >> read\n{UNTIL_KILLED}"),
    )];
    let supervisor = supervised(dir.path(), programs);
    let read = holds(dir.path().join("read"), |text| text.ends_with("end\n")).await;
    assert_eq!(read, "userd {}\nend\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn messagesd_is_given_the_station_and_its_directory_and_is_found_at_its_socket() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = urf::test_util::test_config();
    config.storage.sqlite_data_dir = "/var/lib/urf".into();
    let mut messagesd = script(
        dir.path(),
        Service::Messagesd,
        &format!("cat > read\necho end >> read\n{UNTIL_KILLED}"),
    );
    messagesd.stanza = config.messagesd_stanza();
    let supervisor = supervised(dir.path(), vec![messagesd]);
    let read = holds(dir.path().join("read"), |text| text.ends_with("end\n")).await;
    assert_eq!(read, "messagesd {\n    id N7LEM\n    storage \"/var/lib/urf\"\n}\nend\n");
    let socket = Address::Unix(dir.path().join("sockets/messagesd.sock"));
    assert_eq!(supervisor.directory().get(Service::Messagesd), Some(&socket));
    supervisor.stop().await;
}

#[tokio::test]
async fn a_service_that_exits_is_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let programs = vec![script(dir.path(), Service::Userd, "echo started >> log\nexit 3")];
    let supervisor = supervised(dir.path(), programs);
    let log = holds(dir.path().join("log"), |text| text.lines().count() == 2).await;
    assert_eq!(log, "started\nstarted\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn services_are_asked_to_stop_in_the_reverse_of_the_order_they_started_in() {
    let dir = tempfile::tempdir().unwrap();
    let body = |service| {
        format!("trap 'echo {service} >> log; exit 0' TERM\necho up > {service}.up\n{UNTIL_KILLED}")
    };
    let programs = [Service::Userd, Service::Messagesd, Service::Chatd]
        .map(|service| script(dir.path(), service, &body(service)));
    let supervisor = supervised(dir.path(), programs.into());
    for up in ["userd.up", "messagesd.up", "chatd.up"] {
        holds(dir.path().join(up), |text| text == "up\n").await;
    }
    supervisor.stop().await;
    let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
    assert_eq!(log, "chatd\nmessagesd\nuserd\n");
}

#[tokio::test]
async fn the_directory_names_each_services_socket_and_packetds() {
    let dir = tempfile::tempdir().unwrap();
    let programs = vec![script(dir.path(), Service::Userd, UNTIL_KILLED)];
    let supervisor = supervised(dir.path(), programs);
    let userd = Address::Unix(dir.path().join("sockets/userd.sock"));
    let packetd = "unix:/run/packetd.sock".parse().unwrap();
    assert_eq!(supervisor.directory().get(Service::Userd), Some(&userd));
    assert_eq!(supervisor.directory().get(Service::Packetd), Some(&packetd));
    assert_eq!(supervisor.directory().get(Service::Chatd), None);
    supervisor.stop().await;
}

fn connection() -> OwnedFd {
    std::os::unix::net::UnixStream::pair().unwrap().0.into()
}

#[tokio::test]
async fn only_a_service_that_takes_descriptors_is_started_with_a_socket_for_them() {
    let dir = tempfile::tempdir().unwrap();
    let body = |service| {
        format!("[ -S /dev/fd/5 ] && echo yes > {service} || echo no > {service}\n{UNTIL_KILLED}")
    };
    let userd = script(dir.path(), Service::Userd, &body(Service::Userd));
    let chatd = script(dir.path(), Service::Chatd, &body(Service::Chatd));
    let supervisor =
        supervised(dir.path(), vec![userd, Program { takes_descriptors: true, ..chatd }]);
    assert_eq!(holds(dir.path().join("userd"), |text| !text.is_empty()).await, "no\n");
    assert_eq!(holds(dir.path().join("chatd"), |text| !text.is_empty()).await, "yes\n");
    assert!(supervisor.passer(Service::Userd).is_none());
    assert!(supervisor.passer(Service::Chatd).is_some());
    supervisor.stop().await;
}

#[tokio::test]
async fn a_descriptor_is_passed_to_a_service_only_while_the_service_is_running() {
    let dir = tempfile::tempdir().unwrap();
    let once =
        "[ -e started ] && exec sleep 60\ntouch started\nwhile ! [ -e go ]; do sleep 0.1; done";
    let chatd = Program { takes_descriptors: true, ..script(dir.path(), Service::Chatd, once) };
    let supervisor = supervised(dir.path(), vec![chatd]);
    let passer = supervisor.passer(Service::Chatd).unwrap();
    assert!(passer.pass(1, connection().as_fd()).is_ok());

    std::fs::write(dir.path().join("go"), "").unwrap();
    let refused = async {
        while passer.pass(1, connection().as_fd()).is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(WITHIN, refused).await.expect("the service ends");
    let passed_again = async {
        while passer.pass(1, connection().as_fd()).is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(WITHIN, passed_again).await.expect("the service starts again");

    supervisor.stop().await;
    let error = passer.pass(1, connection().as_fd()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotConnected);
}

async fn shell(script: &str) -> Child {
    let mut child = Command::new("/bin/sh")
        .args(["-c", &format!("{script}\necho up\n{UNTIL_KILLED}")])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut up = String::new();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    output.read_line(&mut up).await.unwrap();
    assert_eq!(up, "up\n");
    child
}

#[tokio::test]
async fn a_process_is_asked_to_stop_and_killed_only_when_it_does_not() {
    let grace = Duration::from_millis(500);
    let mut willing = shell("trap 'exit 7' TERM").await;
    assert_eq!(terminate(&mut willing, WITHIN).await.unwrap().code(), Some(7));
    let mut deaf = shell("trap '' TERM").await;
    assert_eq!(terminate(&mut deaf, grace).await.unwrap().signal(), Some(9));
}
