// SPDX-License-Identifier: ISC

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::*;

const WITHIN: Duration = Duration::from_secs(20);
const S: Duration = Duration::from_secs(1);
const CHILD: &str = "URF_SUPERVISOR_CHILD";
const GIVEN_TEST: &str =
    "supervisor::tests::no_program_is_given_a_urf_variable_that_stationd_was_started_with";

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

fn executable(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(format!("{name}.sh"));
    std::fs::write(&path, format!("#!/bin/sh\ncd {}\n{body}\n", dir.display())).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn script(dir: &Path, service: Service, body: &str) -> ServiceProgram {
    ServiceProgram {
        service,
        path: executable(dir, &service.to_string(), body),
        stanza: format!("{service} {{}}\n"),
        config: None,
        takes_descriptors: false,
    }
}

fn operated(dir: &Path, name: &'static str, args: &[&str], body: &str) -> Program {
    let path = executable(dir, name, body);
    Program::with_arguments(name, path, args.iter().map(Into::into).collect())
}

fn bound(dir: &Path, programs: Vec<ServiceProgram>) -> Services {
    let packetd = (Service::Packetd, "unix:/run/packetd.sock".parse().unwrap());
    let telemetry = TelemetryConfig::default();
    let station = Station { started: jiff::Timestamp::UNIX_EPOCH };
    let sockets = Locked::open(&dir.join("sockets")).unwrap();
    Services::bind(&sockets, programs, [packetd], &telemetry, station).unwrap()
}

fn started(programs: Vec<Program>) -> Supervisor {
    let mut supervisor = Supervisor::default();
    supervisor.start(programs);
    supervisor
}

fn supervised(dir: &Path, programs: Vec<ServiceProgram>) -> Supervisor {
    started(bound(dir, programs).programs)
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
    let listed = holds(dir.path().join("listed"), |text| text.lines().count() == 3).await;
    assert_eq!(listed, "chatd.sock\nstationd.lock\nuserd.sock\n");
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
async fn only_a_service_that_reads_the_configuration_is_told_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let body =
        |service| format!("echo \"config ${{URF_CONFIG-unset}}\" > {service}\n{UNTIL_KILLED}");
    let userd = script(dir.path(), Service::Userd, &body(Service::Userd));
    let webd = ServiceProgram {
        config: Some("/etc/urf/station.kdl".into()),
        ..script(dir.path(), Service::Webd, &body(Service::Webd))
    };
    let supervisor = supervised(dir.path(), vec![userd, webd]);
    let written = |text: &str| text.ends_with('\n');
    assert_eq!(holds(dir.path().join("userd"), written).await, "config unset\n");
    assert_eq!(holds(dir.path().join("webd"), written).await, "config /etc/urf/station.kdl\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn no_program_is_given_a_urf_variable_that_stationd_was_started_with() {
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([GIVEN_TEST, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("URF_CONFIG", "/elsewhere/station.kdl")
            .env("URF_SESSION", "7")
            .status()
            .unwrap();
        assert!(status.success(), "{status}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let body =
        |name: &str| format!("env | grep '^URF_' > {name}\necho end >> {name}\n{UNTIL_KILLED}");
    let userd = script(dir.path(), Service::Userd, &body("userd"));
    let webd = ServiceProgram {
        config: Some("/etc/urf/station.kdl".into()),
        ..script(dir.path(), Service::Webd, &body("webd"))
    };
    let mut supervisor = supervised(dir.path(), vec![userd, webd]);
    supervisor.start(vec![operated(dir.path(), "axinetd", &[], &body("axinetd"))]);
    let written = |text: &str| text.ends_with("end\n");
    let webd = "URF_CONFIG=/etc/urf/station.kdl\nend\n";
    for (name, given) in [("userd", "end\n"), ("webd", webd), ("axinetd", "end\n")] {
        assert_eq!(holds(dir.path().join(name), written).await, given, "{name}");
    }
    supervisor.stop().await;
}

#[tokio::test]
async fn messagesd_is_given_the_station_and_its_directory_and_is_found_at_its_socket() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = urf_config::testing::config();
    config.storage.sqlite_data_dir = "/var/lib/urf".into();
    let mut messagesd = script(
        dir.path(),
        Service::Messagesd,
        &format!("cat > read\necho end >> read\n{UNTIL_KILLED}"),
    );
    messagesd.stanza = config.messagesd_stanza();
    let services = bound(dir.path(), vec![messagesd]);
    let supervisor = started(services.programs);
    let read = holds(dir.path().join("read"), |text| text.ends_with("end\n")).await;
    assert_eq!(read, "messagesd {\n    id N7LEM\n    storage \"/var/lib/urf\"\n}\nend\n");
    let socket = Address::Unix(dir.path().join("sockets/messagesd.sock"));
    assert_eq!(services.directory.get(Service::Messagesd), Some(&socket));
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

const UNTIL_TOLD_TO_GO: &str = "echo started >> log\nwhile ! [ -e go ]; do sleep 0.1; done\nexit 3";

async fn ends_after_the_stop_began(dir: &Path, supervisor: Supervisor) {
    holds(dir.join("log"), |text| text == "started\n").await;
    supervisor.restart_nothing();
    std::fs::write(dir.join("go"), "").unwrap();
    let refused = async {
        loop {
            match std::os::unix::net::UnixStream::connect(dir.join("sockets/userd.sock")) {
                Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                Err(refused) => return refused,
            }
        }
    };
    let refused = tokio::time::timeout(WITHIN, refused).await.expect("the socket is closed");
    assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
    supervisor.stop().await;
    assert_eq!(std::fs::read_to_string(dir.join("log")).unwrap(), "started\n");
}

#[tokio::test]
async fn a_service_that_ends_after_the_stop_began_is_not_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let userd = script(dir.path(), Service::Userd, UNTIL_TOLD_TO_GO);
    let supervisor = supervised(dir.path(), vec![userd]);
    ends_after_the_stop_began(dir.path(), supervisor).await;
}

#[tokio::test]
async fn a_program_that_waited_for_packetd_and_ends_after_the_stop_began_is_not_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let userd = script(dir.path(), Service::Userd, UNTIL_TOLD_TO_GO);
    let mut supervisor = Supervisor::default();
    supervisor.start_when(async {}, bound(dir.path(), vec![userd]).programs);
    ends_after_the_stop_began(dir.path(), supervisor).await;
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

#[test]
fn the_directory_names_each_services_socket_and_packetds() {
    let dir = tempfile::tempdir().unwrap();
    let programs = vec![script(dir.path(), Service::Userd, UNTIL_KILLED)];
    let services = bound(dir.path(), programs);
    let userd = Address::Unix(dir.path().join("sockets/userd.sock"));
    let packetd = "unix:/run/packetd.sock".parse().unwrap();
    assert_eq!(services.directory.get(Service::Userd), Some(&userd));
    assert_eq!(services.directory.get(Service::Packetd), Some(&packetd));
    assert_eq!(services.directory.get(Service::Chatd), None);
}

#[tokio::test]
async fn a_program_is_given_its_arguments_and_no_input_and_no_socket() {
    let dir = tempfile::tempdir().unwrap();
    let args = ["--listen", "/run/axinetd/udp0.sock", "two words"];
    let body = format!(
        "printf '%s\\n' \"$@\" > given\ncat >> given\n\
         for n in 3 4 5; do [ -S /dev/fd/$n ] && echo socket $n >> given; done\n\
         echo end >> given\n{UNTIL_KILLED}"
    );
    let supervisor = started(vec![operated(dir.path(), "axinetd", &args, &body)]);
    let given = holds(dir.path().join("given"), |text| text.ends_with("end\n")).await;
    assert_eq!(given, "--listen\n/run/axinetd/udp0.sock\ntwo words\nend\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn a_client_of_packetd_with_a_stanza_is_given_it_and_the_station_socket_and_no_listener() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "cat > given\n\
         for n in 3 4 5; do [ -S /dev/fd/$n ] && echo socket $n >> given; done\n\
         echo end >> given\n{UNTIL_KILLED}"
    );
    let path = executable(dir.path(), "lsockemud", &body);
    let services = bound(dir.path(), Vec::new());
    let stanza = "lsockemud {\n    user 1000 KZ2X\n}\n".to_owned();
    let mut supervisor = Supervisor::default();
    supervisor.start_when(async {}, vec![services.client("lsockemud", path, stanza)]);
    let given = holds(dir.path().join("given"), |text| text.ends_with("end\n")).await;
    assert_eq!(given, "lsockemud {\n    user 1000 KZ2X\n}\nsocket 3\nend\n");
    let made = std::fs::read_dir(dir.path().join("sockets")).unwrap();
    let made: Vec<_> = made.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(made, ["stationd.lock"]);
    supervisor.stop().await;
}

#[tokio::test]
async fn a_program_that_exits_is_started_again_with_the_same_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let body = "echo \"$@\" >> log\nexit 3";
    let supervisor = started(vec![operated(dir.path(), "packetd", &["packetd.kdl"], body)]);
    let log = holds(dir.path().join("log"), |text| text.lines().count() == 2).await;
    assert_eq!(log, "packetd.kdl\npacketd.kdl\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn programs_and_services_are_stopped_in_the_reverse_of_the_order_they_started_in() {
    let dir = tempfile::tempdir().unwrap();
    let body = |name: &str| {
        format!("trap 'echo {name} >> log; exit 0' TERM\necho up > {name}.up\n{UNTIL_KILLED}")
    };
    let program = |name| operated(dir.path(), name, &[], &body(name));
    let mut supervisor = started(["modem", "axinetd", "packetd"].map(program).into());
    let userd = script(dir.path(), Service::Userd, &body("userd"));
    supervisor.start(bound(dir.path(), vec![userd]).programs);
    supervisor.start_when(async {}, ["aprsd", "ipgated"].map(program).into());
    for name in ["modem", "axinetd", "packetd", "userd", "aprsd", "ipgated"] {
        holds(dir.path().join(format!("{name}.up")), |text| text == "up\n").await;
    }
    supervisor.stop().await;
    let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
    assert_eq!(log, "ipgated\naprsd\nuserd\npacketd\naxinetd\nmodem\n");
}

#[test]
fn a_modem_has_longer_to_stop_than_any_other_program() {
    let dir = tempfile::tempdir().unwrap();
    let limit = |name| operated(dir.path(), name, &[], UNTIL_KILLED).stop_limit;
    assert_eq!(limit("modem"), 25 * S);
    assert_eq!(["axinetd", "packetd", "aprsd"].map(limit), [5 * S; 3]);
    let services = bound(dir.path(), vec![script(dir.path(), Service::Userd, UNTIL_KILLED)]);
    assert_eq!(services.programs[0].stop_limit, 5 * S);
}

#[test]
fn messagesd_has_time_to_end_the_programs_that_forward_before_it_stops() {
    let dir = tempfile::tempdir().unwrap();
    let services = bound(dir.path(), vec![script(dir.path(), Service::Messagesd, UNTIL_KILLED)]);
    assert_eq!(services.programs[0].stop_limit, 10 * S);
}

#[tokio::test]
async fn the_service_that_acts_for_stationds_packetd_client_and_no_other_is_told_which_it_is() {
    let (double, _recorder) = urf::packet::double::Double::recording();
    let packetd = urf::packet::double::serve_at(double).await;
    let client = urf::station::wire::Client::made([0x0A, 0xB1]);
    let packet = Arc::new(Protocol::acting_for(&packetd, client).await);
    let dir = tempfile::tempdir().unwrap();
    let body = |service| {
        format!("echo \"client ${{URF_PACKETD_CLIENT-unset}}\" > {service}\n{UNTIL_KILLED}")
    };
    let services = [Service::Userd, Service::Messagesd]
        .map(|service| script(dir.path(), service, &body(service)));
    let mut services = bound(dir.path(), services.into());
    services.acts_for(Service::Messagesd, &packet);
    let supervisor = started(services.programs);
    let written = |text: &str| text.ends_with('\n');
    assert_eq!(holds(dir.path().join("userd"), written).await, "client unset\n");
    assert_eq!(holds(dir.path().join("messagesd"), written).await, "client 0ab1\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn a_program_that_does_not_stop_is_killed_at_its_own_limit() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!("trap 'echo asked >> log' TERM\necho up > modem.up\n{UNTIL_KILLED}");
    let modem = operated(dir.path(), "modem", &[], &body);
    let supervisor = started(vec![Program { stop_limit: S, ..modem }]);
    holds(dir.path().join("modem.up"), |text| text == "up\n").await;
    let asked = Instant::now();
    supervisor.stop().await;
    assert!((S..5 * S).contains(&asked.elapsed()), "{:?}", asked.elapsed());
    assert_eq!(std::fs::read_to_string(dir.path().join("log")).unwrap(), "asked\n");
}

#[tokio::test]
async fn one_service_is_stopped_before_the_others_and_is_not_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let body = |name: &str| {
        format!("trap 'echo {name} >> log; exit 0' TERM\necho up >> {name}.up\n{UNTIL_KILLED}")
    };
    let services = [Service::Webd, Service::Userd]
        .map(|service| script(dir.path(), service, &body(&service.to_string())));
    let mut supervisor = supervised(dir.path(), services.into());
    for name in ["webd", "userd"] {
        holds(dir.path().join(format!("{name}.up")), |text| text == "up\n").await;
    }
    supervisor.stop_service(Service::Webd).await;
    supervisor.stop_service(Service::Chatd).await;
    let log = || std::fs::read_to_string(dir.path().join("log")).unwrap();
    assert_eq!(log(), "webd\n");
    supervisor.stop().await;
    assert_eq!(log(), "webd\nuserd\n");
    assert_eq!(std::fs::read_to_string(dir.path().join("webd.up")).unwrap(), "up\n");
}

#[tokio::test]
async fn a_program_that_waits_for_packetd_starts_once_packetd_is_ready() {
    let dir = tempfile::tempdir().unwrap();
    let (serves, served) = tokio::sync::oneshot::channel::<()>();
    let ready = async {
        let _ = served.await;
    };
    let aprsd =
        format!("[ -e ready ] && echo after > aprsd || echo before > aprsd\n{UNTIL_KILLED}");
    let userd = format!("echo up > userd.up\n{UNTIL_KILLED}");
    let mut supervisor = Supervisor::default();
    supervisor.start_when(ready, vec![operated(dir.path(), "aprsd", &[], &aprsd)]);
    supervisor.start(vec![operated(dir.path(), "userd", &[], &userd)]);
    holds(dir.path().join("userd.up"), |text| text == "up\n").await;
    std::fs::write(dir.path().join("ready"), "").unwrap();
    serves.send(()).unwrap();
    assert_eq!(holds(dir.path().join("aprsd"), |text| text.ends_with('\n')).await, "after\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn a_program_still_waiting_for_packetd_when_the_station_stops_is_never_started() {
    let dir = tempfile::tempdir().unwrap();
    let aprsd = operated(dir.path(), "aprsd", &[], "echo started > aprsd");
    let mut supervisor = Supervisor::default();
    supervisor.start_when(std::future::pending(), vec![aprsd]);
    tokio::time::timeout(WITHIN, supervisor.stop()).await.expect("nothing to wait for");
    assert!(!dir.path().join("aprsd").exists());
}

#[tokio::test]
async fn a_program_still_waiting_for_packetd_when_the_stop_begins_is_never_started() {
    let dir = tempfile::tempdir().unwrap();
    let (mut serves, served) = tokio::sync::oneshot::channel::<()>();
    let ready = async {
        let _ = served.await;
    };
    let mut supervisor = Supervisor::default();
    supervisor.start_when(ready, vec![operated(dir.path(), "aprsd", &[], "echo up > aprsd")]);
    supervisor.restart_nothing();
    tokio::time::timeout(WITHIN, serves.closed()).await.expect("packetd is waited for no longer");
    supervisor.stop().await;
    assert!(!dir.path().join("aprsd").exists());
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
    let chatd = ServiceProgram { takes_descriptors: true, ..chatd };
    let services = bound(dir.path(), vec![userd, chatd]);
    assert!(services.passer(Service::Userd).is_none());
    assert!(services.passer(Service::Chatd).is_some());
    let supervisor = started(services.programs);
    assert_eq!(holds(dir.path().join("userd"), |text| !text.is_empty()).await, "no\n");
    assert_eq!(holds(dir.path().join("chatd"), |text| !text.is_empty()).await, "yes\n");
    supervisor.stop().await;
}

#[tokio::test]
async fn a_descriptor_is_passed_to_a_service_only_while_the_service_is_running() {
    let dir = tempfile::tempdir().unwrap();
    let once =
        "[ -e started ] && exec sleep 60\ntouch started\nwhile ! [ -e go ]; do sleep 0.1; done";
    let chatd =
        ServiceProgram { takes_descriptors: true, ..script(dir.path(), Service::Chatd, once) };
    let services = bound(dir.path(), vec![chatd]);
    let passer = services.passer(Service::Chatd).unwrap();
    let supervisor = started(services.programs);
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
