// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::sync::Arc;

use station_api::v1;
use tokio::sync::mpsc;
use tonic::Code;

use super::{Call, Calls};
use crate::session::Caller;
use urf::packet::{
    Closed, ConnectFailed, Dial, Local, NotEstablished, Protocol as Packetd, ProtocolError,
    Scripted, failed,
};
use urf::station::Protocol;
use urf::transport::Endpoint;
use urf::types::station;

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn caller(text: &str, protocol: Protocol, may_transmit: bool) -> Caller {
    Caller { id: id(text), protocol, authenticated: true, may_transmit }
}

fn w1aw() -> v1::CallUp {
    v1::CallUp {
        message: Some(v1::call_up::Message::Endpoint(v1::Endpoint {
            endpoint: Some(v1::endpoint::Endpoint::Ax25(v1::Ax25 {
                port: "vhf".into(),
                destination: Some(v1::Address { callsign: "W1AW".into(), ssid: 0 }),
                via: Vec::new(),
            })),
        })),
    }
}

async fn first(packetd: Packetd, caller: Caller) -> Result<v1::CallDown, tonic::Status> {
    let own = BTreeSet::from([id("N7LEM"), id("N7LEM-1")]);
    let call = Call { calls: Calls::new(Some(Arc::new(packetd)), own), caller };
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let ours = tokio::net::UnixStream::from_std(ours).unwrap();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(v1::call_server::CallServer::new(call))
            .serve_with_incoming(tokio_stream::StreamExt::chain(
                tokio_stream::once(Ok::<_, std::io::Error>(ours)),
                tokio_stream::pending(),
            )),
    );
    let socket = urf::station::Socket::over(theirs.into()).await.unwrap();
    let mut client = v1::call_client::CallClient::new(socket.channel());
    let (up, rx) = mpsc::channel(4);
    up.send(w1aw()).await.unwrap();
    match client.connect(tokio_stream::wrappers::ReceiverStream::new(rx)).await {
        Ok(response) => {
            let mut down = response.into_inner();
            down.message().await.map(|first| first.expect("a first message"))
        }
        Err(status) => Err(status),
    }
}

async fn place(caller: Caller) -> (Result<v1::CallDown, tonic::Status>, Option<Endpoint>) {
    let (calls, mut placed) = mpsc::channel(1);
    let answered = first(Packetd::double(Scripted::answering(calls)), caller).await;
    let endpoint = placed.try_recv().ok().map(|(endpoint, _)| endpoint);
    (answered, endpoint)
}

fn unestablished(why: NotEstablished) -> Packetd {
    let dial: Dial = Box::new(move |_| {
        let why = why.clone();
        Box::pin(async move { Err(ProtocolError::NotEstablished(why)) })
    });
    Packetd::double(Scripted { dial: Some(dial), ..Scripted::default() })
}

fn connected(source: &str) -> v1::CallDown {
    let (callsign, ssid) =
        source.split_once('-').map_or((source, 0), |(c, s)| (c, s.parse().unwrap()));
    v1::CallDown {
        message: Some(v1::call_down::Message::Connected(v1::Connected {
            source: Some(v1::Address { callsign: callsign.into(), ssid }),
        })),
    }
}

fn to_w1aw(src: &str) -> Endpoint {
    Endpoint::Ax25 {
        port: Some(urf::types::port::Name::parse("vhf").unwrap()),
        dst: id("W1AW"),
        via: Vec::new(),
        src: id(src),
    }
}

#[tokio::test]
async fn a_caller_over_the_air_calls_from_its_callsign_with_the_ssid_flipped() {
    let (answered, placed) = place(caller("KZ2X-7", Protocol::Ax25, true)).await;
    assert_eq!(answered.unwrap(), connected("KZ2X-8"));
    assert_eq!(placed, Some(to_w1aw("KZ2X-8")));
}

#[tokio::test]
async fn a_telnet_or_ssh_caller_calls_from_the_callsign_it_logged_in_as() {
    for (protocol, user) in [(Protocol::Telnet, "KZ2X"), (Protocol::Ssh, "VK2DOT")] {
        let (answered, placed) = place(caller(user, protocol, true)).await;
        assert_eq!(answered.unwrap(), connected(user), "{protocol}");
        assert_eq!(placed, Some(to_w1aw(user)), "{protocol}");
    }
}

#[tokio::test]
async fn a_caller_logged_in_as_the_station_or_unproved_is_refused() {
    for refused in
        [caller("N7LEM", Protocol::Telnet, true), caller("KZ2X", Protocol::Telnet, false)]
    {
        let (answered, placed) = place(refused).await;
        assert_eq!(answered.unwrap_err().code(), Code::PermissionDenied);
        assert_eq!(placed, None);
    }
}

#[tokio::test]
async fn a_program_calls_through_its_station_socket_and_bytes_cross_both_ways() {
    let (calls, mut placed) = mpsc::channel(1);
    let packetd = Packetd::double(Scripted::answering(calls));
    let call = Call {
        calls: Calls::new(Some(Arc::new(packetd)), BTreeSet::new()),
        caller: caller("KZ2X-7", Protocol::NetRom, true),
    };
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let ours = tokio::net::UnixStream::from_std(ours).unwrap();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(v1::call_server::CallServer::new(call))
            .serve_with_incoming(tokio_stream::StreamExt::chain(
                tokio_stream::once(Ok::<_, std::io::Error>(ours)),
                tokio_stream::pending(),
            )),
    );
    let socket = urf::station::Socket::over(theirs.into()).await.unwrap();
    let endpoint = Endpoint::Netrom { dst: id("VK2DOT"), user: id("KZ2X-7") };
    let packetd = Packetd::none().calling_through(socket.calls());
    let mut established = packetd.connect(endpoint).await.unwrap();
    let (reached, mut far) = placed.recv().await.unwrap();
    assert_eq!(reached, Endpoint::Netrom { dst: id("VK2DOT"), user: id("KZ2X-8") });
    established.circuit.send(bytes::Bytes::from_static(b"hello\r")).await.unwrap();
    assert_eq!(
        far.recv().await,
        Ok(urf::circuit::Received::Data(bytes::Bytes::from_static(b"hello\r")))
    );
    far.send(bytes::Bytes::from_static(b"VK2DOT> ")).await.unwrap();
    assert_eq!(
        established.circuit.recv().await,
        Ok(urf::circuit::Received::Data(bytes::Bytes::from_static(b"VK2DOT> ")))
    );
    far.disconnect();
    assert!(matches!(established.circuit.recv().await, Ok(urf::circuit::Received::Closed(_))));
}

#[tokio::test]
async fn a_call_packetd_does_not_establish_ends_with_the_reason_station_v1_has_for_it() {
    use v1::ended::Reason;
    let cases = [
        (NotEstablished::Failed(ConnectFailed::Ax25(failed::Ax25::Refused)), Reason::Busy),
        (NotEstablished::Failed(ConnectFailed::Netrom(failed::Netrom::Refused)), Reason::Busy),
        (NotEstablished::Failed(ConnectFailed::Ax25(failed::Ax25::TimedOut)), Reason::NoAnswer),
        (NotEstablished::Failed(ConnectFailed::Netrom(failed::Netrom::TimedOut)), Reason::NoAnswer),
        (NotEstablished::Failed(ConnectFailed::Local(Local::NoRoute)), Reason::NoRoute),
        (NotEstablished::Failed(ConnectFailed::Ax25(failed::Ax25::FrameReject)), Reason::Failed),
        (NotEstablished::Closed(Closed::Disconnected), Reason::Failed),
    ];
    for (why, reason) in cases {
        let answered = first(unestablished(why.clone()), caller("KZ2X-7", Protocol::Ax25, true));
        assert_eq!(
            answered.await.unwrap(),
            v1::CallDown {
                message: Some(v1::call_down::Message::Ended(v1::Ended { reason: reason.into() })),
            },
            "{why}"
        );
    }
}
