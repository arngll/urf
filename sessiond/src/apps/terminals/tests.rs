// SPDX-License-Identifier: MIT

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use usession::sessions_client::SessionsClient;
use usession::{
    FromEngine, Inbound, ListenRequest, PortsRequest, Protocol, Socket, SshListen, Station,
    StatusRequest, Take, TelnetListen, from_engine, inbound, listen_request,
};

use super::{Service, serve};
use crate::apps::auth::{AuthService, Config};
use crate::identity::{Local, store};
use crate::test_util::password_hash;
use crate::types::config::sessions;

type Client = SessionsClient<tonic::transport::Channel>;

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
        let socket = dir.path().join("usrv.sock");
        let cancel = CancellationToken::new();
        serve(Service::new(auth), &sessions::Address::Unix(socket.clone()), cancel.clone())
            .await
            .unwrap();
        Self { _dir: dir, socket, cancel }
    }

    fn client(&self) -> Client {
        let channel = crate::core::engine::dial(&crate::types::config::tnc::Address::Unix(
            self.socket.clone(),
        ));
        SessionsClient::new(channel)
    }
}

async fn auth_with(users: &[(&str, &str)]) -> AuthService {
    let local = Local::new(store::Handle::in_memory());
    for (call, password) in users {
        local.set_password(&password_hash(), &crate::test_util::who(call), password).await.unwrap();
    }
    AuthService::new(Config::for_tests(), local)
}

fn free_address() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

fn socket(address: impl ToString) -> Option<usession::Address> {
    Some(usession::Address {
        address: Some(usession::address::Address::Socket(Socket { address: address.to_string() })),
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
    let (to_usrv, requests) = mpsc::channel(8);
    to_usrv.try_send(Inbound { message: Some(inbound::Message::Take(Take { listener })) }).unwrap();
    let mut client = client.clone();
    let accepting = tokio::spawn(async move {
        client.accept(ReceiverStream::new(requests)).await.map(tonic::Response::into_inner)
    });
    (to_usrv, accepting)
}

async fn offered(accepting: Accepting) -> (usession::Established, tonic::Streaming<FromEngine>) {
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

async fn closed(circuit: &mut tonic::Streaming<FromEngine>) -> usession::Close {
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
    let (to_usrv, accepting) = accept(&client, listener);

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

    to_usrv
        .send(Inbound { message: Some(inbound::Message::Data(b"hello from noded\r\n".to_vec())) })
        .await
        .unwrap();
    expect(&mut caller, "hello from noded\r\n").await;
    caller.write_all(b"abc\r\n").await.unwrap();
    data_until(&mut circuit, b"abc").await;

    drop(caller);
    assert_eq!(closed(&mut circuit).await.reason, usession::CloseReason::Normal as i32);
}

#[tokio::test]
async fn a_telnet_caller_that_refuses_echo_is_offered_as_echoing_locally() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_usrv, accepting) = accept(&client, listener);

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
#[tokio::test]
async fn a_callsign_without_credentials_is_admitted_as_itself() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(telnet(&address)).await.unwrap().into_inner().listener;
    let (_to_usrv, accepting) = accept(&client, listener);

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
    let (_to_usrv, accepting) = accept(&client, listener);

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
    let (_to_usrv, accepting) = accept(&client, listener);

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
async fn usrv_speaks_no_radio_protocol_and_reports_no_ports() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client();
    let refused = client
        .listen(ListenRequest {
            listen: Some(listen_request::Listen::Ax25(usession::Ax25Listen {
                station: station("N7LEM"),
                ports: vec![],
            })),
            backlog: None,
        })
        .await
        .expect_err("usrv speaks no AX.25");
    assert_eq!(refused.code(), tonic::Code::Unimplemented);
    assert_eq!(
        refused.message(),
        "usrv speaks telnet and SSH; the radio protocols are ukza's to serve"
    );
    let ports = client.ports(PortsRequest {}).await.unwrap().into_inner();
    assert_eq!(ports.ports, vec![]);
    let (_tx, requests) = mpsc::channel::<usession::Outbound>(1);
    let refused =
        client.connect(ReceiverStream::new(requests)).await.expect_err("usrv opens no circuits");
    assert_eq!(refused.code(), tonic::Code::Unimplemented);
    assert_eq!(refused.message(), "usrv answers callers; outbound circuits are ukza's to open");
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
    client.close_listener(usession::CloseListenerRequest { listener }).await.unwrap();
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
        _key: &russh::keys::ssh_key::PublicKey,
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

    let (to_usrv, accepting) = accept(&client, listener);
    let mut shell = caller.channel_open_session().await.unwrap();
    shell.request_shell(true).await.unwrap();
    let (established, mut circuit) = offered(accepting).await;
    assert_eq!(established.protocol, Protocol::Ssh as i32);
    assert_eq!(established.local, socket(&address));
    assert_eq!(established.user, station("K1ABC"));
    let Some(usession::Address { address: Some(usession::address::Address::Socket(remote)) }) =
        established.remote
    else {
        panic!("the remote end of an SSH circuit is a socket");
    };
    assert!(remote.address.starts_with("127.0.0.1:"), "{remote:?}");

    shell.data(&b"abc\r"[..]).await.unwrap();
    assert_eq!(data_until(&mut circuit, b"abc\r").await, b"abc\r");
    to_usrv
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
    auth.set_flags(&crate::test_util::who("K1ABC"), crate::identity::Flags::KEY_ONLY).unwrap();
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
    let key =
        russh::keys::PrivateKey::random(&mut rand::thread_rng(), russh::keys::Algorithm::Ed25519)
            .unwrap();
    local
        .set_ssh_keys(&crate::test_util::who("K1ABC"), &key.public_key().to_openssh().unwrap())
        .unwrap();
    let serving = Serving::start(AuthService::new(Config::for_tests(), local)).await;
    let mut client = serving.client();
    let address = free_address();
    let listener = client.listen(ssh(&address)).await.unwrap().into_inner().listener;

    let mut caller = ssh_caller(&address).await;
    let signed = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
    assert!(caller.authenticate_publickey("K1ABC", signed).await.unwrap().success());
    let (_to_usrv, accepting) = accept(&client, listener);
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
    let (_to_usrv, accepting) = accept(&client, listener);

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
    let (_to_usrv, accepting) = accept(&client, listener);

    let mut caller = TcpStream::connect(&address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"w1aw\r\n").await.unwrap();

    let (established, _circuit) = offered(accepting).await;
    assert_eq!(established.user, station("W1AW"));
    assert!(!established.authenticated, "a typed callsign is a claim, not a proof");
}
