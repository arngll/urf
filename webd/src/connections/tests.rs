// SPDX-License-Identifier: ISC

use std::any::Any;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::{Request, StatusCode, Version};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use futures_util::{SinkExt, StreamExt, stream};
use http_body_util::BodyExt;
use hyper::client::conn::http2::{self, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustix::net::sockopt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::either::Either;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use super::{
    Arrived, BODY_TIMEOUT, Certificates, Connections, HEAD_TIMEOUT, presented_at, serve_http1,
    serve_http2,
};
use crate::HttpState;
use crate::test_util::{browser_over_http2, websocket_over_http2};
use internet_utils::tls::testing::{generate_self_signed, trust_anything};
use urf::hangup::Watch;
use urf::service::passing::{self, Passed, Passer};

const WITHIN: Duration = Duration::from_secs(20);
const HTTP: u64 = 1;
const HTTPS: u64 = 2;
const GET_AND_KEEP: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
const GET_AND_CLOSE: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
const A_SECOND: Duration = Duration::from_secs(1);
const A_MINUTE: Duration = Duration::from_secs(60);

struct Stationd {
    listener: TcpListener,
    passer: Passer,
}

impl Stationd {
    async fn passes(&self, number: u64) -> TcpStream {
        let browser = TcpStream::connect(self.at()).await.unwrap();
        let (accepted, _) = self.listener.accept().await.unwrap();
        self.passer.pass(number, accepted.as_fd()).unwrap();
        browser
    }

    fn at(&self) -> SocketAddr {
        self.listener.local_addr().unwrap()
    }
}

async fn passing(most: usize) -> (Stationd, Connections) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (passer, taken) = passing::pair().unwrap();
    let certificates = Certificates::from_iter([(
        listener.local_addr().unwrap(),
        generate_self_signed("N7LEM").unwrap(),
    )]);
    let connections = Connections::new(Passed::over(taken).unwrap(), certificates, most);
    (Stationd { listener, passer }, connections)
}

async fn serving(most: usize) -> Stationd {
    serving_until(most, CancellationToken::new()).await.0
}

async fn serving_until(most: usize, stopping: CancellationToken) -> (Stationd, JoinHandle<()>) {
    let (stationd, connections) = passing(most).await;
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let state = HttpState {
        packetd: std::sync::Arc::new(urf::packetd::Protocol::none()),
        ..crate::test_util::state_for(&ts)
    };
    let served = tokio::spawn(async move {
        let _ts = ts;
        crate::serve(state, connections, stopping).await
    });
    (stationd, served)
}

async fn index(mut browser: impl AsyncRead + AsyncWrite + Unpin) -> String {
    browser.write_all(GET_AND_CLOSE).await.unwrap();
    let mut heard = Vec::new();
    let read = tokio::time::timeout(WITHIN, browser.read_to_end(&mut heard)).await;
    read.expect("the page in time").unwrap();
    String::from_utf8(heard).unwrap()
}

const INDEX: &str = "<h1>N7LEM</h1><p>webd 0.1.0</p><table><tr><td>Sessions</td><td>0</td></tr>\
                     <tr><td>packetd</td><td>not attached</td></tr></table></body></html>";

fn assert_is_the_index(answer: &str) {
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    assert!(answer.ends_with(INDEX), "{answer}");
}

async fn secured(
    stationd: &Stationd,
    offered: &[&[u8]],
) -> (Option<Vec<u8>>, impl AsyncRead + AsyncWrite + Unpin + Send + use<>) {
    let browser = stationd.passes(HTTPS).await;
    let name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
    let offered = offered.iter().map(|protocol| protocol.to_vec()).collect();
    let secured = trust_anything().with_alpn(offered).connect(name, browser).await.unwrap();
    let agreed = secured.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
    (agreed, secured)
}

fn get_of(path: &str) -> Request<Body> {
    Request::get(format!("http://localhost{path}")).body(Body::empty()).unwrap()
}

async fn answer(browser: &mut SendRequest<Body>, request: Request<Body>) -> (StatusCode, String) {
    let response = browser.send_request(request).await.unwrap();
    assert_eq!(response.version(), Version::HTTP_2);
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.into()).unwrap())
}

async fn is_closed(mut browser: TcpStream) {
    let mut heard = Vec::new();
    let read = tokio::time::timeout(WITHIN, browser.read_to_end(&mut heard)).await;
    read.expect("closed in time").unwrap();
    assert_eq!(heard, b"");
}

#[tokio::test]
async fn a_page_is_served_over_a_connection_passed_as_http() {
    let stationd = serving(8).await;
    assert_is_the_index(&index(stationd.passes(HTTP).await).await);
}

#[tokio::test]
async fn a_page_is_served_over_tls_on_a_connection_passed_as_https() {
    let stationd = serving(8).await;
    let browser = stationd.passes(HTTPS).await;
    let name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
    let secured = trust_anything().connect(name, browser).await.unwrap();
    assert_is_the_index(&index(secured).await);
}

#[tokio::test]
async fn a_browser_that_offers_http2_over_tls_is_served_http2() {
    let stationd = serving(8).await;
    let (agreed, secured) = secured(&stationd, &[b"h2", b"http/1.1"]).await;
    assert_eq!(agreed.as_deref(), Some(&b"h2"[..]));
    let mut browser = browser_over_http2(secured).await;
    let answered = tokio::time::timeout(WITHIN, answer(&mut browser, get_of("/"))).await;
    let (status, body) = answered.expect("the page in time");
    assert_eq!(status, StatusCode::OK);
    assert!(body.ends_with(INDEX), "{body}");
}

#[tokio::test]
async fn a_browser_that_offers_only_http1_over_tls_is_served_http1() {
    let stationd = serving(8).await;
    let (agreed, secured) = secured(&stationd, &[b"http/1.1"]).await;
    assert_eq!(agreed.as_deref(), Some(&b"http/1.1"[..]));
    assert_is_the_index(&index(secured).await);
}

#[tokio::test]
async fn a_browser_that_offers_no_protocol_over_tls_is_served_http1() {
    let stationd = serving(8).await;
    let (agreed, secured) = secured(&stationd, &[]).await;
    assert_eq!(agreed, None);
    assert_is_the_index(&index(secured).await);
}

#[tokio::test]
async fn a_connection_whose_handshake_stalls_does_not_hold_up_the_next() {
    let stationd = serving(8).await;
    let _stalled = stationd.passes(HTTPS).await;
    assert_is_the_index(&index(stationd.passes(HTTP).await).await);
}

#[tokio::test]
async fn a_connection_over_the_bound_is_closed_until_one_that_is_served_ends() {
    let stationd = serving(1).await;
    let served = stationd.passes(HTTP).await;
    is_closed(stationd.passes(HTTP).await).await;
    assert_is_the_index(&index(served).await);
    let again = async {
        loop {
            let mut browser = stationd.passes(HTTP).await;
            let _ = browser.write_all(GET_AND_KEEP).await;
            let mut heard = [0; 15];
            if browser.read_exact(&mut heard).await.is_ok() {
                return heard;
            }
        }
    };
    let heard = tokio::time::timeout(WITHIN, again).await.expect("a place in time");
    assert_eq!(&heard, b"HTTP/1.1 200 OK");
}

#[tokio::test]
async fn the_33rd_connection_from_a_reverse_proxy_on_this_machine_is_served_too() {
    let stationd = serving(1024).await;
    let mut kept = Vec::new();
    for _ in 0..33 {
        let mut browser = stationd.passes(HTTP).await;
        browser.write_all(GET_AND_KEEP).await.unwrap();
        let mut heard = [0; 15];
        browser.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"HTTP/1.1 200 OK");
        kept.push(browser);
    }
}

#[tokio::test]
async fn a_connection_passed_with_another_number_is_closed() {
    let stationd = serving(8).await;
    is_closed(stationd.passes(3).await).await;
    assert_is_the_index(&index(stationd.passes(HTTP).await).await);
}

#[tokio::test]
async fn a_connections_addresses_are_read_from_its_descriptor() {
    let (stationd, mut connections) = passing(8).await;
    let browser = stationd.passes(HTTP).await;
    let accepted = tokio::time::timeout(WITHIN, connections.accept()).await;
    let (_connection, arrived) = accepted.expect("a connection in time");
    let remote = browser.local_addr().unwrap();
    assert_eq!(arrived, Arrived { local: stationd.at(), remote, secure: false });
}

#[tokio::test]
async fn tcp_ends_a_connection_whose_browser_has_vanished_or_does_not_read() {
    let (stationd, mut connections) = passing(8).await;
    let _browser = stationd.passes(HTTP).await;
    let accepted = tokio::time::timeout(WITHIN, connections.accept()).await;
    let (connection, _) = accepted.expect("a connection in time");
    let Either::Left(stream) = &connection.stream else {
        panic!("a connection passed as HTTP has no TLS");
    };
    assert!(sockopt::socket_keepalive(stream).unwrap());
    assert_eq!(sockopt::tcp_keepidle(stream).unwrap(), Duration::from_secs(300));
    assert_eq!(sockopt::tcp_user_timeout(stream).unwrap(), 900_000);
}

struct Terminal {
    browser: Box<dyn Any + Send>,
    opened: oneshot::Receiver<()>,
    hung_up: oneshot::Receiver<()>,
}

async fn a_terminal_that_reads_nothing(offered: Option<&[u8]>) -> Terminal {
    let (stationd, mut connections) = passing(8).await;
    let (opens, opened) = oneshot::channel();
    let (hangs_up, hung_up) = oneshot::channel();
    let tells = Arc::new(Mutex::new(Some((opens, hangs_up))));
    let terminal = async move |upgrade: WebSocketUpgrade,
                               Extension(watch): Extension<Arc<Watch>>| {
        let (opens, hangs_up) = tells.lock().unwrap().take().unwrap();
        upgrade.on_upgrade(async move |_unread| {
            opens.send(()).unwrap();
            watch.hung_up().await;
            hangs_up.send(()).unwrap();
        })
    };
    let router = Router::new().route("/ws", get(terminal.clone()).connect(terminal));
    tokio::spawn(async move {
        let (connection, arrived) = connections.accept().await;
        connection.serve(arrived, router, CancellationToken::new()).await
    });
    let browser: Box<dyn Any + Send> = match offered {
        None => {
            let browser = stationd.passes(HTTP).await;
            let opening = tokio_tungstenite::client_async("ws://localhost/ws", browser);
            let (mut socket, _) = opening.await.unwrap();
            socket.send(Message::Text("typed ahead".into())).await.unwrap();
            Box::new(socket)
        }
        Some(protocol) => {
            let (agreed, secured) = secured(&stationd, &[protocol]).await;
            assert_eq!(agreed.as_deref(), Some(protocol));
            let connection = http2::handshake(TokioExecutor::new(), TokioIo::new(secured));
            let (mut browser, connection) = connection.await.unwrap();
            let connected = tokio::spawn(connection);
            let request = Request::builder().uri("https://localhost/ws");
            let mut socket = websocket_over_http2(&mut browser, request).await;
            socket.send(Message::Text("typed ahead".into())).await.unwrap();
            Box::new((AbortOnDropHandle::new(connected), browser, socket))
        }
    };
    Terminal { browser, opened, hung_up }
}

#[tokio::test]
async fn a_websocket_can_learn_that_its_browser_hung_up_without_reading_what_it_typed() {
    for offered in [None, Some(&b"h2"[..])] {
        let Terminal { browser, opened, mut hung_up } =
            a_terminal_that_reads_nothing(offered).await;
        tokio::time::timeout(WITHIN, opened).await.expect("a terminal in time").unwrap();
        let while_there = tokio::time::timeout(Duration::from_millis(100), &mut hung_up).await;
        assert!(while_there.is_err());
        drop(browser);
        tokio::time::timeout(WITHIN, hung_up).await.expect("the hangup in time").unwrap();
    }
}

#[tokio::test]
async fn stopping_closes_a_connection_kept_for_the_next_request() {
    let stopping = CancellationToken::new();
    let (stationd, served) = serving_until(8, stopping.clone()).await;
    let mut browser = stationd.passes(HTTP).await;
    browser.write_all(GET_AND_KEEP).await.unwrap();
    let mut heard = [0; 15];
    browser.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"HTTP/1.1 200 OK");
    stopping.cancel();
    tokio::time::timeout(WITHIN, served).await.expect("stopped in time").unwrap();
    browser.read_to_end(&mut Vec::new()).await.unwrap();
}

const LONG: usize = 1 << 20;
const PIECE: usize = 1 << 14;

fn router() -> Router {
    Router::new()
        .route("/", get(async |ConnectInfo(arrived): ConnectInfo<Arrived>| format!("{arrived:?}")))
        .route("/upload", post(async |body: String| body))
        .route(
            "/slow",
            get(async || {
                tokio::time::sleep(2 * HEAD_TIMEOUT).await;
                "at last"
            }),
        )
        .route("/long", get(async || "x".repeat(LONG)))
        .route("/pieces", get(async || Body::from_stream(stream::iter(pieces()))))
        .route(
            "/pausing",
            get(async || Body::from_stream(stream::iter(["one ", "two"]).then(late))),
        )
        .route("/echo", get(echo).connect(echo))
}

fn pieces() -> impl Iterator<Item = Result<String, Infallible>> {
    std::iter::repeat_n(Ok("x".repeat(PIECE)), LONG / PIECE)
}

async fn late(piece: &'static str) -> Result<&'static str, Infallible> {
    tokio::time::sleep(20 * A_MINUTE).await;
    Ok(piece)
}

async fn echo(upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(async |mut socket| {
        while let Some(Ok(message)) = socket.recv().await {
            socket.send(message).await.unwrap();
        }
    })
}

fn browsing() -> DuplexStream {
    let (browser, stream) = tokio::io::duplex(4096);
    tokio::spawn(serve_http1(stream, arrived(), router(), CancellationToken::new()));
    browser
}

type Served = JoinHandle<hyper::Result<()>>;

fn serving_http2(stopping: CancellationToken) -> (DuplexStream, Served) {
    let (browser, stream) = tokio::io::duplex(4096);
    (browser, tokio::spawn(serve_http2(stream, arrived(), router(), stopping)))
}

async fn browsing_http2() -> (SendRequest<Body>, Served) {
    let (browser, served) = serving_http2(CancellationToken::new());
    (browser_over_http2(browser).await, served)
}

async fn browsing_with_a_small_window(stopping: CancellationToken) -> (SendRequest<Body>, Served) {
    let (browser, served) = serving_http2(stopping);
    let (browser, connection) = http2::Builder::new(TokioExecutor::new())
        .timer(TokioTimer::new())
        .keep_alive_interval(A_MINUTE / 2)
        .keep_alive_while_idle(true)
        .initial_stream_window_size(65_535)
        .handshake(TokioIo::new(browser))
        .await
        .unwrap();
    tokio::spawn(connection);
    (browser, served)
}

async fn is_ended(served: Served) {
    let ended = tokio::time::timeout(120 * A_MINUTE, served).await;
    ended.expect("the connection is ended").unwrap().unwrap();
}

fn arrived() -> Arrived {
    Arrived {
        local: "192.0.2.1:80".parse().unwrap(),
        remote: "192.0.2.7:50000".parse().unwrap(),
        secure: false,
    }
}

async fn heard_until_closed(mut browser: DuplexStream) -> String {
    let mut heard = String::new();
    browser.read_to_string(&mut heard).await.unwrap();
    heard
}

fn assert_answers(heard: &str, body: &str) {
    assert!(heard.starts_with("HTTP/1.1 200 OK\r\n"), "{heard}");
    let (_, said) = heard.split_once("\r\n\r\n").unwrap();
    assert_eq!(said, body);
}

#[tokio::test(start_paused = true)]
async fn a_browser_that_sends_nothing_is_closed() {
    let began = Instant::now();
    assert_eq!(heard_until_closed(browsing()).await, "");
    assert_eq!(began.elapsed(), HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn a_browser_that_sends_part_of_a_head_is_closed_however_late_the_part() {
    let began = Instant::now();
    let mut browser = browsing();
    browser.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    tokio::time::sleep(HEAD_TIMEOUT - A_SECOND).await;
    browser.write_all(b"Host: localhost\r\n").await.unwrap();
    assert_eq!(heard_until_closed(browser).await, "");
    assert_eq!(began.elapsed(), HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_is_late_but_within_the_limit_is_answered() {
    let mut browser = browsing();
    tokio::time::sleep(HEAD_TIMEOUT - A_SECOND).await;
    browser.write_all(GET_AND_CLOSE).await.unwrap();
    assert_answers(&heard_until_closed(browser).await, &format!("{:?}", arrived()));
}

#[tokio::test(start_paused = true)]
async fn a_kept_connection_has_the_whole_limit_again_for_its_next_request() {
    let began = Instant::now();
    let mut browser = browsing();
    tokio::time::sleep(HEAD_TIMEOUT - A_SECOND).await;
    browser.write_all(GET_AND_KEEP).await.unwrap();
    assert_answers(&heard_until_closed(browser).await, &format!("{:?}", arrived()));
    assert_eq!(began.elapsed(), 2 * HEAD_TIMEOUT - A_SECOND);
}

#[tokio::test(start_paused = true)]
async fn an_upload_that_stops_is_refused_and_its_connection_closed() {
    let began = Instant::now();
    let mut browser = browsing();
    let head = b"POST /upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n";
    browser.write_all(head).await.unwrap();
    tokio::time::sleep(A_SECOND).await;
    browser.write_all(b"first").await.unwrap();
    let heard = heard_until_closed(browser).await;
    assert!(heard.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{heard}");
    let (_, said) = heard.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        said,
        "Failed to buffer the request body: data was not received within the designated timeout"
    );
    assert_eq!(began.elapsed(), A_SECOND + BODY_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn an_upload_that_keeps_moving_may_take_longer_than_the_limit() {
    let mut browser = browsing();
    let head = b"POST /upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 13\r\n\
                 Connection: close\r\n\r\n";
    browser.write_all(head).await.unwrap();
    for piece in ["one ", "two ", "three"] {
        tokio::time::sleep(BODY_TIMEOUT - A_SECOND).await;
        browser.write_all(piece.as_bytes()).await.unwrap();
    }
    assert_answers(&heard_until_closed(browser).await, "one two three");
}

#[tokio::test(start_paused = true)]
async fn an_answer_may_take_longer_than_the_limit() {
    let mut browser = browsing();
    let request = b"GET /slow HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    browser.write_all(request).await.unwrap();
    assert_answers(&heard_until_closed(browser).await, "at last");
}

#[tokio::test(start_paused = true)]
async fn a_websocket_may_be_silent_for_longer_than_the_limit() {
    let (mut socket, _) =
        tokio_tungstenite::client_async("ws://localhost/echo", browsing()).await.unwrap();
    tokio::time::sleep(2 * HEAD_TIMEOUT).await;
    socket.send(Message::Text("still here".into())).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap(), Message::Text("still here".into()));
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_browser_that_asks_for_nothing_is_closed() {
    let began = Instant::now();
    let (_browser, served) = browsing_http2().await;
    let _ = served.await.unwrap();
    assert_eq!(began.elapsed(), HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_kept_connection_has_the_whole_limit_again_for_its_next_request() {
    let began = Instant::now();
    let (mut browser, served) = browsing_http2().await;
    tokio::time::sleep(HEAD_TIMEOUT - A_SECOND).await;
    let answered = answer(&mut browser, get_of("/")).await;
    assert_eq!(answered, (StatusCode::OK, format!("{:?}", arrived())));
    let _ = served.await.unwrap();
    assert_eq!(began.elapsed(), 2 * HEAD_TIMEOUT - A_SECOND);
}

#[tokio::test(start_paused = true)]
async fn over_http2_an_answer_may_take_longer_than_the_limit() {
    let began = Instant::now();
    let (mut browser, served) = browsing_http2().await;
    let answered = answer(&mut browser, get_of("/slow")).await;
    assert_eq!(answered, (StatusCode::OK, "at last".to_owned()));
    assert_eq!(began.elapsed(), 2 * HEAD_TIMEOUT);
    let _ = served.await.unwrap();
    assert_eq!(began.elapsed(), 3 * HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_an_answer_that_the_browser_is_slow_to_read_is_sent_whole() {
    let began = Instant::now();
    let (mut browser, served) = browsing_with_a_small_window(CancellationToken::new()).await;
    let response = browser.send_request(get_of("/long")).await.unwrap();
    tokio::time::sleep(3 * HEAD_TIMEOUT).await;
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body.len(), LONG);
    let _ = served.await.unwrap();
    assert_eq!(began.elapsed(), 4 * HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_browser_that_does_not_read_an_answer_is_closed() {
    let began = Instant::now();
    let (mut browser, served) = browsing_with_a_small_window(CancellationToken::new()).await;
    let _unread = browser.send_request(get_of("/long")).await.unwrap();
    is_ended(served).await;
    assert_eq!(began.elapsed(), 16 * A_MINUTE);
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_browser_that_does_not_read_an_answer_sent_in_pieces_is_closed() {
    let began = Instant::now();
    let (mut browser, served) = browsing_with_a_small_window(CancellationToken::new()).await;
    let _unread = browser.send_request(get_of("/pieces")).await.unwrap();
    is_ended(served).await;
    assert_eq!(began.elapsed(), 16 * A_MINUTE);
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_browser_that_reads_slowly_but_steadily_is_sent_the_whole_answer() {
    let (mut browser, _served) = browsing_with_a_small_window(CancellationToken::new()).await;
    let mut body = browser.send_request(get_of("/pieces")).await.unwrap().into_body();
    let mut read = 0;
    for _ in 0..12 {
        tokio::time::sleep(4 * A_MINUTE).await;
        read += body.frame().await.unwrap().unwrap().into_data().unwrap().len();
    }
    read += body.collect().await.unwrap().to_bytes().len();
    assert_eq!(read, LONG);
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_page_may_pause_in_its_answer_for_longer_than_a_browser_may() {
    let began = Instant::now();
    let (mut browser, _served) = browsing_with_a_small_window(CancellationToken::new()).await;
    let answered = answer(&mut browser, get_of("/pausing")).await;
    assert_eq!(answered, (StatusCode::OK, "one two".to_owned()));
    assert_eq!(began.elapsed(), 40 * A_MINUTE);
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_silent_websocket_keeps_a_connection_on_which_an_answer_is_not_read() {
    let began = Instant::now();
    let (mut browser, served) = browsing_with_a_small_window(CancellationToken::new()).await;
    let request = Request::builder().uri("http://localhost/echo");
    let mut socket = websocket_over_http2(&mut browser, request).await;
    let _unread = browser.send_request(get_of("/long")).await.unwrap();
    tokio::time::sleep(30 * A_MINUTE).await;
    socket.send(Message::Text("still here".into())).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap(), Message::Text("still here".into()));
    drop(socket);
    is_ended(served).await;
    assert_eq!(began.elapsed(), 46 * A_MINUTE);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_does_not_begin_http2_is_closed_after_twice_the_limit() {
    let began = Instant::now();
    let (_browser, served) = serving_http2(CancellationToken::new());
    served.await.unwrap().unwrap();
    assert_eq!(began.elapsed(), 2 * HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_client_that_sends_part_of_a_head_is_told_to_go_away_and_closed() {
    const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
    const EMPTY_SETTINGS: &[u8] = &[0, 0, 0, 4, 0, 0, 0, 0, 0];
    const HEADERS_WITHOUT_END: &[u8] = &[0, 0, 1, 1, 1, 0, 0, 0, 1, 0x82];
    const GOAWAY: &[u8] = &[0, 0, 8, 7, 0, 0, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff, 0, 0, 0, 0];
    const PING: &[u8] =
        &[0, 0, 8, 6, 0, 0, 0, 0, 0, 0x0b, 0x7b, 0xa2, 0xf0, 0x8b, 0x9b, 0xfe, 0x54];

    let began = Instant::now();
    let (mut browser, _served) = serving_http2(CancellationToken::new());
    browser.write_all(&[PREFACE, EMPTY_SETTINGS, HEADERS_WITHOUT_END].concat()).await.unwrap();
    let mut heard = Vec::new();
    browser.read_to_end(&mut heard).await.unwrap();
    assert!(heard.ends_with(&[GOAWAY, PING].concat()), "{heard:?}");
    assert_eq!(began.elapsed(), 2 * HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_an_upload_that_stops_is_refused() {
    let began = Instant::now();
    let (mut browser, _served) = browsing_http2().await;
    let first = stream::iter([Ok::<_, std::io::Error>("first")]);
    let upload = Request::post("http://localhost/upload")
        .body(Body::from_stream(first.chain(stream::pending())))
        .unwrap();
    let refusal =
        "Failed to buffer the request body: data was not received within the designated timeout";
    let answered = answer(&mut browser, upload).await;
    assert_eq!(answered, (StatusCode::BAD_REQUEST, refusal.to_owned()));
    assert_eq!(began.elapsed(), BODY_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_an_upload_that_keeps_moving_may_take_longer_than_the_limit() {
    let (mut browser, _served) = browsing_http2().await;
    let pieces = stream::iter(["one ", "two ", "three"]).then(|piece| async move {
        tokio::time::sleep(BODY_TIMEOUT - A_SECOND).await;
        Ok::<_, std::io::Error>(piece)
    });
    let upload = Request::post("http://localhost/upload").body(Body::from_stream(pieces)).unwrap();
    let answered = answer(&mut browser, upload).await;
    assert_eq!(answered, (StatusCode::OK, "one two three".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn over_http2_a_websocket_may_be_silent_for_longer_than_the_limit() {
    let began = Instant::now();
    let (mut browser, served) = browsing_http2().await;
    let request = Request::builder().uri("http://localhost/echo");
    let mut socket = websocket_over_http2(&mut browser, request).await;
    tokio::time::sleep(2 * HEAD_TIMEOUT).await;
    socket.send(Message::Text("still here".into())).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap(), Message::Text("still here".into()));
    drop(socket);
    let _ = served.await.unwrap();
    assert_eq!(began.elapsed(), 3 * HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_stopping_closes_a_kept_connection_at_once() {
    let began = Instant::now();
    let stopping = CancellationToken::new();
    let (browser, served) = serving_http2(stopping.clone());
    let mut browser = browser_over_http2(browser).await;
    let answered = answer(&mut browser, get_of("/")).await;
    assert_eq!(answered, (StatusCode::OK, format!("{:?}", arrived())));
    stopping.cancel();
    let _ = served.await.unwrap();
    assert_eq!(began.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn over_http2_stopping_waits_for_a_request_in_flight() {
    let began = Instant::now();
    let stopping = CancellationToken::new();
    let (browser, served) = serving_http2(stopping.clone());
    let mut browser = browser_over_http2(browser).await;
    let stop = async {
        tokio::time::sleep(A_SECOND).await;
        stopping.cancel();
    };
    let (answered, ()) = tokio::join!(answer(&mut browser, get_of("/slow")), stop);
    assert_eq!(answered, (StatusCode::OK, "at last".to_owned()));
    let _ = served.await.unwrap();
    assert_eq!(began.elapsed(), 2 * HEAD_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn over_http2_stopping_waits_a_minute_for_a_browser_that_does_not_read_an_answer() {
    let began = Instant::now();
    let stopping = CancellationToken::new();
    let (mut browser, served) = browsing_with_a_small_window(stopping.clone()).await;
    let _unread = browser.send_request(get_of("/long")).await.unwrap();
    stopping.cancel();
    is_ended(served).await;
    assert_eq!(began.elapsed(), A_MINUTE);
}

#[test]
fn a_connection_is_shown_the_certificate_of_the_address_it_came_to() {
    let on = |addresses: &[(&str, &'static str)]| -> Vec<(SocketAddr, &'static str)> {
        addresses.iter().map(|(at, certificate)| (at.parse().unwrap(), *certificate)).collect()
    };
    let shown = |bindings: &[(SocketAddr, &'static str)], local: &str| {
        presented_at(bindings, local.parse().unwrap()).copied()
    };
    let bindings = on(&[
        ("[::]:443", "any"),
        ("192.0.2.1:443", "one"),
        ("127.0.0.1:0", "whatever port"),
        ("0.0.0.0:8443", "any IPv4"),
    ]);
    assert_eq!(shown(&bindings, "[2001:db8::1]:443"), Some("any"));
    assert_eq!(shown(&bindings, "[::ffff:192.0.2.2]:443"), Some("any"));
    assert_eq!(shown(&bindings, "192.0.2.1:443"), Some("one"));
    assert_eq!(shown(&bindings, "[::ffff:192.0.2.1]:443"), Some("one"));
    assert_eq!(shown(&bindings, "127.0.0.1:40123"), Some("whatever port"));
    assert_eq!(shown(&bindings, "192.0.2.1:8443"), Some("any IPv4"));
    assert_eq!(shown(&bindings, "[2001:db8::1]:8443"), None);
    assert_eq!(shown(&bindings, "192.0.2.1:80"), None);
}
