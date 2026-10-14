// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use packet_api::packet_client::PacketClient;
use packet_api::{
    FromEngine, Inbound, ListenRequest, PortsRequest, Protocol, Socket, SshListen, Station,
    StatusRequest, Take, TelnetListen, from_engine, inbound, listen_request,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use super::{Service, serve};
use urf::auth::{AuthService, Config};
use urf::circuit::{Close, Received, Terminal};
use urf::identity::{Local, store};
use urf::test_util::password_hash;

type Client = PacketClient<tonic::transport::Channel>;

struct Serving {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    cancel: CancellationToken,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Serving {
    async fn start(auth: AuthService) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("sessiond.sock");
        let cancel = CancellationToken::new();
        serve(Service::new(auth), &urf::listen::Listen::Unix(socket.clone()), cancel.clone())
            .await
            .unwrap();
        Self { _dir: dir, socket, cancel }
    }

    fn client(&self) -> Client {
        let channel = urf::engine::dial(&urf::config::tnc::Address::Unix(self.socket.clone()));
        PacketClient::new(channel)
    }
}

async fn auth_with(users: &[(&str, &str)]) -> AuthService {
    let local = Local::new(store::Handle::in_memory());
    for (call, password) in users {
        local.set_password(&password_hash(), &urf::test_util::who(call), password).await.unwrap();
    }
    AuthService::new(Config::for_tests(), local)
}

fn free_address() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

fn socket(address: impl ToString) -> Option<packet_api::Address> {
    Some(packet_api::Address {
        address: Some(packet_api::address::Address::Socket(Socket {
            address: address.to_string(),
        })),
    })
}

fn telnet(address: &str) -> ListenRequest {
    ListenRequest {
        listen: Some(listen_request::Listen::Telnet(TelnetListen {
            address: Some(Socket { address: address.to_owned() }),
            tls: None,
            srp: false,
            service: "telnet".to_owned(),
        })),
        backlog: None,
    }
}

fn ssh(address: &str) -> ListenRequest {
    ListenRequest {
        listen: Some(listen_request::Listen::Ssh(SshListen {
            address: Some(Socket { address: address.to_owned() }),
            host_key: String::new(),
            service: "ssh".to_owned(),
        })),
        backlog: None,
    }
}

type Accepting = tokio::task::JoinHandle<Result<tonic::Streaming<FromEngine>, tonic::Status>>;

fn accept(client: &Client, listener: u64) -> (mpsc::Sender<Inbound>, Accepting) {
    let (to_sessiond, requests) = mpsc::channel(8);
    to_sessiond
        .try_send(Inbound {
            message: Some(inbound::Message::Take(Take {
                listener,
                paclen: None,
                report_outstanding: false,
            })),
        })
        .unwrap();
    let mut client = client.clone();
    let accepting = tokio::spawn(async move {
        client.accept(ReceiverStream::new(requests)).await.map(tonic::Response::into_inner)
    });
    (to_sessiond, accepting)
}

async fn offered(accepting: Accepting) -> (packet_api::Established, tonic::Streaming<FromEngine>) {
    let mut circuit = tokio::time::timeout(Duration::from_secs(5), accepting)
        .await
        .expect("a circuit within five seconds")
        .unwrap()
        .unwrap();
    let first = circuit.message().await.unwrap().expect("Established");
    let Some(from_engine::Message::Established(established)) = first.message else {
        panic!("expected Established, got {:?}", first.message);
    };
    (established, circuit)
}

async fn data_until(circuit: &mut tonic::Streaming<FromEngine>, needle: &[u8]) -> Vec<u8> {
    let mut heard = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !heard.windows(needle.len()).any(|w| w == needle) {
            match circuit.message().await.unwrap().and_then(|m| m.message) {
                Some(from_engine::Message::Data(data)) => heard.extend(data),
                other => panic!("expected data, got {other:?} after {heard:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} within five seconds; heard {heard:?}"));
    heard
}

async fn closed(circuit: &mut tonic::Streaming<FromEngine>) -> packet_api::Close {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match circuit.message().await.unwrap().and_then(|m| m.message) {
                Some(from_engine::Message::Close(close)) => return close,
                Some(from_engine::Message::Data(_)) => {}
                other => panic!("expected a close, got {other:?}"),
            }
        }
    })
    .await
    .expect("a close within five seconds")
}

fn strip_telnet(bytes: &[u8]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0xFF {
            i += match bytes.get(i + 1) {
                Some(0xFB..=0xFE) => 3,
                Some(_) => 2,
                None => 1,
            };
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn expect(caller: &mut TcpStream, needle: &str) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 512];
    tokio::time::timeout(Duration::from_secs(5), async {
        while !strip_telnet(&bytes).contains(needle) {
            let n = caller.read(&mut chunk).await.unwrap();
            assert!(
                n > 0,
                "the caller was hung up on before {needle:?}: {:?}",
                strip_telnet(&bytes)
            );
            bytes.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} within five seconds: {:?}", strip_telnet(&bytes)));
    strip_telnet(&bytes)
}

fn station(callsign: &str) -> Option<Station> {
    Some(Station { callsign: callsign.to_owned(), ssid: 0 })
}

#[tokio::test]
async fn a_telnet_caller_who_logs_in_is_offered_as_a_circuit_with_their_callsign() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();

    let (established, mut circuit) = offered(accepting).await;
    assert_eq!(established.circuit_id, 1);
    assert_eq!(established.protocol, Protocol::Telnet as i32);
    assert_eq!(established.port, None);
    assert_eq!(established.remote, socket(caller.local_addr().unwrap()));
    assert_eq!(established.local, socket(&address));
    assert_eq!(established.user, station("K1ABC"));
    assert!(!established.local_echo);

    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.listeners.len(), 1);
    assert_eq!(status.listeners[0].protocol, Protocol::Telnet as i32);
    assert_eq!(status.listeners[0].address, socket(&address));
    assert_eq!(status.circuits.len(), 1);
    assert_eq!(status.circuits[0].user, station("K1ABC"));
    assert!(status.circuits[0].inbound);

    to_sessiond
        .send(Inbound { message: Some(inbound::Message::Data(b"hello from ubbnode\r\n".to_vec())) })
        .await
        .unwrap();
    expect(&mut caller, "hello from ubbnode\r\n").await;
    caller.write_all(b"abc\r\n").await.unwrap();
    data_until(&mut circuit, b"abc").await;

    drop(caller);
    assert_eq!(closed(&mut circuit).await.reason, packet_api::CloseReason::Normal as i32);
}

#[tokio::test]
async fn a_telnet_caller_whose_connection_is_reset_ends_the_circuit_as_a_link_failure() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    let (_, mut circuit) = offered(accepting).await;

    caller.set_zero_linger().unwrap();
    drop(caller);
    let close = closed(&mut circuit).await;
    assert_eq!(close.reason, packet_api::CloseReason::LinkFailure as i32);
    assert_eq!(close.detail, "Connection reset by peer (os error 104)");
}

#[tokio::test]
async fn a_client_that_drops_its_circuit_hangs_up_on_the_caller_at_once() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    let (_, circuit) = offered(accepting).await;

    drop(circuit);
    drop(to_sessiond);
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(2), caller.read_to_end(&mut rest)).await;
    assert!(matches!(read, Ok(Ok(_))), "the caller was not hung up on: {read:?}");
}

#[tokio::test]
async fn a_telnet_caller_that_refuses_echo_is_offered_as_echoing_locally() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(&[0xFF, 0xFE, 0x01]).await.unwrap();
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();

    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.user, station("K1ABC"));
    assert!(established.local_echo, "DONT ECHO is the caller saying it echoes for itself");
}
async fn bytes_until(caller: &mut TcpStream, needle: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 512];
    tokio::time::timeout(Duration::from_secs(5), async {
        while !bytes.windows(needle.len()).any(|w| w == needle) {
            let n = caller.read(&mut chunk).await.unwrap();
            assert!(n > 0, "the caller was hung up on before {needle:?}: {bytes:?}");
            bytes.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} within five seconds: {bytes:?}"));
    bytes
}

const IAC: u8 = 0xFF;
const WILL: u8 = 0xFB;
const WONT: u8 = 0xFC;
const DO: u8 = 0xFD;
const DONT: u8 = 0xFE;
const BINARY: u8 = 0x00;

#[tokio::test]
async fn a_client_going_binary_asks_the_telnet_caller_for_binary_both_ways_and_back() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();
    let (_established, mut circuit) = offered(accepting).await;

    let say = |message| Inbound { message: Some(message) };
    to_sessiond.send(say(inbound::Message::Binary(true))).await.unwrap();
    let asked = bytes_until(&mut caller, &[IAC, DO, BINARY]).await;
    assert!(asked.windows(3).any(|w| w == [IAC, WILL, BINARY]), "{asked:?}");

    caller.write_all(&[IAC, DO, BINARY, IAC, WILL, BINARY]).await.unwrap();
    caller.write_all(&[0x08, IAC, IAC, b'\r', 0x00]).await.unwrap();
    let heard = data_until(&mut circuit, &[0x08, 0xFF, b'\r', 0x00]).await;
    assert!(heard.ends_with(&[0x08, 0xFF, b'\r', 0x00]), "{heard:?}");

    to_sessiond.send(say(inbound::Message::Data(b"marker".to_vec()))).await.unwrap();
    let between = bytes_until(&mut caller, b"marker").await;
    assert!(
        !between.windows(2).any(|w| w == [IAC, WONT] || w == [IAC, DONT]),
        "the caller's acknowledgements were refused: {between:?}"
    );

    to_sessiond.send(say(inbound::Message::Binary(false))).await.unwrap();
    let ended = bytes_until(&mut caller, &[IAC, DONT, BINARY]).await;
    assert!(ended.windows(3).any(|w| w == [IAC, WONT, BINARY]), "{ended:?}");
}

async fn local_echo(circuit: &mut tonic::Streaming<FromEngine>) -> bool {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match circuit.message().await.unwrap().and_then(|m| m.message) {
                Some(from_engine::Message::LocalEcho(echoes)) => return echoes,
                Some(from_engine::Message::Data(_)) => {}
                other => panic!("expected local_echo, got {other:?}"),
            }
        }
    })
    .await
    .expect("local_echo within five seconds")
}

#[tokio::test]
async fn a_telnet_caller_that_takes_up_or_gives_up_its_echo_says_so_on_its_circuit() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();
    let (established, mut circuit) = offered(accepting).await;
    assert!(!established.local_echo);

    caller.write_all(&[IAC, DONT, 0x01]).await.unwrap();
    assert!(local_echo(&mut circuit).await, "DONT ECHO: the caller echoes for itself");
    caller.write_all(&[IAC, DO, 0x01]).await.unwrap();
    assert!(!local_echo(&mut circuit).await, "DO ECHO: the station echoes again");
}

#[tokio::test]
async fn a_callsign_without_credentials_is_admitted_as_itself() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"w1aw\r\n").await.unwrap();
    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.user, station("W1AW"));
}

#[tokio::test]
async fn a_login_takes_a_callsign_and_refuses_an_ssid() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC-9\r\n").await.unwrap();
    let said = expect(&mut caller, "user: ").await;
    assert!(
        said.contains("That is not a callsign."),
        "an SSID names a station, not the operator logging in: {said:?}"
    );

    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();
    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.user, station("K1ABC"));
}

#[tokio::test]
async fn a_wrong_password_offers_nothing_and_asks_again() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"nope\r\n").await.unwrap();
    let said = expect(&mut caller, "Invalid password\r\nuser: ").await;
    assert!(said.ends_with("Invalid password\r\nuser: "), "{said:?}");
    caller.write_all(b"w1aw\r\n").await.unwrap();
    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.circuit_id, 1);
    assert_eq!(established.user, station("W1AW"), "nothing is offered for a failed login");
}

#[tokio::test]
async fn sessiond_speaks_no_radio_protocol_and_reports_no_ports() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let refused = client
        .listen(ListenRequest {
            listen: Some(listen_request::Listen::Ax25(packet_api::Ax25Listen {
                station: station("N7LEM"),
                ports: vec![],
            })),
            backlog: None,
        })
        .await
        .expect_err("sessiond speaks no AX.25");
    assert_eq!(refused.code(), tonic::Code::Unimplemented);
    assert_eq!(
        refused.message(),
        "sessiond speaks telnet and SSH; the radio protocols are packetd's to serve"
    );
    let ports = client.ports(PortsRequest {}).await.unwrap().into_inner();
    assert_eq!(ports.ports, vec![]);
    let (_tx, requests) = mpsc::channel::<packet_api::Outbound>(1);
    let refused =
        client.dial(ReceiverStream::new(requests)).await.expect_err("sessiond opens no circuits");
    assert_eq!(refused.code(), tonic::Code::Unimplemented);
    assert_eq!(
        refused.message(),
        "sessiond answers callers; outbound circuits are packetd's to open"
    );
}

#[tokio::test]
async fn an_address_already_listened_on_is_refused() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let address = free_address();
    client.listen(telnet(&address)).await.unwrap();
    let refused = client.listen(ssh(&address)).await.expect_err("one listener per address");
    assert_eq!(refused.code(), tonic::Code::AlreadyExists);
    assert_eq!(refused.message(), format!("{address} is already listened on"));
}

async fn refused_within(address: &str, within: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if TcpStream::connect(address).await.is_err() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_listener_lets_its_address_go_when_closed_or_when_its_client_is_lost() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    client.hangup(packet_api::CloseRequest { listener }).await.unwrap();
    assert!(refused_within(&address, Duration::from_secs(5)).await, "closed, so let go");
    client.listen(telnet(&address)).await.expect("the address is free again");

    let other = free_address();
    {
        let mut lost = serving.client();
        lost.listen(telnet(&other)).await.unwrap();
        assert!(TcpStream::connect(&other).await.is_ok(), "bound while its client is there");
    }
    assert!(refused_within(&other, Duration::from_secs(5)).await, "its client is gone");
}

struct Trusting;

impl russh::client::Handler for Trusting {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

async fn ssh_caller(address: &str) -> russh::client::Handle<Trusting> {
    let config = Arc::new(russh::client::Config::default());
    russh::client::connect(config, address, Trusting).await.unwrap()
}

async fn channel_data(channel: &mut russh::Channel<russh::client::Msg>, needle: &[u8]) -> Vec<u8> {
    let mut heard = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !heard.windows(needle.len()).any(|w| w == needle) {
            match channel.wait().await {
                Some(russh::ChannelMsg::Data { data }) => heard.extend_from_slice(&data),
                Some(_) => {}
                None => panic!("the channel closed before {needle:?}: {heard:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} within five seconds: {heard:?}"));
    heard
}

#[tokio::test]
async fn an_ssh_caller_who_authenticates_is_offered_a_shell_circuit_and_an_sftp_circuit() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(ssh(&address)).await.unwrap().into_inner().listener;

    let mut refused = ssh_caller(&address).await;
    let outcome = refused.authenticate_password("K1ABC", "nope").await.unwrap();
    assert!(!outcome.success(), "a wrong password is refused");

    let mut caller = ssh_caller(&address).await;
    assert!(caller.authenticate_password("K1ABC", "hunter2").await.unwrap().success());

    let (to_sessiond, accepting) = accept(&client, listener);
    let mut shell = caller.channel_open_session().await.unwrap();
    shell.request_shell(true).await.unwrap();
    let (established, mut circuit) = offered(accepting).await;
    assert_eq!(established.protocol, Protocol::Ssh as i32);
    assert_eq!(established.local, socket(&address));
    assert_eq!(established.user, station("K1ABC"));
    let Some(packet_api::Address { address: Some(packet_api::address::Address::Socket(remote)) }) =
        established.remote
    else {
        panic!("the remote end of an SSH circuit is a socket");
    };
    assert!(remote.address.starts_with("127.0.0.1:"), "{remote:?}");

    shell.data(&b"abc\r"[..]).await.unwrap();
    assert_eq!(data_until(&mut circuit, b"abc\r").await, b"abc\r");
    to_sessiond
        .send(Inbound { message: Some(inbound::Message::Data(b"N7LEM > ".to_vec())) })
        .await
        .unwrap();
    assert_eq!(channel_data(&mut shell, b"N7LEM > ").await, b"N7LEM > ");

    let (_to_sftp, accepting) = accept(&client, listener);
    let sftp = caller.channel_open_session().await.unwrap();
    sftp.request_subsystem(true, "sftp").await.unwrap();
    let (established, mut circuit) = offered(accepting).await;
    assert_eq!(established.protocol, Protocol::Sftp as i32);
    assert_eq!(established.user, station("K1ABC"));
    let init = [0u8, 0, 0, 5, 1, 0, 0, 0, 3];
    sftp.data(&init[..]).await.unwrap();
    assert_eq!(data_until(&mut circuit, &init).await, init);
    let _ = Bytes::new();
}

#[tokio::test]
async fn a_key_only_operator_is_not_let_in_by_password() {
    let auth = auth_with(&[("K1ABC", "hunter2")]).await;
    auth.set_flags(&urf::test_util::who("K1ABC"), urf::identity::Flags::KEY_ONLY).unwrap();
    let serving = Serving::start(auth).await;
    let mut client = serving.client();
    let address = free_address();
    let _listener = client.listen(ssh(&address)).await.unwrap().into_inner().listener;

    let mut caller = ssh_caller(&address).await;
    assert!(!caller.authenticate_password("K1ABC", "hunter2").await.unwrap().success());
}
#[tokio::test]
async fn an_ssh_caller_may_authenticate_with_a_registered_public_key() {
    let local = Local::new(store::Handle::in_memory());
    let key = super::ssh::random_ed25519();
    local
        .set_ssh_keys(&urf::test_util::who("K1ABC"), &key.public_key().to_openssh().unwrap())
        .unwrap();
    let serving = Serving::start(AuthService::new(Config::for_tests(), local)).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(ssh(&address)).await.unwrap().into_inner().listener;

    let mut caller = ssh_caller(&address).await;
    let signed = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
    assert!(caller.authenticate_publickey("K1ABC", signed).await.unwrap().success());
    let (_to_sessiond, accepting) = accept(&client, listener);
    let shell = caller.channel_open_session().await.unwrap();
    shell.request_shell(true).await.unwrap();
    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.user, station("K1ABC"));
}

#[tokio::test]
async fn a_caller_who_gives_the_right_password_is_offered_as_authenticated() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();

    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.user, station("K1ABC"));
    assert!(established.authenticated, "the station checked the password it asked for");
}

#[tokio::test]
async fn a_callsign_the_station_cannot_check_is_offered_unauthenticated() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_sessiond, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"w1aw\r\n").await.unwrap();

    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.user, station("W1AW"));
    assert!(!established.authenticated, "a typed callsign is a claim, not a proof");
}

#[test]
fn the_relay_tells_the_client_of_a_reset_a_loss_and_why_the_circuit_closed() {
    use urf::circuit::{Close, Loss, LossReason, Reason, Received, Reset, ResetReason};

    assert_eq!(
        super::relayed(Ok(Received::Reset(Reset {
            reason: ResetReason::Remote,
            detail: "SABM while up".to_owned()
        }))),
        Some(from_engine::Message::Reset(packet_api::Reset {
            reason: packet_api::ResetReason::Remote as i32,
            detail: "SABM while up".to_owned()
        }))
    );
    assert_eq!(
        super::relayed(Ok(Received::Lost(Loss {
            reason: LossReason::BoundExceeded,
            detail: "65537 bytes".to_owned()
        }))),
        Some(from_engine::Message::Loss(packet_api::Loss {
            reason: packet_api::LossReason::BoundExceeded as i32,
            detail: "65537 bytes".to_owned()
        }))
    );
    for (reason, wire) in [
        (Reason::Normal, packet_api::CloseReason::Normal),
        (Reason::RemoteBusy, packet_api::CloseReason::RemoteBusy),
        (Reason::Timeout, packet_api::CloseReason::Timeout),
        (Reason::LinkFailure, packet_api::CloseReason::LinkFailure),
        (Reason::EngineShutdown, packet_api::CloseReason::EngineShutdown),
        (Reason::EngineFailure, packet_api::CloseReason::Unspecified),
    ] {
        assert_eq!(
            super::relayed(Ok(Received::Closed(Close {
                reason,
                detail: "connection reset".to_owned()
            }))),
            Some(from_engine::Message::Close(packet_api::Close {
                reason: wire as i32,
                detail: "connection reset".to_owned()
            })),
            "{reason:?}"
        );
    }
    for loss in [
        (LossReason::Decompression, packet_api::LossReason::Decompression),
        (LossReason::Interleaved, packet_api::LossReason::Interleaved),
        (LossReason::Reassembly, packet_api::LossReason::Reassembly),
    ] {
        assert_eq!(
            super::relayed(Ok(Received::Lost(Loss { reason: loss.0, detail: String::new() }))),
            Some(from_engine::Message::Loss(packet_api::Loss {
                reason: loss.1 as i32,
                detail: String::new()
            }))
        );
    }
}

#[test]
fn the_relay_closes_as_normal_once_the_client_has_disconnected() {
    assert_eq!(
        super::relayed(Err(urf::circuit::Error::Disconnected)),
        Some(from_engine::Message::Close(packet_api::Close {
            reason: packet_api::CloseReason::Normal as i32,
            detail: String::new()
        }))
    );
}

fn inbound(message: inbound::Message) -> Result<Inbound, tonic::Status> {
    Ok(Inbound { message: Some(message) })
}

#[tokio::test]
async fn a_client_disconnecting_ends_its_circuit_after_what_it_sent() {
    let (ours, mut theirs) = urf::circuit::pair(8);
    let (sender, _reader) = ours.split();
    let mut requests = tokio_stream::iter([
        inbound(inbound::Message::Take(Take {
            listener: 1,
            paclen: None,
            report_outstanding: false,
        })),
        inbound(inbound::Message::Data(b"one".to_vec())),
        Ok(Inbound { message: None }),
        inbound(inbound::Message::Binary(true)),
        inbound(inbound::Message::Disconnect(packet_api::Disconnect {})),
        inbound(inbound::Message::Data(b"after".to_vec())),
    ]);
    super::pump_in(&mut requests, sender).await;
    assert_eq!(theirs.recv().await, Ok(Received::Data(Bytes::from_static(b"one"))));
    assert_eq!(theirs.recv().await, Ok(Received::Terminal(Terminal::Binary(true))));
    assert_eq!(theirs.recv().await, Ok(Received::Closed(Close::normal())));
    assert_eq!(
        requests.next().await.map(Result::unwrap),
        inbound(inbound::Message::Data(b"after".to_vec())).ok()
    );
}

#[tokio::test]
async fn a_client_whose_requests_fail_ends_its_circuit() {
    let (ours, mut theirs) = urf::circuit::pair(8);
    let (sender, _reader) = ours.split();
    let requests = tokio_stream::iter([
        inbound(inbound::Message::Data(b"one".to_vec())),
        Err(tonic::Status::cancelled("gone")),
    ]);
    super::pump_in(requests, sender).await;
    assert_eq!(theirs.recv().await, Ok(Received::Data(Bytes::from_static(b"one"))));
    assert_eq!(theirs.recv().await, Ok(Received::Closed(Close::normal())));
}

#[tokio::test]
async fn what_a_client_sends_on_a_circuit_already_ended_ends_its_reading() {
    for sent in [inbound::Message::Data(b"late".to_vec()), inbound::Message::Binary(true)] {
        let (ours, theirs) = urf::circuit::pair(8);
        let (sender, _reader) = ours.split();
        theirs.disconnect();
        let mut requests =
            tokio_stream::iter([inbound(sent), inbound(inbound::Message::Data(b"after".to_vec()))]);
        super::pump_in(&mut requests, sender).await;
        assert_eq!(
            requests.next().await.map(Result::unwrap),
            inbound(inbound::Message::Data(b"after".to_vec())).ok()
        );
    }
}

#[tokio::test]
async fn a_server_stopped_lets_go_of_its_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("run").join("sessiond.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    std::fs::write(&socket, b"stale").unwrap();
    let cancel = CancellationToken::new();
    let address = urf::listen::Listen::Unix(socket.clone());
    let serving =
        serve(Service::new(auth_with(&[]).await), &address, cancel.clone()).await.unwrap();
    let mut client =
        PacketClient::new(urf::engine::dial(&urf::config::tnc::Address::Unix(socket.clone())));
    assert_eq!(client.ports(PortsRequest {}).await.unwrap().into_inner().ports, vec![]);
    drop(client);
    cancel.cancel();
    serving.await.unwrap();
    assert!(!socket.exists());
}

#[tokio::test]
async fn a_server_on_tcp_answers_until_stopped() {
    let address: std::net::SocketAddr = free_address().parse().unwrap();
    let cancel = CancellationToken::new();
    let serving = serve(
        Service::new(auth_with(&[]).await),
        &urf::listen::Listen::Tcp(address),
        cancel.clone(),
    )
    .await
    .unwrap();
    let channel = tonic::transport::Endpoint::from_shared(format!("http://{address}"))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut client = PacketClient::new(channel);
    assert_eq!(client.ports(PortsRequest {}).await.unwrap().into_inner().ports, vec![]);
    drop(client);
    cancel.cancel();
    serving.await.unwrap();
    assert!(TcpStream::connect(address).await.is_err());
}

#[tokio::test]
async fn closing_a_listener_already_closed_succeeds_and_one_never_issued_is_not_found() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let listener = client.listen(telnet(&free_address())).await.unwrap().into_inner().listener;

    client.hangup(packet_api::CloseRequest { listener }).await.expect("closed");
    client
        .hangup(packet_api::CloseRequest { listener })
        .await
        .expect("closed again: nothing left to do");

    let never = client
        .hangup(packet_api::CloseRequest { listener: listener + 1000 })
        .await
        .expect_err("a listener never issued");
    assert_eq!(never.code(), tonic::Code::NotFound);
}

#[test]
fn an_offer_waiting_when_its_listener_is_closed_is_refused_though_an_accept_holds_its_queue() {
    let (sender, offers) = async_channel::bounded(4);
    let (circuit, _caller) = urf::circuit::pair(1);
    let address: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
    sender
        .try_send(super::Offer {
            protocol: urf::transport::Protocol::Telnet,
            remote: address,
            local: address,
            user: urf::types::station::Id::try_from("N7LEM").unwrap(),
            authenticated: false,
            local_echo: false,
            circuit,
        })
        .unwrap();
    let pending_accept = offers.clone();
    let listener = super::Listener {
        owner: urf::listen::Connection::from(1),
        protocol: urf::transport::Protocol::Telnet,
        address,
        backlog: 4,
        sender,
        offers,
        stop: CancellationToken::new(),
    };

    drop(listener);

    assert!(pending_accept.try_recv().is_err());
}
