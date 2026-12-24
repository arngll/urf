// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use super::serve;
use crate::supervisor::Passer;
use internet_utils::serve::Binding;
use internet_utils::tls::{TlsState, generate_self_signed};
use urf::handover::Record;
use urf::service::passing::{self, Passed};

const WITHIN: Duration = Duration::from_secs(5);

fn binding(tls: Option<TlsState>) -> Binding {
    let addr = "127.0.0.1:0".parse().unwrap();
    Binding { addr, cancel: CancellationToken::new(), closing: CancellationToken::new(), tls }
}

async fn listening(tls: Option<TlsState>, webd: Passer) -> SocketAddr {
    serve(binding(tls), webd).await.unwrap().local
}

async fn number_passed(tls: Option<TlsState>) -> u64 {
    let (passer, taken) = passing::pair().unwrap();
    let mut passed = Passed::over(taken).unwrap();
    let at = listening(tls, passer.into()).await;
    let mut browser = TcpStream::connect(at).await.unwrap();
    browser.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();

    let next = tokio::time::timeout(WITHIN, passed.next()).await.expect("a connection in time");
    let Record { number, connection } = next.unwrap();
    let connection = std::net::TcpStream::from(connection);
    assert_eq!(connection.local_addr().unwrap(), at);
    assert_eq!(connection.peer_addr().unwrap(), browser.local_addr().unwrap());

    let mut connection = TcpStream::from_std(connection).unwrap();
    let mut heard = [0; 16];
    connection.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"GET / HTTP/1.1\r\n");
    number
}

#[tokio::test]
async fn a_connection_to_an_http_listener_is_passed_unread_with_the_number_1() {
    assert_eq!(number_passed(None).await, 1);
}

#[tokio::test]
async fn a_connection_to_a_tls_listener_is_passed_unread_with_the_number_2() {
    let tls = generate_self_signed("N7LEM").unwrap();
    assert_eq!(number_passed(Some(tls)).await, 2);
}

#[tokio::test]
async fn a_connection_that_cannot_be_passed_is_closed() {
    let at = listening(None, Passer::default()).await;
    let mut browser = TcpStream::connect(at).await.unwrap();
    let mut heard = Vec::new();
    tokio::time::timeout(WITHIN, browser.read_to_end(&mut heard)).await.unwrap().unwrap();
    assert_eq!(heard, b"");
}

#[tokio::test]
async fn no_connection_is_taken_once_the_station_takes_no_more_callers_and_a_passed_one_goes_on() {
    let (passer, taken) = passing::pair().unwrap();
    let mut passed = Passed::over(taken).unwrap();
    let binding = binding(None);
    let arriving = binding.cancel.clone();
    let serving = serve(binding, passer.into()).await.unwrap();
    let mut browser = TcpStream::connect(serving.local).await.unwrap();
    let next = tokio::time::timeout(WITHIN, passed.next()).await.expect("a connection in time");
    let connection = std::net::TcpStream::from(next.unwrap().connection);

    arriving.cancel();
    tokio::time::timeout(WITHIN, serving.task).await.expect("the listener closes").unwrap();

    let refused = TcpStream::connect(serving.local).await.unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
    let mut connection = TcpStream::from_std(connection).unwrap();
    browser.write_all(b"GET").await.unwrap();
    let mut heard = [0; 3];
    connection.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"GET");
}
