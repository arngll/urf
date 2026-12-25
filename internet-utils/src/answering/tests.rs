// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;

use bytes::Bytes;

use super::*;
use crate::handler::Protocol as Named;
use urf::circuit::pair;
use urf::circuit::{Close, Received};
use urf::config::services::Name;
use urf::dial;
use urf::station::testing::{id, who};
use urf::stationd::testing::serving::Listening;
use urf::telemetry::testing::{keep_warnings, warnings_about};

const WITHIN: Duration = Duration::from_secs(20);
const SERVICES: &str = r#"
station { id "N7LEM" }
services {
    chat {
        address tcp "127.0.0.1" 8010
        link { remote "VK2DOT" }
    }
    spawn "HI" {
        command "/bin/sh" "-c" "echo hello $URF_REMOTE_USER; read line; echo $line"
        address tcp "127.0.0.1" 8011
        attach "socket"
    }
    spawn "WAITS" {
        command "/bin/sh" "-c" "trap 'echo ended; exit 0' TERM; echo up; while :; do sleep 0.1; done"
        address tcp "127.0.0.1" 8012
        attach "socket"
    }
    spawn "telnet" {
        command "/bin/sh" "-c" "echo the menu for $URF_REMOTE_USER"
        address tcp "127.0.0.1" 8013
        attach "socket"
    }
}
ttylink {
    address tcp "127.0.0.1" 87
    operator { address tcp "127.0.0.1" 9030; callsign "N7LEM"; slots 1; }
}
"#;
const TELLS: &str = "#!/bin/sh\n\
                     echo \"$1 $URF_REMOTE_USER $URF_PROTOCOL $URF_AUTHENTICATED $URF_MAY_TRANSMIT\"\n";

struct Station {
    users: userd_client::Client,
    answering: Answering,
    stop: CancellationToken,
    _userd: Option<Listening>,
    _dir: tempfile::TempDir,
}

fn program(directory: &Path, name: &str) {
    let path = directory.join(name);
    std::fs::write(&path, TELLS).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn station_with(userd: impl FnOnce(&Path) -> Option<Listening>) -> Station {
    let dir = tempfile::tempdir().unwrap();
    program(dir.path(), "ubbnode");
    program(dir.path(), "sftp");
    let path = dir.path().join("userd.sock");
    let userd = userd(&path);
    let address = dial::Address::Unix(path);
    let given = Given {
        protocol: Named::Telnet,
        station: id("N7LEM"),
        remote: "192.0.2.7:4711".parse().unwrap(),
        local: "127.0.0.1:8010".parse().unwrap(),
        config: dir.path().join("station.kdl"),
        stanza: String::new(),
        tls: None,
    };
    let config = urf::config::parse_kdl_station_config(SERVICES).unwrap().into_config();
    let directory = [(lookup::Service::Userd, address.clone())].into_iter().collect();
    let stop = CancellationToken::new();
    let programs = dir.path().to_owned();
    Station {
        users: userd_client::Client::at(&address).unwrap(),
        answering: Answering::new(&config, &given, directory, programs, stop.clone()).unwrap(),
        stop,
        _userd: userd,
        _dir: dir,
    }
}

fn station() -> Station {
    station_with(|path| {
        let listener = UnixListener::bind(path).unwrap();
        Some(userd::test_util::listening(listener, Path::new(":memory:")))
    })
}

fn visitor(caller: &str) -> Visitor {
    Visitor {
        id: id(caller),
        protocol: Protocol::Telnet,
        authenticated: true,
        may_transmit: true,
        local_echo: true,
        size: None,
    }
}

async fn rest(circuit: &mut Circuit) -> String {
    let mut heard = Vec::new();
    loop {
        match tokio::time::timeout(WITHIN, circuit.recv()).await.expect("it ends") {
            Ok(Received::Data(data)) => heard.extend_from_slice(&data),
            Ok(Received::Terminal(_)) => {}
            Ok(Received::Closed(close)) => {
                assert_eq!(close, Close::normal());
                return String::from_utf8(heard).unwrap();
            }
            other => panic!("{other:?} after {heard:?}"),
        }
    }
}

async fn hears(circuit: &mut Circuit, expected: &str) {
    let mut heard = Vec::new();
    while heard.len() < expected.len() {
        match tokio::time::timeout(WITHIN, circuit.recv()).await.expect("it is said") {
            Ok(Received::Data(data)) => heard.extend_from_slice(&data),
            Ok(Received::Terminal(_)) => {}
            other => panic!("{other:?} before {expected:?}"),
        }
    }
    assert_eq!(String::from_utf8(heard).unwrap(), expected);
}

fn named(service: &'static str) -> Destination {
    Destination::Service(Name::given(service))
}

impl Station {
    async fn tells(&self, destination: Destination, visitor: Visitor) -> String {
        let (mut ours, theirs) = pair(8);
        let (told, ()) =
            tokio::join!(rest(&mut ours), self.answering.answer(&destination, visitor, theirs));
        told
    }

    async fn tells_over_sftp(&self, visitor: Visitor) -> String {
        let (mut ours, theirs) = pair(8);
        let (told, ()) = tokio::join!(rest(&mut ours), self.answering.sftp(visitor, theirs));
        told
    }
}

#[tokio::test]
async fn a_caller_reaches_the_service_of_the_listener_and_a_link_partner_is_a_user_like_any() {
    let station = station();
    assert_eq!(
        station.tells(Destination::Node, visitor("KZ2X")).await,
        "node KZ2X telnet true true\r\n"
    );
    assert_eq!(
        station.tells(named("chat"), visitor("VK2DOT")).await,
        "chat VK2DOT telnet true true\r\n"
    );
    let unproved = Visitor { authenticated: false, may_transmit: false, ..visitor("KZ2X") };
    assert_eq!(station.tells(Destination::Node, unproved).await, "node KZ2X telnet  \r\n");
}

#[tokio::test]
async fn a_spawn_service_named_telnet_has_its_own_callers_and_not_the_nodes() {
    let station = station();
    assert_eq!(station.tells(named("telnet"), visitor("KZ2X")).await, "the menu for KZ2X\n");
    assert_eq!(
        station.tells(Destination::Node, visitor("KZ2X")).await,
        "node KZ2X telnet true true\r\n"
    );
}

#[tokio::test]
async fn a_caller_of_a_program_that_wants_a_socket_is_relayed_to_it() {
    let station = station();
    let (mut ours, theirs) = pair(4);
    let service = named("HI");
    let conversation = async {
        hears(&mut ours, "hello KZ2X\n").await;
        ours.send(Bytes::from_static(b"73\n")).await.unwrap();
        assert_eq!(rest(&mut ours).await, "73\n");
    };
    tokio::join!(conversation, station.answering.answer(&service, visitor("KZ2X"), theirs));
}

#[tokio::test]
async fn sftp_is_run_for_a_caller_who_asks_for_it() {
    let station = station();
    let sftp = Visitor { protocol: Protocol::Sftp, ..visitor("KZ2X") };
    assert_eq!(
        station.tells_over_sftp(sftp).await,
        format!(" KZ2X {} true true\n", Protocol::Sftp.env_word())
    );
}

#[tokio::test]
async fn a_barred_caller_is_told_so_and_one_who_speaks_sftp_is_only_hung_up_on() {
    let station = station();
    station.users.auth.set_flags(&who("G4KLX"), userd_client::auth::Flags::DISABLED).await.unwrap();
    assert_eq!(
        station.tells(Destination::Node, visitor("G4KLX-2")).await,
        "G4KLX-2 is not allowed here.\r\n"
    );
    assert_eq!(station.tells_over_sftp(visitor("G4KLX")).await, "");
}

const UNCHECKED: &str = "The station cannot check who you are right now. Call again later.\r\n";

fn station_whose_userd_is_silent() -> (Station, UnixListener) {
    let mut silent = None;
    let station = station_with(|path| {
        silent = Some(UnixListener::bind(path).unwrap());
        None
    });
    (station, silent.unwrap())
}

#[tokio::test]
async fn a_caller_is_told_to_call_again_when_userd_is_not_there() {
    let station = station_with(|_| None);
    assert_eq!(station.tells(Destination::Node, visitor("KZ2X")).await, UNCHECKED);
}

#[tokio::test(start_paused = true)]
async fn a_caller_is_told_to_call_again_when_userd_does_not_answer_within_five_seconds() {
    keep_warnings();
    let (station, _silent) = station_whose_userd_is_silent();
    let asked = tokio::time::Instant::now();
    let told = station.tells(Destination::Node, visitor("G4KLX-7")).await;
    assert_eq!((told.as_str(), asked.elapsed()), (UNCHECKED, Duration::from_secs(5)));
    assert_eq!(
        warnings_about("G4KLX-7"),
        ["G4KLX-7 cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test(start_paused = true)]
async fn one_who_speaks_sftp_is_only_hung_up_on_when_userd_does_not_answer() {
    let (station, _silent) = station_whose_userd_is_silent();
    let asked = tokio::time::Instant::now();
    let told = station.tells_over_sftp(visitor("G4KLX-8")).await;
    assert_eq!((told.as_str(), asked.elapsed()), ("", Duration::from_secs(5)));
}

#[tokio::test]
async fn telling_it_to_stop_ends_the_program_whose_last_words_still_reach_the_caller() {
    let station = station();
    let (mut ours, theirs) = pair(4);
    let service = named("WAITS");
    let conversation = async {
        hears(&mut ours, "up\n").await;
        station.stop.cancel();
        assert_eq!(rest(&mut ours).await, "ended\n");
    };
    tokio::join!(conversation, station.answering.answer(&service, visitor("KZ2X"), theirs));
}

#[tokio::test]
async fn a_party_is_hung_up_on_when_ttylink_is_not_to_be_found() {
    let station = station();
    assert_eq!(station.tells(named("ttylink"), visitor("KZ2X")).await, "");
    let (mut ours, theirs) = pair(4);
    assert!(station.answering.operate(who("N7LEM"), theirs).await.is_none());
    assert_eq!(rest(&mut ours).await, "");
}
