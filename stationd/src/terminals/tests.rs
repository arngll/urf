// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use terminal_api::v1::terminal_client::TerminalClient;
use terminal_api::v1::{
    self, AttachUp, CallsRequest, CloseRequest, ListenRequest, Offered, SessionEvent, attach_up,
    session_event,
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
use urf::terminal::wire::socket_address;
use urf::test_util::password_hash;

type Client = TerminalClient<tonic::transport::Channel>;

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
        let socket = dir.path().join("stationd.sock");
        let cancel = CancellationToken::new();
        serve(Service::new(auth), &urf::listen::Listen::Unix(socket.clone()), cancel.clone())
            .await
            .unwrap();
        Self { _dir: dir, socket, cancel }
    }

    async fn client(&self) -> Client {
        TerminalClient::new(urf::dial::unix(self.socket.clone()).await.unwrap())
    }
}

async fn auth_with(users: &[(&str, &str)]) -> AuthService {
    let local = Local::new(store::Handle::in_memory());
    for (call, password) in users {
        local.set_password(&password_hash(), &urf::test_util::who(call), password).await.unwrap();
    }
    AuthService::new(Config::for_tests(), local)
}

fn free_address() -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

fn telnet(address: std::net::SocketAddr) -> ListenRequest {
    ListenRequest {
        protocol: Some(v1::listen_request::Protocol::Telnet(v1::TelnetListen {
            address: Some(socket_address(address)),
            tls: None,
            srp: false,
        })),
        backlog: None,
        service: "telnet".to_owned(),
    }
}

fn ssh(address: std::net::SocketAddr) -> ListenRequest {
    ListenRequest {
        protocol: Some(v1::listen_request::Protocol::Ssh(v1::SshListen {
            address: Some(socket_address(address)),
            host_key: None,
        })),
        backlog: None,
        service: "ssh".to_owned(),
    }
}

async fn listen(client: &mut Client, request: ListenRequest) -> v1::Listener {
    client.listen(request).await.unwrap().into_inner().listener.unwrap()
}

async fn calls(client: &mut Client, listener: &v1::Listener) -> tonic::Streaming<Offered> {
    client.calls(CallsRequest { listener: Some(listener.clone()) }).await.unwrap().into_inner()
}

async fn offered(calls: &mut tonic::Streaming<Offered>) -> Offered {
    tokio::time::timeout(Duration::from_secs(5), calls.message())
        .await
        .expect("an offer within five seconds")
        .unwrap()
        .expect("an offer")
}

struct Attached {
    up: mpsc::Sender<AttachUp>,
    events: tonic::Streaming<SessionEvent>,
}

fn up(message: attach_up::Message) -> AttachUp {
    AttachUp { message: Some(message) }
}

async fn attaching(
    client: &mut Client,
    session: Option<v1::Session>,
) -> Result<Attached, tonic::Status> {
    let (to_stationd, requests) = mpsc::channel(8);
    to_stationd.send(up(attach_up::Message::Attach(v1::Attach { session }))).await.unwrap();
    let mut events = client.attach(ReceiverStream::new(requests)).await?.into_inner();
    let first = events.message().await?.and_then(|e| e.event);
    assert_eq!(first, Some(session_event::Event::Attached(v1::Attached {})));
    Ok(Attached { up: to_stationd, events })
}

async fn attach(client: &mut Client, offered: &Offered) -> Attached {
    attaching(client, offered.session.clone()).await.unwrap()
}

impl Attached {
    async fn say(&self, message: attach_up::Message) {
        self.up.send(up(message)).await.unwrap();
    }

    async fn next(&mut self) -> Option<session_event::Event> {
        tokio::time::timeout(Duration::from_secs(5), self.events.message())
            .await
            .expect("an event within five seconds")
            .unwrap()
            .and_then(|event| event.event)
    }

    async fn data_until(&mut self, needle: &[u8]) -> Vec<u8> {
        let mut heard = Vec::new();
        while !heard.windows(needle.len()).any(|w| w == needle) {
            match self.next().await {
                Some(session_event::Event::Data(data)) => heard.extend(data),
                other => panic!("expected data, got {other:?} after {heard:?}"),
            }
        }
        heard
    }

    async fn closed(&mut self) -> v1::closed::Reason {
        loop {
            match self.next().await {
                Some(session_event::Event::Closed(closed)) => {
                    return v1::closed::Reason::try_from(closed.reason).unwrap();
                }
                Some(session_event::Event::Data(_)) => {}
                other => panic!("expected a close, got {other:?}"),
            }
        }
    }

    async fn local_echo(&mut self) -> bool {
        loop {
            match self.next().await {
                Some(session_event::Event::LocalEcho(echoes)) => return echoes,
                Some(session_event::Event::Data(_)) => {}
                other => panic!("expected local_echo, got {other:?}"),
            }
        }
    }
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

async fn logged_in(address: std::net::SocketAddr, user: &str, password: Option<&str>) -> TcpStream {
    let mut caller = TcpStream::connect(address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(format!("{user}\r\n").as_bytes()).await.unwrap();
    if let Some(password) = password {
        expect(&mut caller, "password: ").await;
        caller.write_all(format!("{password}\r\n").as_bytes()).await.unwrap();
    }
    caller
}

fn telnet_caller(authenticated: bool, local_echo: bool) -> Option<v1::offered::Protocol> {
    Some(v1::offered::Protocol::Telnet(v1::TelnetCaller { authenticated, local_echo }))
}

async fn hung_up(caller: &mut TcpStream) -> bool {
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(2), caller.read_to_end(&mut rest)).await;
    matches!(read, Ok(Ok(_)))
}

#[tokio::test]
async fn a_telnet_caller_who_logs_in_is_offered_as_a_session_with_their_callsign() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let reply = client.listen(telnet(address)).await.unwrap().into_inner();
    assert_eq!((reply.number, reply.bound, reply.backlog), (1, Some(socket_address(address)), 16));
    let mut calls = calls(&mut client, &reply.listener.unwrap()).await;

    let mut caller = logged_in(address, "K1ABC", Some("hunter2")).await;
    let offer = offered(&mut calls).await;
    assert_eq!(
        (
            offer.number,
            offer.remote.clone(),
            offer.local.clone(),
            offer.user.as_str(),
            offer.protocol
        ),
        (
            1,
            Some(socket_address(caller.local_addr().unwrap())),
            Some(socket_address(address)),
            "K1ABC",
            telnet_caller(true, false)
        )
    );

    let mut session = attach(&mut client, &offer).await;
    session.say(attach_up::Message::Data(b"hello from ubbnode\r\n".to_vec())).await;
    expect(&mut caller, "hello from ubbnode\r\n").await;
    caller.write_all(b"abc\r\n").await.unwrap();
    session.data_until(b"abc").await;

    drop(caller);
    assert_eq!(session.closed().await, v1::closed::Reason::HungUp);
    assert_eq!(session.events.message().await.unwrap(), None, "nothing after Closed");
}

#[tokio::test]
async fn a_telnet_caller_whose_connection_is_reset_ends_the_session_broken() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let caller = logged_in(address, "K1ABC", None).await;
    let mut session = attach(&mut client, &offered(&mut calls).await).await;

    caller.set_zero_linger().unwrap();
    drop(caller);
    assert_eq!(session.closed().await, v1::closed::Reason::Broken);
}

#[tokio::test]
async fn a_client_disconnecting_writes_what_it_sent_then_hangs_up() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let mut caller = logged_in(address, "K1ABC", None).await;
    let mut session = attach(&mut client, &offered(&mut calls).await).await;

    session.say(attach_up::Message::Data(b"73\r\n".to_vec())).await;
    session.say(attach_up::Message::Disconnect(v1::Disconnect {})).await;
    expect(&mut caller, "73\r\n").await;
    assert!(hung_up(&mut caller).await, "the caller was not hung up on");
    assert_eq!(session.closed().await, v1::closed::Reason::Disconnected);
}

#[tokio::test]
async fn a_client_that_drops_its_attachment_hangs_up_on_the_caller() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let mut caller = logged_in(address, "K1ABC", None).await;
    let session = attach(&mut client, &offered(&mut calls).await).await;

    drop(session);
    assert!(hung_up(&mut caller).await, "the caller was not hung up on");
}

#[tokio::test]
async fn a_telnet_caller_that_refuses_echo_is_offered_as_echoing_locally() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;

    let mut caller = TcpStream::connect(address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(&[0xFF, 0xFE, 0x01]).await.unwrap();
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();

    let offer = offered(&mut calls).await;
    assert_eq!((offer.user.as_str(), offer.protocol), ("K1ABC", telnet_caller(true, true)));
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
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let mut caller = logged_in(address, "K1ABC", Some("hunter2")).await;
    let mut session = attach(&mut client, &offered(&mut calls).await).await;

    session.say(attach_up::Message::Binary(true)).await;
    let asked = bytes_until(&mut caller, &[IAC, DO, BINARY]).await;
    assert!(asked.windows(3).any(|w| w == [IAC, WILL, BINARY]), "{asked:?}");

    caller.write_all(&[IAC, DO, BINARY, IAC, WILL, BINARY]).await.unwrap();
    caller.write_all(&[0x08, IAC, IAC, b'\r', 0x00]).await.unwrap();
    let heard = session.data_until(&[0x08, 0xFF, b'\r', 0x00]).await;
    assert!(heard.ends_with(&[0x08, 0xFF, b'\r', 0x00]), "{heard:?}");

    session.say(attach_up::Message::Data(b"marker".to_vec())).await;
    let between = bytes_until(&mut caller, b"marker").await;
    assert!(
        !between.windows(2).any(|w| w == [IAC, WONT] || w == [IAC, DONT]),
        "the caller's acknowledgements were refused: {between:?}"
    );

    session.say(attach_up::Message::Binary(false)).await;
    let ended = bytes_until(&mut caller, &[IAC, DONT, BINARY]).await;
    assert!(ended.windows(3).any(|w| w == [IAC, WONT, BINARY]), "{ended:?}");
}

#[tokio::test]
async fn a_telnet_caller_that_takes_up_or_gives_up_its_echo_says_so_on_its_session() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let mut caller = logged_in(address, "K1ABC", Some("hunter2")).await;
    let mut session = attach(&mut client, &offered(&mut calls).await).await;

    caller.write_all(&[IAC, DONT, 0x01]).await.unwrap();
    assert!(session.local_echo().await, "DONT ECHO: the caller echoes for itself");
    caller.write_all(&[IAC, DO, 0x01]).await.unwrap();
    assert!(!session.local_echo().await, "DO ECHO: the station echoes again");
}

#[tokio::test]
async fn a_callsign_without_credentials_is_admitted_as_itself_unauthenticated() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let _caller = logged_in(address, "w1aw", None).await;
    let offer = offered(&mut calls).await;
    assert_eq!((offer.user.as_str(), offer.protocol), ("W1AW", telnet_caller(false, false)));
}

#[tokio::test]
async fn a_login_takes_a_callsign_and_refuses_an_ssid() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;

    let mut caller = TcpStream::connect(address).await.unwrap();
    expect(&mut caller, "user: ").await;
    caller.write_all(b"K1ABC-9\r\n").await.unwrap();
    let said = expect(&mut caller, "user: ").await;
    assert!(said.contains("That is not a callsign."), "{said:?}");
    caller.write_all(b"K1ABC\r\n").await.unwrap();
    expect(&mut caller, "password: ").await;
    caller.write_all(b"hunter2\r\n").await.unwrap();
    assert_eq!(offered(&mut calls).await.user, "K1ABC");
}

#[tokio::test]
async fn a_wrong_password_offers_nothing_and_asks_again() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;

    let mut caller = logged_in(address, "K1ABC", Some("nope")).await;
    let said = expect(&mut caller, "Invalid password\r\nuser: ").await;
    assert!(said.ends_with("Invalid password\r\nuser: "), "{said:?}");
    caller.write_all(b"w1aw\r\n").await.unwrap();
    let offer = offered(&mut calls).await;
    assert_eq!((offer.number, offer.user.as_str()), (1, "W1AW"));
}

#[tokio::test]
async fn a_caller_waits_in_the_backlog_until_calls_are_taken() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let _caller = logged_in(address, "W1AW", None).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut calls = calls(&mut client, &listener).await;
    assert_eq!(offered(&mut calls).await.user, "W1AW");
}

#[tokio::test]
async fn a_full_backlog_tells_the_caller_the_station_is_busy() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let mut request = telnet(address);
    request.backlog = Some(1);
    assert_eq!(client.listen(request).await.unwrap().into_inner().backlog, 1);
    let _waiting = logged_in(address, "W1AW", None).await;
    let mut turned_away = logged_in(address, "K1ABC", None).await;
    expect(&mut turned_away, "The station is busy; try again later.\r\n").await;
}

#[tokio::test]
async fn a_newer_calls_replaces_the_older_and_takes_its_callers() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut older = calls(&mut client, &listener).await;
    let mut newer = calls(&mut client, &listener).await;
    let replaced = tokio::time::timeout(Duration::from_secs(5), older.message())
        .await
        .unwrap()
        .expect_err("the older Calls ends");
    assert_eq!(replaced.code(), tonic::Code::Aborted);
    assert_eq!(replaced.message(), "a newer Calls took over");

    let _caller = logged_in(address, "W1AW", None).await;
    assert_eq!(offered(&mut newer).await.user, "W1AW");
}

#[tokio::test]
async fn a_session_is_attached_once() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let _caller = logged_in(address, "W1AW", None).await;
    let offer = offered(&mut calls).await;
    let _session = attach(&mut client, &offer).await;
    let again = attaching(&mut client, offer.session.clone()).await.err().expect("attached once");
    assert_eq!(
        (again.code(), again.message()),
        (tonic::Code::FailedPrecondition, "the session is not waiting")
    );
}

#[tokio::test]
async fn an_attachment_that_names_no_session_first_is_refused() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let (to_stationd, requests) = mpsc::channel(1);
    to_stationd.send(up(attach_up::Message::Data(b"hi".to_vec()))).await.unwrap();
    let refused = match client.attach(ReceiverStream::new(requests)).await {
        Ok(reply) => reply.into_inner().message().await.expect_err("refused"),
        Err(status) => status,
    };
    assert_eq!(
        (refused.code(), refused.message()),
        (tonic::Code::FailedPrecondition, "attach names the session first")
    );
}

#[tokio::test]
async fn a_descriptor_of_another_connection_or_never_issued_names_nothing() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let _caller = logged_in(address, "W1AW", None).await;
    let offer = offered(&mut calls).await;

    let mut other = serving.client().await;
    let theirs = other.close(CloseRequest { listener: Some(listener.clone()) }).await.unwrap_err();
    assert_eq!((theirs.code(), theirs.message()), (tonic::Code::NotFound, "no such object"));
    let theirs = attaching(&mut other, offer.session.clone()).await.err().expect("not theirs");
    assert_eq!(theirs.code(), tonic::Code::NotFound);

    let never = v1::Listener { descriptor: vec![0; 24] };
    let never = client.close(CloseRequest { listener: Some(never) }).await.unwrap_err();
    assert_eq!(never.code(), tonic::Code::NotFound);
    let _session = attach(&mut client, &offer).await;
}

#[tokio::test]
async fn closing_a_listener_already_closed_succeeds() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let listener = listen(&mut client, telnet(free_address())).await;
    client.close(CloseRequest { listener: Some(listener.clone()) }).await.expect("closed");
    client.close(CloseRequest { listener: Some(listener) }).await.expect("closed again");
}

#[tokio::test]
async fn closing_a_listener_ends_its_calls_and_leaves_its_sessions() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    let mut calls = calls(&mut client, &listener).await;
    let mut caller = logged_in(address, "W1AW", None).await;
    let mut session = attach(&mut client, &offered(&mut calls).await).await;

    client.close(CloseRequest { listener: Some(listener) }).await.unwrap();
    assert_eq!(calls.message().await.unwrap(), None, "Calls ends with its listener");
    session.say(attach_up::Message::Data(b"still here\r\n".to_vec())).await;
    expect(&mut caller, "still here\r\n").await;
    caller.write_all(b"me too\r\n").await.unwrap();
    session.data_until(b"me too").await;
}

#[tokio::test]
async fn an_address_already_listened_on_is_refused() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    listen(&mut client, telnet(address)).await;
    let refused = client.listen(ssh(address)).await.expect_err("one listener per address");
    assert_eq!(
        (refused.code(), refused.message().to_owned()),
        (tonic::Code::AlreadyExists, format!("{address} is already listened on"))
    );
}

#[tokio::test]
async fn a_listen_that_names_no_address_is_malformed() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let mut client = serving.client().await;
    let mut request = telnet(free_address());
    let Some(v1::listen_request::Protocol::Telnet(telnet)) = request.protocol.as_mut() else {
        unreachable!()
    };
    telnet.address = None;
    let refused = client.listen(request).await.expect_err("malformed");
    assert_eq!(
        (refused.code(), refused.message()),
        (tonic::Code::InvalidArgument, "telnet.address: unset")
    );
}

async fn refused_within(address: std::net::SocketAddr, within: Duration) -> bool {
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
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, telnet(address)).await;
    client.close(CloseRequest { listener: Some(listener) }).await.unwrap();
    assert!(refused_within(address, Duration::from_secs(5)).await, "closed, so let go");
    listen(&mut client, telnet(address)).await;

    let other = free_address();
    {
        let mut lost = serving.client().await;
        listen(&mut lost, telnet(other)).await;
        assert!(TcpStream::connect(other).await.is_ok(), "bound while its client is there");
    }
    assert!(refused_within(other, Duration::from_secs(5)).await, "its client is gone");
}

#[tokio::test]
async fn a_lost_client_hangs_up_the_sessions_offered_to_it() {
    let serving = Serving::start(auth_with(&[]).await).await;
    let address = free_address();
    let mut caller = {
        let mut lost = serving.client().await;
        let listener = listen(&mut lost, telnet(address)).await;
        let mut calls = calls(&mut lost, &listener).await;
        let caller = logged_in(address, "W1AW", None).await;
        offered(&mut calls).await;
        caller
    };
    assert!(hung_up(&mut caller).await, "the caller was not hung up on");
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

async fn ssh_caller(address: std::net::SocketAddr) -> russh::client::Handle<Trusting> {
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

fn ssh_caller_on(channel: v1::ssh_caller::Channel) -> Option<v1::offered::Protocol> {
    Some(v1::offered::Protocol::Ssh(v1::SshCaller { channel: channel as i32 }))
}

#[tokio::test]
async fn an_ssh_caller_who_authenticates_is_offered_a_shell_session_and_an_sftp_session() {
    let serving = Serving::start(auth_with(&[("K1ABC", "hunter2")]).await).await;
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, ssh(address)).await;
    let mut calls = calls(&mut client, &listener).await;

    let mut refused = ssh_caller(address).await;
    assert!(!refused.authenticate_password("K1ABC", "nope").await.unwrap().success());

    let mut caller = ssh_caller(address).await;
    assert!(caller.authenticate_password("K1ABC", "hunter2").await.unwrap().success());
    let mut shell = caller.channel_open_session().await.unwrap();
    shell.request_shell(true).await.unwrap();
    let offer = offered(&mut calls).await;
    assert_eq!(
        (offer.local.clone(), offer.user.as_str(), offer.protocol),
        (Some(socket_address(address)), "K1ABC", ssh_caller_on(v1::ssh_caller::Channel::Shell))
    );
    let remote = urf::terminal::wire::socket(offer.remote.as_ref().unwrap()).unwrap();
    assert_eq!(remote.ip(), std::net::Ipv4Addr::LOCALHOST);

    let mut session = attach(&mut client, &offer).await;
    shell.data(&b"abc\r"[..]).await.unwrap();
    assert_eq!(session.data_until(b"abc\r").await, b"abc\r");
    session.say(attach_up::Message::Data(b"N7LEM > ".to_vec())).await;
    assert_eq!(channel_data(&mut shell, b"N7LEM > ").await, b"N7LEM > ");

    let sftp = caller.channel_open_session().await.unwrap();
    sftp.request_subsystem(true, "sftp").await.unwrap();
    let offer = offered(&mut calls).await;
    assert_eq!(
        (offer.user.as_str(), offer.protocol),
        ("K1ABC", ssh_caller_on(v1::ssh_caller::Channel::Sftp))
    );
    let mut session = attach(&mut client, &offer).await;
    let init = [0u8, 0, 0, 5, 1, 0, 0, 0, 3];
    sftp.data(&init[..]).await.unwrap();
    assert_eq!(session.data_until(&init).await, init);
}

#[tokio::test]
async fn a_key_only_operator_is_not_let_in_by_password() {
    let auth = auth_with(&[("K1ABC", "hunter2")]).await;
    auth.set_flags(&urf::test_util::who("K1ABC"), urf::identity::Flags::KEY_ONLY).unwrap();
    let serving = Serving::start(auth).await;
    let mut client = serving.client().await;
    let address = free_address();
    listen(&mut client, ssh(address)).await;

    let mut caller = ssh_caller(address).await;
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
    let mut client = serving.client().await;
    let address = free_address();
    let listener = listen(&mut client, ssh(address)).await;
    let mut calls = calls(&mut client, &listener).await;

    let mut caller = ssh_caller(address).await;
    let signed = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
    assert!(caller.authenticate_publickey("K1ABC", signed).await.unwrap().success());
    let shell = caller.channel_open_session().await.unwrap();
    shell.request_shell(true).await.unwrap();
    assert_eq!(offered(&mut calls).await.user, "K1ABC");
}

fn up_ok(message: attach_up::Message) -> Result<AttachUp, tonic::Status> {
    Ok(up(message))
}

#[tokio::test]
async fn a_client_disconnecting_ends_its_session_after_what_it_sent() {
    let (ours, mut theirs) = urf::circuit::pair(8);
    let (sender, _reader) = ours.split();
    let disconnected = CancellationToken::new();
    let mut requests = tokio_stream::iter([
        up_ok(attach_up::Message::Data(b"one".to_vec())),
        Ok(AttachUp { message: None }),
        up_ok(attach_up::Message::Binary(true)),
        up_ok(attach_up::Message::Disconnect(v1::Disconnect {})),
        up_ok(attach_up::Message::Data(b"after".to_vec())),
    ]);
    super::pump_in(&mut requests, sender, disconnected.clone()).await;
    assert_eq!(theirs.recv().await, Ok(Received::Data(Bytes::from_static(b"one"))));
    assert_eq!(theirs.recv().await, Ok(Received::Terminal(Terminal::Binary(true))));
    assert_eq!(theirs.recv().await, Ok(Received::Closed(Close::normal())));
    assert!(disconnected.is_cancelled());
    assert_eq!(
        requests.next().await.map(Result::unwrap),
        up_ok(attach_up::Message::Data(b"after".to_vec())).ok()
    );
}

#[tokio::test]
async fn a_client_whose_attachment_fails_ends_its_session_unannounced() {
    let (ours, mut theirs) = urf::circuit::pair(8);
    let (sender, _reader) = ours.split();
    let disconnected = CancellationToken::new();
    let requests = tokio_stream::iter([
        up_ok(attach_up::Message::Data(b"one".to_vec())),
        Err(tonic::Status::cancelled("gone")),
    ]);
    super::pump_in(requests, sender, disconnected.clone()).await;
    assert_eq!(theirs.recv().await, Ok(Received::Data(Bytes::from_static(b"one"))));
    assert_eq!(theirs.recv().await, Ok(Received::Closed(Close::normal())));
    assert!(!disconnected.is_cancelled());
}

#[test]
fn a_session_closes_as_its_caller_or_its_client_ended_it() {
    use urf::circuit::Reason;
    let ours = CancellationToken::new();
    let closed = |reason| Ok(Received::Closed(Close { reason, detail: String::new() }));
    assert_eq!(super::closed(&ours, closed(Reason::Normal)), v1::closed::Reason::HungUp);
    assert_eq!(super::closed(&ours, closed(Reason::LinkFailure)), v1::closed::Reason::Broken);
    ours.cancel();
    assert_eq!(super::closed(&ours, closed(Reason::Normal)), v1::closed::Reason::Disconnected);
}

#[tokio::test]
async fn a_server_stopped_lets_go_of_its_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("run").join("stationd.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    std::fs::write(&socket, b"stale").unwrap();
    let cancel = CancellationToken::new();
    let address = urf::listen::Listen::Unix(socket.clone());
    let serving =
        serve(Service::new(auth_with(&[]).await), &address, cancel.clone()).await.unwrap();
    let mut client = TerminalClient::new(urf::dial::unix(socket.clone()).await.unwrap());
    listen(&mut client, telnet(free_address())).await;
    drop(client);
    cancel.cancel();
    serving.await.unwrap();
    assert!(!socket.exists());
}

#[tokio::test]
async fn a_server_on_tcp_answers_until_stopped() {
    let address = free_address();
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
    let mut client = TerminalClient::new(channel);
    listen(&mut client, telnet(free_address())).await;
    drop(client);
    cancel.cancel();
    serving.await.unwrap();
    assert!(TcpStream::connect(address).await.is_err());
}

#[test]
fn an_offer_waiting_when_its_listener_is_closed_is_refused_though_calls_holds_its_queue() {
    let (sender, offers) = async_channel::bounded(4);
    let (circuit, _caller) = urf::circuit::pair(1);
    let address: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
    sender
        .try_send(super::Offer {
            login: super::Login::Telnet { authenticated: false, local_echo: false },
            remote: address,
            local: address,
            user: urf::types::station::Id::try_from("N7LEM").unwrap(),
            circuit,
        })
        .unwrap();
    let pending_calls = offers.clone();
    let listener = super::Listener {
        owner: urf::listen::Connection::from(1),
        address,
        sender,
        offers,
        stop: CancellationToken::new(),
        calls: CancellationToken::new(),
    };

    drop(listener);

    assert!(pending_calls.try_recv().is_err());
}
