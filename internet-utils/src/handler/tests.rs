// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use proptest::prelude::*;
use station_api::v1;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use super::*;
use crate::tls;
use urf::dial::Address;
use urf::stationd::lookup::Service;

const CHILD: &str = "HANDLER_CHILD";
const TEST: &str =
    "handler::tests::a_handler_serves_the_connection_on_descriptor_0_until_it_is_told_to_stop";
const FINISHES: &str =
    "handler::tests::a_handler_that_is_told_to_stop_may_finish_its_conversation_first";
const WITHIN: Duration = Duration::from_secs(20);

fn given() -> Given {
    Given {
        protocol: Protocol::Finger,
        station: "N7LEM-1".parse::<station::Id>().unwrap(),
        remote: "192.0.2.7:4711".parse().unwrap(),
        local: "[2001:db8::1]:79".parse().unwrap(),
        config: "/etc/urf/station.kdl".into(),
        stanza: "finger {\n    motto \"QRP\"\n}\n".to_owned(),
        tls: None,
    }
}

fn secured() -> Given {
    Given {
        tls: Some(Tls {
            starts: Starts::OnRequest,
            files: TlsConfig { cert: "/etc/urf/cert.pem".into(), key: "/etc/urf/key.pem".into() },
        }),
        ..given()
    }
}

fn read(variables: &[(&'static str, OsString)]) -> Result<Given, VariableError> {
    let set: BTreeMap<_, _> = variables.iter().cloned().collect();
    Given::from_variables(|name| set.get(name).cloned())
}

#[test]
fn every_variable_that_a_handler_is_given_without_tls() {
    let variables: Vec<(&str, OsString)> = vec![
        ("URF_PROTOCOL", "finger".into()),
        ("URF_STATION", "N7LEM-1".into()),
        ("URF_REMOTE_ADDRESS", "192.0.2.7:4711".into()),
        ("URF_LOCAL_ADDRESS", "[2001:db8::1]:79".into()),
        ("URF_CONFIG", "/etc/urf/station.kdl".into()),
        ("URF_STANZA", "finger {\n    motto \"QRP\"\n}\n".into()),
    ];
    assert_eq!(given().variables(), variables);
    assert_eq!(read(&variables), Ok(given()));
}

#[test]
fn a_handler_that_does_tls_is_also_given_when_it_starts_and_the_files_to_present() {
    let variables = secured().variables();
    let tls: Vec<(&str, OsString)> = vec![
        ("URF_TLS", "on-request".into()),
        ("URF_TLS_CERT", "/etc/urf/cert.pem".into()),
        ("URF_TLS_KEY", "/etc/urf/key.pem".into()),
    ];
    assert_eq!(variables[..6], given().variables());
    assert_eq!(variables[6..], tls);
    assert_eq!(read(&variables), Ok(secured()));
}

#[test]
fn each_protocol_is_named_as_its_listener_is_in_the_configuration() {
    use Protocol::*;
    let named = [Finger, Ftp, Imap, Nntp, Pop3, Relay, Smtp, Ssh, Telnet, Ttylink]
        .map(|protocol| protocol.to_string());
    let names =
        ["finger", "ftp", "imap", "nntp", "pop3", "relay", "smtp", "ssh", "telnet", "ttylink"];
    assert_eq!(named, names);
}

#[test]
fn tls_starts_with_the_connection_except_in_ftp_whose_client_asks_for_it() {
    assert_eq!(Protocol::Ftp.tls_starts(), Starts::OnRequest);
    assert_eq!(Protocol::Finger.tls_starts(), Starts::Immediately);
    assert_eq!(Protocol::Imap.tls_starts(), Starts::Immediately);
    assert_eq!(Starts::OnRequest.to_string(), "on-request");
    assert_eq!(Starts::Immediately.to_string(), "immediately");
}

fn without(name: &str) -> String {
    let mut variables = secured().variables();
    variables.retain(|(variable, _)| *variable != name);
    read(&variables).unwrap_err().to_string()
}

#[test]
fn a_variable_that_is_missing_is_named() {
    for (name, _) in secured().variables() {
        if name != "URF_TLS" {
            assert_eq!(without(name), format!("{name} is not set"));
        }
    }
}

fn with(name: &str, value: impl Into<OsString>) -> String {
    let mut variables = secured().variables();
    let (_, set) = variables.iter_mut().find(|(variable, _)| *variable == name).unwrap();
    *set = value.into();
    read(&variables).unwrap_err().to_string()
}

#[test]
fn a_variable_that_is_malformed_is_named_with_its_value() {
    assert_eq!(
        with("URF_PROTOCOL", "gopher"),
        "URF_PROTOCOL is \"gopher\": Matching variant not found"
    );
    assert_eq!(
        with("URF_STATION", "N7LEM-16"),
        "URF_STATION is \"N7LEM-16\": SSID out of range (0-15): 16"
    );
    assert_eq!(
        with("URF_REMOTE_ADDRESS", "192.0.2.7"),
        "URF_REMOTE_ADDRESS is \"192.0.2.7\": invalid socket address syntax"
    );
    assert_eq!(
        with("URF_LOCAL_ADDRESS", "localhost:79"),
        "URF_LOCAL_ADDRESS is \"localhost:79\": invalid socket address syntax"
    );
    assert_eq!(with("URF_TLS", "later"), "URF_TLS is \"later\": Matching variant not found");
}

#[test]
fn a_variable_that_is_not_text_is_named() {
    use std::os::unix::ffi::OsStringExt;
    let latin1 = OsString::from_vec(b"caf\xe9".to_vec());
    assert_eq!(with("URF_STANZA", latin1), "URF_STANZA is \"caf\\xE9\": not UTF-8");
}

fn stanza_of(text: &str) -> Result<KdlDocument, VariableError> {
    Given { stanza: text.to_owned(), ..given() }.settings()
}

#[test]
fn the_settings_are_what_is_in_the_block_named_for_the_protocol() {
    let settings = given().settings().unwrap();
    assert_eq!(urf::kdl::kdl_str(&settings, "motto").unwrap().as_deref(), Some("QRP"));
    assert_eq!(stanza_of("finger {\n}\n").unwrap().nodes(), []);
}

#[test]
fn a_stanza_that_is_not_kdl_is_an_error_that_names_its_variable() {
    let refused = stanza_of("finger {").unwrap_err().to_string();
    assert!(refused.starts_with("URF_STANZA is \"finger {\": "), "{refused}");
}

fn path() -> impl Strategy<Value = std::path::PathBuf> {
    "[^\0]{1,20}".prop_map(Into::into)
}

fn any_given() -> impl Strategy<Value = Given> {
    let protocol = prop_oneof![Just(Protocol::Finger), Just(Protocol::Ftp), Just(Protocol::Ssh)];
    let starts = prop_oneof![Just(Starts::Immediately), Just(Starts::OnRequest)];
    let tls = proptest::option::of((starts, path(), path()));
    let addresses = any::<(std::net::SocketAddr, std::net::SocketAddr)>();
    (protocol, any::<station::Id>(), addresses, path(), "[^\0]{0,40}", tls).prop_map(
        |(protocol, station, (remote, local), config, stanza, tls)| Given {
            protocol,
            station,
            remote: flowless(remote),
            local: flowless(local),
            config,
            stanza,
            tls: tls.map(|(starts, cert, key)| Tls { starts, files: TlsConfig { cert, key } }),
        },
    )
}

fn flowless(address: std::net::SocketAddr) -> std::net::SocketAddr {
    match address {
        std::net::SocketAddr::V6(mut v6) => {
            v6.set_flowinfo(0);
            v6.into()
        }
        v4 => v4,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn what_a_handler_is_given_reads_back_from_its_variables(given in any_given()) {
        prop_assert_eq!(read(&given.variables()), Ok(given));
    }
}

async fn connected() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let (server, _) = listener.accept().await.unwrap();
    (client, server)
}

fn presenting(starts: Starts, directory: &Path) -> Presented {
    let files = tls::certificate(Some(&urf_config::Tls::SelfSigned), "localhost", directory)
        .unwrap()
        .unwrap();
    Presented::load(&Tls { starts, files }).unwrap()
}

async fn handshake(stream: TcpStream) -> tokio_rustls::client::TlsStream<TcpStream> {
    let name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
    tls::testing::trust_anything().connect(name, stream).await.unwrap()
}

#[tokio::test]
async fn without_tls_the_connection_is_plain_and_cannot_be_upgraded() {
    let (mut client, server) = connected().await;
    let Opened::Plain { mut stream, upgrade: None } = opened(server, None).await.unwrap() else {
        panic!("not plain");
    };
    client.write_all(b"hello").await.unwrap();
    let mut heard = [0; 5];
    stream.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"hello");
}

#[tokio::test]
async fn tls_from_the_first_byte_is_done_before_the_conversation_starts() {
    let directory = tempfile::tempdir().unwrap();
    let presented = presenting(Starts::Immediately, directory.path());
    let (client, server) = connected().await;
    let client = tokio::spawn(async move {
        let mut client = handshake(client).await;
        client.write_all(b"hello").await.unwrap();
        client.flush().await.unwrap();
        let mut heard = String::new();
        client.read_to_string(&mut heard).await.unwrap();
        heard
    });
    let secured = opened(server, Some(presented)).await.unwrap();
    assert!(matches!(secured, Opened::Secured(_)));
    let mut connection = secured.into_connection();
    let mut heard = [0; 5];
    connection.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"hello");
    connection.write_all(b"goodbye").await.unwrap();
    connection.shutdown().await.unwrap();
    assert_eq!(client.await.unwrap(), "goodbye");
}

#[tokio::test]
async fn a_client_that_offers_application_protocols_is_told_of_none() {
    let directory = tempfile::tempdir().unwrap();
    let presented = presenting(Starts::Immediately, directory.path());
    let (client, server) = connected().await;
    let client = tokio::spawn(async move {
        let name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
        let offered = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        tls::testing::trust_anything().with_alpn(offered).connect(name, client).await.unwrap()
    });
    let _server = opened(server, Some(presented)).await.unwrap();
    assert_eq!(client.await.unwrap().get_ref().1.alpn_protocol(), None);
}

#[tokio::test]
async fn tls_on_request_starts_in_the_clear_and_is_done_when_the_client_asks() {
    let directory = tempfile::tempdir().unwrap();
    let presented = presenting(Starts::OnRequest, directory.path());
    let (mut client, server) = connected().await;
    let client = tokio::spawn(async move {
        client.write_all(b"STARTTLS\r\n").await.unwrap();
        let mut ready = [0; 11];
        client.read_exact(&mut ready).await.unwrap();
        assert_eq!(&ready, b"220 ready\r\n");
        let mut heard = String::new();
        handshake(client).await.read_to_string(&mut heard).await.unwrap();
        heard
    });
    let Opened::Plain { mut stream, upgrade: Some(upgrade) } =
        opened(server, Some(presented)).await.unwrap()
    else {
        panic!("not a plain connection that can be upgraded");
    };
    let mut asked = [0; 10];
    stream.read_exact(&mut asked).await.unwrap();
    assert_eq!(&asked, b"STARTTLS\r\n");
    stream.write_all(b"220 ready\r\n").await.unwrap();
    let mut secured =
        tls::accept_within(upgrade.acceptor(), stream, tls::HANDSHAKE_TIMEOUT).await.unwrap();
    secured.write_all(b"250 secured").await.unwrap();
    secured.shutdown().await.unwrap();
    assert_eq!(client.await.unwrap(), "250 secured");
}

struct Chatd;

#[tonic::async_trait]
impl v1::lookup_server::Lookup for Chatd {
    async fn find(&self, _: Request<v1::FindRequest>) -> Result<Response<v1::FindReply>, Status> {
        Ok(Response::new(v1::FindReply { address: "unix:/chatd.sock".to_owned() }))
    }
}

async fn as_handler() {
    let handler = Handler::started().await.unwrap();
    assert!(rustix::net::sockopt::socket_keepalive(&handler.stream).unwrap());
    let probed_after = rustix::net::sockopt::tcp_keepidle(&handler.stream).unwrap();
    assert_eq!(probed_after, Duration::from_secs(300));
    let probed_every = rustix::net::sockopt::tcp_keepintvl(&handler.stream).unwrap();
    assert_eq!(probed_every, Duration::from_secs(75));
    let unread_for = rustix::net::sockopt::tcp_user_timeout(&handler.stream).unwrap();
    assert_eq!(unread_for, 900_000);
    assert!(rustix::net::sockopt::socket_oobinline(&handler.stream).unwrap());
    let chatd = handler.station.lookup().find(Service::Chatd).await.unwrap();
    assert_eq!(chatd, Address::Unix("/chatd.sock".into()));
    let motto = urf::kdl::kdl_str(&handler.settings, "motto").unwrap().unwrap();
    let greeting = format!("{} {motto}\r\n", handler.given.station);
    handler
        .serve(|opened| async move {
            let mut connection = BufReader::new(opened.into_connection());
            connection.write_all(greeting.as_bytes()).await?;
            let mut line = String::new();
            connection.read_line(&mut line).await?;
            connection.write_all(format!("heard {line}").as_bytes()).await?;
            connection.shutdown().await
        })
        .await;
}

async fn as_handler_that_finishes() {
    let handler = Handler::started().await.unwrap();
    let stop = handler.stop.clone();
    handler
        .serve_until_stopped(|opened| async move {
            let mut connection = opened.into_connection();
            connection.write_all(b"N7LEM-1 QRP\r\n").await?;
            stop.cancelled().await;
            connection.write_all(b"73\r\n").await?;
            connection.shutdown().await
        })
        .await;
}

async fn start() -> (Child, BufReader<TcpStream>) {
    start_as(TEST).await
}

async fn start_as(test: &str) -> (Child, BufReader<TcpStream>) {
    let (client, server) = connected().await;
    let server = server.into_std().unwrap();
    server.set_nonblocking(false).unwrap();
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD, "1")
        .envs(given().variables())
        .stdin(OwnedFd::from(server))
        .stdout(Stdio::null());
    urf::stationd::pass(theirs.into(), &mut command).unwrap();
    let child = command.spawn().unwrap();
    tokio::spawn(urf::stationd::testing::serve_station(
        Server::builder().add_service(v1::lookup_server::LookupServer::new(Chatd)),
        ours,
    ));
    let mut client = BufReader::new(client);
    let mut greeting = String::new();
    tokio::time::timeout(WITHIN, client.read_line(&mut greeting)).await.unwrap().unwrap();
    assert_eq!(greeting, "N7LEM-1 QRP\r\n");
    (child, client)
}

async fn ended(mut child: Child) -> ExitStatus {
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if tokio::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("the handler did not end");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_handler_serves_the_connection_on_descriptor_0_until_it_is_told_to_stop() {
    if std::env::var_os(CHILD).is_some() {
        return as_handler().await;
    }

    let (child, mut client) = start().await;
    client.write_all(b"hello\r\n").await.unwrap();
    let mut heard = String::new();
    client.read_to_string(&mut heard).await.unwrap();
    assert_eq!(heard, "heard hello\r\n");
    assert!(ended(child).await.success(), "a handler whose conversation ended");

    let (child, mut client) = start().await;
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let mut heard = String::new();
    client.read_to_string(&mut heard).await.unwrap();
    assert_eq!(heard, "");
    assert!(ended(child).await.success(), "a handler told to stop");
}

#[tokio::test]
async fn a_handler_that_is_told_to_stop_may_finish_its_conversation_first() {
    if std::env::var_os(CHILD).is_some() {
        return as_handler_that_finishes().await;
    }

    let (child, mut client) = start_as(FINISHES).await;
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let mut heard = String::new();
    client.read_to_string(&mut heard).await.unwrap();
    assert_eq!(heard, "73\r\n");
    assert!(ended(child).await.success(), "a handler that finished");
}
