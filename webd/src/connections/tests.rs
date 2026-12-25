// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::time::Duration;

use axum::serve::Listener;
use rustix::net::sockopt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::either::Either;
use tokio_util::sync::CancellationToken;

use super::{Arrived, Certificates, Connections, presented_at};
use crate::HttpState;
use internet_utils::tls::generate_self_signed;
use internet_utils::tls::testing::trust_anything;
use urf::service::passing::{self, Passed, Passer};

const WITHIN: Duration = Duration::from_secs(20);
const HTTP: u64 = 1;
const HTTPS: u64 = 2;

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
    let (stationd, connections) = passing(most).await;
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let state = HttpState {
        packetd: std::sync::Arc::new(urf::packetd::Protocol::none()),
        ..crate::test_util::state_for(&ts)
    };
    tokio::spawn(async move {
        let _ts = ts;
        crate::serve(state, connections, CancellationToken::new()).await
    });
    stationd
}

async fn index(mut browser: impl AsyncRead + AsyncWrite + Unpin) -> String {
    let request = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    browser.write_all(request).await.unwrap();
    let mut heard = Vec::new();
    let read = tokio::time::timeout(WITHIN, browser.read_to_end(&mut heard)).await;
    read.expect("the page in time").unwrap();
    String::from_utf8(heard).unwrap()
}

fn assert_is_the_index(answer: &str) {
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    let body = "<h1>N7LEM</h1><p>webd 0.1.0</p><table><tr><td>Sessions</td><td>0</td></tr>\
                <tr><td>packetd</td><td>not attached</td></tr></table></body></html>";
    assert!(answer.ends_with(body), "{answer}");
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
            let _ = browser.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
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
