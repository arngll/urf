// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use internet_utils::handler::Starts;
use urf::dial::Address;
use urf::stationd::lookup::Service;

const WITHIN: Duration = Duration::from_secs(20);

fn config(services: &str) -> Config {
    let text = format!(
        "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\ntls {{ auto_cert #true }}\n{services}"
    );
    urf_config::parse_kdl_station_config(&text).unwrap().into_config()
}

fn files(name: &str) -> TlsConfig {
    TlsConfig { cert: format!("/{name}/cert.pem").into(), key: format!("/{name}/key.pem").into() }
}

fn listening(services: &str, certificate: Option<&TlsConfig>) -> Result<Vec<Listener>, String> {
    let config = config(services);
    let destinations = Destinations::from_config(&config).unwrap();
    let helpers = Helpers::parse("/usr/lib/urf").unwrap();
    listeners(&config, &destinations, &helpers, certificate).map_err(|e| e.to_string())
}

#[test]
fn a_station_without_a_protocol_that_has_a_program_has_no_listener_for_one() {
    assert_eq!(listening("", None), Ok(vec![]));
    assert_eq!(listening("services { http { address tcp \"*\" 80 } }", None), Ok(vec![]));
}

#[test]
fn each_finger_address_is_a_listener_that_starts_the_program_named_finger() {
    let services = r#"services {
    finger {
        address tcp "127.0.0.1" 79
        address tcp "::1" 7979
    }
}"#;
    let on = |addr: &str| Listener {
        name: "finger".to_owned(),
        protocol: Protocol::Finger,
        program: "/usr/lib/urf/finger".into(),
        addr: addr.parse().unwrap(),
        stanza: "finger {\n    address \"tcp\" \"127.0.0.1\" 79\n    \
                 address \"tcp\" \"::1\" 7979\n}\n"
            .to_owned(),
        tls: None,
    };
    assert_eq!(listening(services, None), Ok(vec![on("127.0.0.1:79"), on("[::1]:7979")]));
}

#[test]
fn every_protocol_with_a_program_is_listed_with_its_own_block_as_the_stanza() {
    let services = r#"services {
    finger { address tcp "127.0.0.1" 79 }
    relay { address tcp "127.0.0.1" 8772 }
    bbs {
        smtp { address tcp "127.0.0.1" 25 }
        pop3 { address tcp "127.0.0.1" 995 { tls {} } }
        nntp { address tcp "::1" 119 }
        imap { address tcp "127.0.0.1" 993 { tls { cert "/own/cert.pem"; key "/own/key.pem" } } }
        ftp { address tcp "127.0.0.1" 21 { tls {} }; passive_ports 60000 60100 }
    }
}"#;
    let plain = |protocol, program: &str, addr: &str, stanza: &str| Listener {
        name: program.to_owned(),
        protocol,
        program: Path::new("/usr/lib/urf").join(program),
        addr: addr.parse().unwrap(),
        stanza: stanza.to_owned(),
        tls: None,
    };
    let secured = |starts, files, listener: Listener| Listener {
        tls: Some(Tls { starts, files }),
        ..listener
    };
    assert_eq!(
        listening(services, Some(&files("station"))),
        Ok(vec![
            plain(
                Protocol::Smtp,
                "smtp",
                "127.0.0.1:25",
                "smtp {\n    address \"tcp\" \"127.0.0.1\" 25\n}\n",
            ),
            secured(
                Starts::Immediately,
                files("station"),
                plain(
                    Protocol::Pop3,
                    "pop3",
                    "127.0.0.1:995",
                    "pop3 {\n    address \"tcp\" \"127.0.0.1\" 995 {\n        tls {\n        }\n    }\n}\n",
                ),
            ),
            plain(
                Protocol::Nntp,
                "nntp",
                "[::1]:119",
                "nntp {\n    address \"tcp\" \"::1\" 119\n}\n",
            ),
            secured(
                Starts::Immediately,
                files("own"),
                plain(
                    Protocol::Imap,
                    "imap",
                    "127.0.0.1:993",
                    "imap {\n    address \"tcp\" \"127.0.0.1\" 993 {\n        tls {\n            \
                     cert \"/own/cert.pem\"\n            key \"/own/key.pem\"\n        }\n    }\n}\n",
                ),
            ),
            secured(
                Starts::OnRequest,
                files("station"),
                plain(
                    Protocol::Ftp,
                    "ftp",
                    "127.0.0.1:21",
                    "ftp {\n    address \"tcp\" \"127.0.0.1\" 21 {\n        tls {\n        }\n    }\n    \
                     passive_ports 60000 60100\n}\n",
                ),
            ),
            plain(
                Protocol::Relay,
                "relay",
                "127.0.0.1:8772",
                "relay {\n    address \"tcp\" \"127.0.0.1\" 8772\n}\n",
            ),
            plain(
                Protocol::Finger,
                "finger",
                "127.0.0.1:79",
                "finger {\n    address \"tcp\" \"127.0.0.1\" 79\n}\n",
            ),
        ])
    );
}

#[test]
fn telnet_ssh_a_spawned_service_and_ttylink_are_listeners_of_telnet_and_of_ssh() {
    let text = r#"services {
    telnet {
        address tcp "192.0.2.1" 23
        address tcp "127.0.0.1" 992 { tls {} }
    }
    ssh { address tcp "127.0.0.1" 22; host_key "/var/lib/urf/key" }
    spawn "WX" {
        command "/usr/local/bin/wx"
        address ax25 "N7LEM-8"
        address tcp "127.0.0.1" 8011
        attach "pty"
    }
    bbs { srp #true }
}
ttylink {
    address ax25 "N7LEM-10"
    address tcp "192.0.2.1" 87
    operator { address tcp "127.0.0.1" 9030; callsign "KZ2X"; slots 1; }
}"#;
    let telnet = |name: &str, addr: &str, serves: &str, unproved: bool| Listener {
        name: name.to_owned(),
        protocol: Protocol::Telnet,
        program: "/usr/lib/urf/telnet".into(),
        addr: addr.parse().unwrap(),
        stanza: format!(
            "telnet {{\n    {serves}\n    srp #true\n    \
             unproved_may_transmit #{unproved}\n}}\n"
        ),
        tls: None,
    };
    let ssh = |name: &str, addr: &str, serves: &str| Listener {
        name: name.to_owned(),
        protocol: Protocol::Ssh,
        program: "/usr/lib/urf/ssh".into(),
        addr: addr.parse().unwrap(),
        stanza: format!("ssh {{\n    host_key \"/var/lib/urf/key\"\n    {serves}\n}}\n"),
        tls: None,
    };
    let secured = Tls { starts: Starts::Immediately, files: files("station") };
    assert_eq!(
        listening(text, Some(&files("station"))),
        Ok(vec![
            telnet("telnet", "192.0.2.1:23", "node", false),
            Listener { tls: Some(secured), ..telnet("telnet", "127.0.0.1:992", "node", true) },
            telnet("ttylink", "192.0.2.1:87", "service \"ttylink\"", false),
            telnet("spawn.WX", "127.0.0.1:8011", "service \"WX\"", true),
            ssh("ssh", "127.0.0.1:22", "node"),
            ssh("ttylink.operator", "127.0.0.1:9030", "operator \"KZ2X\""),
        ])
    );
}

#[test]
fn every_kind_of_service_is_answered_over_telnet_at_each_tcp_address_in_its_block() {
    let text = r#"services {
    node { address tcp "127.0.0.1" 8001 }
    bbs { address tcp "127.0.0.1" 8002 }
    chat {
        address ax25 "N7LEM-4"
        address tcp "127.0.0.1" 8003
        address tcp "192.0.2.1" 8003
    }
    convers { address tcp "127.0.0.1" 8004 }
    spawn "WX" {
        command "/usr/local/bin/wx"
        address tcp "127.0.0.1" 8005
        attach "pty"
    }
    gateway "DX" {
        call netrom "DOTNOD"
        address tcp "127.0.0.1" 8006
    }
}
ttylink {
    address tcp "127.0.0.1" 8007
    operator { address tcp "127.0.0.1" 9030; callsign "KZ2X"; slots 1; }
}"#;
    let mut listed: Vec<_> = listening(text, None)
        .unwrap()
        .into_iter()
        .filter(|listener| listener.protocol == Protocol::Telnet)
        .map(|Listener { name, addr, stanza, .. }| (addr.to_string(), name, stanza))
        .collect();
    listed.sort();
    let telnet = |addr: &str, name: &str, serves: &str, unproved: bool| {
        let stanza = format!(
            "telnet {{\n    {serves}\n    srp #false\n    \
             unproved_may_transmit #{unproved}\n}}\n"
        );
        (addr.to_owned(), name.to_owned(), stanza)
    };
    assert_eq!(
        listed,
        [
            telnet("127.0.0.1:8001", "node", "node", true),
            telnet("127.0.0.1:8002", "bbs", "service \"the BBS\"", true),
            telnet("127.0.0.1:8003", "chat", "service \"chat\"", true),
            telnet("127.0.0.1:8004", "convers", "service \"the conference\"", true),
            telnet("127.0.0.1:8005", "spawn.WX", "service \"WX\"", true),
            telnet("127.0.0.1:8006", "gateway.DX", "service \"DX\"", true),
            telnet("127.0.0.1:8007", "ttylink", "service \"ttylink\"", true),
            telnet("192.0.2.1:8003", "chat", "service \"chat\"", false),
        ]
    );
}

#[test]
fn a_service_at_port_0_does_not_take_the_transmit_setting_of_telnet_at_the_same_host() {
    let text = r#"services {
    telnet {
        address tcp "0.0.0.0" 0
        transmit "anyone"
    }
    spawn "WX" {
        command "/usr/local/bin/wx"
        address tcp "0.0.0.0" 0
        attach "pty"
    }
}"#;
    let listed: Vec<_> = listening(text, None)
        .unwrap()
        .into_iter()
        .map(|Listener { name, addr, stanza, .. }| (name, addr.to_string(), stanza))
        .collect();
    let telnet = |name: &str, serves: &str, unproved: bool| {
        let stanza = format!(
            "telnet {{\n    {serves}\n    srp #false\n    \
             unproved_may_transmit #{unproved}\n}}\n"
        );
        (name.to_owned(), "0.0.0.0:0".to_owned(), stanza)
    };
    assert_eq!(
        listed,
        [telnet("telnet", "node", true), telnet("spawn.WX", "service \"WX\"", false)]
    );
}

#[test]
fn a_services_listener_with_tls_presents_the_stations_certificate() {
    let services = r#"services { bbs { address tcp "127.0.0.1" 8002 { tls {} } } }"#;
    let listeners = listening(services, Some(&files("station"))).unwrap();
    let presented: Vec<_> = listeners.into_iter().map(|listener| listener.tls).collect();
    let station = Tls { starts: Starts::Immediately, files: files("station") };
    assert_eq!(presented, [Some(station)]);
}

#[test]
fn spawn_services_named_telnet_and_ssh_are_listed_beside_the_stations_own_ports() {
    let text = r#"services {
    telnet { address tcp "127.0.0.1" 23 }
    ssh { address tcp "127.0.0.1" 22; host_key "/var/lib/urf/key" }
    spawn "telnet" {
        command "/usr/local/bin/menu"
        address tcp "127.0.0.1" 8023
        attach "pty"
    }
    spawn "ssh" {
        command "/usr/local/bin/keys"
        address tcp "127.0.0.1" 8022
        attach "pty"
    }
}"#;
    let listed: Vec<_> = listening(text, None)
        .unwrap()
        .into_iter()
        .map(|Listener { name, addr, stanza, .. }| (name, addr.to_string(), stanza))
        .collect();
    let telnet = |name: &str, addr: &str, serves: &str| {
        let stanza = format!(
            "telnet {{\n    {serves}\n    srp #false\n    unproved_may_transmit #true\n}}\n"
        );
        (name.to_owned(), addr.to_owned(), stanza)
    };
    let ssh = "ssh {\n    host_key \"/var/lib/urf/key\"\n    node\n}\n";
    assert_eq!(
        listed,
        [
            telnet("telnet", "127.0.0.1:23", "node"),
            telnet("spawn.telnet", "127.0.0.1:8023", "service \"telnet\""),
            telnet("spawn.ssh", "127.0.0.1:8022", "service \"ssh\""),
            ("ssh".to_owned(), "127.0.0.1:22".to_owned(), ssh.to_owned()),
        ]
    );
}

#[test]
fn a_station_with_ttylink_and_no_services_has_listeners_for_it() {
    let text = r#"ttylink {
    address tcp "127.0.0.1" 87
    operator { address tcp "127.0.0.1" 9030; callsign "KZ2X"; slots 1; }
}"#;
    let names: Vec<_> =
        listening(text, None).unwrap().into_iter().map(|listener| listener.name).collect();
    assert_eq!(names, ["ttylink", "ttylink.operator"]);
}

#[test]
fn a_listener_with_tls_presents_its_own_certificate_or_the_stations() {
    let services = r#"services {
    finger {
        address tcp "127.0.0.1" 79 { tls { cert "/own/cert.pem"; key "/own/key.pem" } }
        address tcp "127.0.0.1" 80 { tls {} }
    }
}"#;
    let listeners = listening(services, Some(&files("station"))).unwrap();
    let presented: Vec<_> = listeners.into_iter().map(|listener| listener.tls).collect();
    let at_once = |files| Some(Tls { starts: Starts::Immediately, files });
    assert_eq!(presented, [at_once(files("own")), at_once(files("station"))]);
    assert_eq!(
        listening(services, None),
        Err("127.0.0.1:80: tls asks for the station's certificate, and the station has none"
            .to_owned())
    );
}

fn station() -> Station {
    Station { id: "N7LEM".parse::<station::Id>().unwrap(), config: "/etc/urf/station.kdl".into() }
}

fn listener(program: PathBuf) -> Listener {
    Listener {
        name: "finger".to_owned(),
        protocol: Protocol::Finger,
        program,
        addr: "127.0.0.1:0".parse().unwrap(),
        stanza: "finger {\n}\n".to_owned(),
        tls: None,
    }
}

fn variables(listener: &Listener, remote: &str, local: &str) -> Vec<(&'static str, OsString)> {
    station().gives(listener, remote.parse().unwrap(), local.parse().unwrap()).variables()
}

#[test]
fn a_handler_is_given_the_connection_the_station_and_its_stanza() {
    let plain = listener("/usr/lib/urf/finger".into());
    let given: Vec<(&str, OsString)> = vec![
        ("URF_PROTOCOL", "finger".into()),
        ("URF_STATION", "N7LEM".into()),
        ("URF_REMOTE_ADDRESS", "[2001:db8::7]:4711".into()),
        ("URF_LOCAL_ADDRESS", "[2001:db8::1]:79".into()),
        ("URF_CONFIG", "/etc/urf/station.kdl".into()),
        ("URF_STANZA", "finger {\n}\n".into()),
    ];
    assert_eq!(variables(&plain, "[2001:db8::7]:4711", "[2001:db8::1]:79"), given);
}

#[test]
fn a_handler_for_a_listener_with_tls_is_given_the_certificate_too() {
    let secured = Listener {
        tls: Some(Tls { starts: Starts::Immediately, files: files("station") }),
        ..listener("/usr/lib/urf/finger".into())
    };
    let given: Vec<(&str, OsString)> = vec![
        ("URF_TLS", "immediately".into()),
        ("URF_TLS_CERT", "/station/cert.pem".into()),
        ("URF_TLS_KEY", "/station/key.pem".into()),
    ];
    assert_eq!(variables(&secured, "192.0.2.7:4711", "192.0.2.1:79")[6..], given);
}

#[test]
fn an_ipv4_caller_of_an_ipv6_socket_is_given_as_the_ipv4_address_it_has() {
    let plain = listener("/usr/lib/urf/finger".into());
    let given: Vec<(&str, OsString)> = vec![
        ("URF_REMOTE_ADDRESS", "192.0.2.7:4711".into()),
        ("URF_LOCAL_ADDRESS", "192.0.2.1:79".into()),
    ];
    let mapped = variables(&plain, "[::ffff:192.0.2.7]:4711", "[::ffff:192.0.2.1]:79");
    assert_eq!(mapped[2..4], given);
}

fn script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("handler.sh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

async fn handling(program: PathBuf) -> (Handlers, SocketAddr) {
    accepting(program, CancellationToken::new()).await
}

async fn accepting(program: PathBuf, arriving: CancellationToken) -> (Handlers, SocketAddr) {
    let userd = (Service::Userd, Address::Unix("/run/urf/userd.sock".into()));
    let mut handlers = Handlers::new(
        station(),
        [userd].into_iter().collect(),
        &TelemetryConfig::default(),
        arriving,
    );
    let mut published = Listeners::default();
    handlers.start(vec![listener(program)], &mut published).await.unwrap();
    (handlers, published.at("finger").unwrap())
}

async fn rest(client: &mut TcpStream) -> String {
    let mut heard = String::new();
    tokio::time::timeout(WITHIN, client.read_to_string(&mut heard)).await.unwrap().unwrap();
    heard
}

#[tokio::test]
async fn a_connection_starts_the_program_with_the_connection_and_what_is_known_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let program = script(
        dir.path(),
        "read -r line\necho \"heard $line\"\n[ -S /dev/fd/3 ] && echo station\n\
         env | grep '^URF_' | LC_ALL=C sort",
    );
    let (handlers, at) = handling(program).await;
    let mut client = TcpStream::connect(at).await.unwrap();
    let remote = client.local_addr().unwrap();
    client.write_all(b"hello\n").await.unwrap();
    assert_eq!(
        rest(&mut client).await,
        format!(
            "heard hello\nstation\nURF_CONFIG=/etc/urf/station.kdl\nURF_LOCAL_ADDRESS={at}\n\
             URF_PROTOCOL=finger\nURF_REMOTE_ADDRESS={remote}\nURF_STANZA=finger {{\n\
             URF_STATION=N7LEM\n"
        )
    );
    handlers.stop().await;
}

#[tokio::test]
async fn a_program_that_does_not_exist_closes_the_connection_and_the_next_is_accepted() {
    let (handlers, at) = handling("/no/such/program".into()).await;
    for _ in 0..2 {
        let mut client = TcpStream::connect(at).await.unwrap();
        assert_eq!(rest(&mut client).await, "");
    }
    handlers.stop().await;
}

#[tokio::test]
async fn stopping_ends_a_running_handler_and_accepts_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let program = script(
        dir.path(),
        "trap 'echo stopped; exit 0' TERM\necho up\nwhile :; do sleep 0.1; done",
    );
    let (handlers, at) = handling(program).await;
    let mut client = TcpStream::connect(at).await.unwrap();
    let mut up = [0; 3];
    tokio::time::timeout(WITHIN, client.read_exact(&mut up)).await.unwrap().unwrap();
    assert_eq!(&up, b"up\n");
    handlers.stop().await;
    assert_eq!(rest(&mut client).await, "stopped\n");
    let refused = TcpStream::connect(at).await.unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
}

#[tokio::test]
async fn a_handler_goes_on_after_no_more_connections_are_accepted_until_it_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let program = script(
        dir.path(),
        "trap 'echo stopped; exit 0' TERM\necho up\nread -r line\necho \"heard $line\"\n\
         while :; do sleep 0.1; done",
    );
    let arriving = CancellationToken::new();
    let (handlers, at) = accepting(program, arriving.clone()).await;
    let mut client = TcpStream::connect(at).await.unwrap();
    let mut up = [0; 3];
    tokio::time::timeout(WITHIN, client.read_exact(&mut up)).await.unwrap().unwrap();
    arriving.cancel();
    tokio::time::timeout(WITHIN, async {
        while TcpStream::connect(at).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the listener is closed");
    client.write_all(b"hello\n").await.unwrap();
    let mut heard = [0; 12];
    tokio::time::timeout(WITHIN, client.read_exact(&mut heard)).await.unwrap().unwrap();
    assert_eq!(&heard, b"heard hello\n");
    handlers.stop().await;
    assert_eq!(rest(&mut client).await, "stopped\n");
}

#[tokio::test]
async fn starting_the_handlers_raises_the_soft_limit_on_open_files_to_the_hard_limit() {
    let limit = getrlimit(Resource::Nofile);
    setrlimit(Resource::Nofile, Rlimit { current: Some(512), ..limit }).unwrap();
    let (handlers, _) = handling("/no/such/program".into()).await;
    let raised = getrlimit(Resource::Nofile);
    assert_eq!(raised, Rlimit { current: limit.maximum, maximum: limit.maximum });
    handlers.stop().await;
}

#[tokio::test]
async fn listeners_share_the_connections_that_the_limit_on_open_files_leaves_room_for() {
    let limit = Rlimit { current: Some(264), maximum: Some(264) };
    setrlimit(Resource::Nofile, limit).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let program = script(dir.path(), "echo up\nread -r line");
    let userd = (Service::Userd, Address::Unix("/run/urf/userd.sock".into()));
    let mut handlers = Handlers::new(
        station(),
        [userd].into_iter().collect(),
        &TelemetryConfig::default(),
        CancellationToken::new(),
    );
    let named = |name: &str| Listener { name: name.to_owned(), ..listener(program.clone()) };
    let mut published = Listeners::default();
    handlers.start(vec![named("first"), named("second")], &mut published).await.unwrap();

    let mut served = Vec::new();
    for name in ["first", "second"] {
        let at = published.at(name).unwrap();
        for _ in 0..2 {
            let mut client = TcpStream::connect(at).await.unwrap();
            let mut up = [0; 3];
            tokio::time::timeout(WITHIN, client.read_exact(&mut up)).await.unwrap().unwrap();
            assert_eq!(&up, b"up\n");
            served.push(client);
        }
        let mut beyond = TcpStream::connect(at).await.unwrap();
        assert_eq!(rest(&mut beyond).await, "");
    }
    drop(served);
    handlers.stop().await;
}
