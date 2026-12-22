// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use station_api::v1;
use tokio::sync::{broadcast, mpsc};
use tonic::Code;

use super::{Call, Calls, Refused};
use crate::session::Caller;
use urf::packet::double::{Double, Recorder, serve_at};
use urf::packetd::{Dial, NotConnected, Protocol as Packetd, ProtocolError, Scripted};
use urf::transport::Endpoint;
use urf::transport::Protocol;
use urf::types::station;
use urf::wire::calls::Cause;
use urf::wire::link::{Link, Medium};
use urf::wire::station::Routes;
use urf::wire::{Via, ax25};

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn caller(text: &str, protocol: Protocol, may_transmit: bool) -> Caller {
    Caller { id: id(text), protocol, authenticated: true, may_transmit, remote: None, port: None }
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
    let call = Call { calls: Calls::new(Some(Arc::new(packetd)), own), caller, placed: None };
    let socket = urf::test_util::station_socket(
        tonic::transport::Server::builder().add_service(v1::call_server::CallServer::new(call)),
    )
    .await;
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
    let answered = first(urf::test_util::Double::answering(calls).protocol(), caller).await;
    let endpoint = placed.try_recv().ok().map(|(endpoint, _)| endpoint);
    (answered, endpoint)
}

fn unestablished(why: ProtocolError) -> Packetd {
    let dial: Dial = Box::new(move |_| {
        let why = why.clone();
        Box::pin(async move { Err(why) })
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

fn refused(calls: &Calls, caller: &Caller) -> Refused {
    match calls.permitted(caller) {
        Err(refused) => refused,
        Ok(placing) => panic!("{} was permitted as {}", caller.id, placing.src()),
    }
}

#[tokio::test]
async fn calls_permit_a_proved_caller_from_its_flipped_ssid_and_refuse_the_rest_before_packetd_hears()
 {
    let (placed, _answered) = mpsc::channel(1);
    let own = BTreeSet::from([id("N7LEM"), id("N7LEM-1")]);
    let packetd = Arc::new(urf::test_util::Double::answering(placed).protocol());
    let calls = Calls::new(Some(packetd), own.clone());
    assert_eq!(
        calls.permitted(&caller("KZ2X-7", Protocol::Http, true)).unwrap().src(),
        id("KZ2X-8")
    );
    assert_eq!(
        refused(&calls, &caller("N7LEM-14", Protocol::Telnet, true)),
        Refused::OwnCallsign(id("N7LEM-1"))
    );
    assert_eq!(
        refused(&calls, &caller("KZ2X", Protocol::Telnet, false)),
        Refused::NotProved(id("KZ2X"))
    );
    assert_eq!(
        refused(&Calls::new(None, own), &caller("KZ2X-7", Protocol::Http, true)),
        Refused::NoPacketd
    );
}

#[tokio::test]
async fn every_caller_calls_from_its_callsign_with_the_ssid_flipped() {
    for (protocol, user, src) in [
        (Protocol::Ax25, "KZ2X-7", "KZ2X-8"),
        (Protocol::Netrom, "KZ2X-1", "KZ2X-14"),
        (Protocol::Rose, "KZ2X-15", "KZ2X"),
        (Protocol::Telnet, "KZ2X", "KZ2X-15"),
        (Protocol::Ssh, "VK2DOT-3", "VK2DOT-12"),
        (Protocol::Http, "N7LEM", "N7LEM-15"),
    ] {
        let (answered, placed) = place(caller(user, protocol, true)).await;
        assert_eq!(answered.unwrap(), connected(src), "{user} by {protocol}");
        assert_eq!(placed, Some(to_w1aw(src)), "{user} by {protocol}");
    }
}

#[tokio::test]
async fn a_caller_whose_source_is_the_stations_own_callsign_or_unproved_is_refused() {
    for refused in
        [caller("N7LEM-14", Protocol::Telnet, true), caller("KZ2X", Protocol::Telnet, false)]
    {
        let (answered, placed) = place(refused).await;
        assert_eq!(answered.unwrap_err().code(), Code::PermissionDenied);
        assert_eq!(placed, None);
    }
}

fn seated(caller: &str, pid: u32) -> stationd::table::Entry {
    stationd::table::Entry {
        caller: id(caller),
        protocol: Protocol::Netrom,
        service: "NODE".to_owned(),
        pid,
        since: jiff::Timestamp::constant(1_760_000_000, 0),
        remote: None,
        port: None,
        tell: None,
    }
}

#[tokio::test]
async fn a_program_calls_through_its_station_socket_and_bytes_cross_both_ways() {
    let (calls, mut placed) = mpsc::channel(1);
    let packetd = urf::test_util::Double::answering(calls).protocol();
    let table = stationd::table::Table::spawn();
    let seat = table.enter(seated("KZ2X-7", 4242)).await.unwrap();
    let call = Call {
        calls: Calls::new(Some(Arc::new(packetd)), BTreeSet::new()),
        caller: caller("KZ2X-7", Protocol::Netrom, true),
        placed: Some((table.clone(), seat.number())),
    };
    let socket = urf::test_util::station_socket(
        tonic::transport::Server::builder().add_service(v1::call_server::CallServer::new(call)),
    )
    .await;
    let endpoint = Endpoint::Netrom { dst: id("VK2DOT"), user: id("KZ2X-7") };
    let mut established = socket.calls().connect(endpoint).await.unwrap().established;
    let (reached, mut far) = placed.recv().await.unwrap();
    assert_eq!(reached, Endpoint::Netrom { dst: id("VK2DOT"), user: id("KZ2X-8") });
    established.circuit.send(bytes::Bytes::from_static(b"hello\r")).await.unwrap();
    assert_eq!(
        far.recv().await,
        Ok(urf::types::circuit::Received::Data(bytes::Bytes::from_static(b"hello\r")))
    );
    far.send(bytes::Bytes::from_static(b"VK2DOT> ")).await.unwrap();
    assert_eq!(
        established.circuit.recv().await,
        Ok(urf::types::circuit::Received::Data(bytes::Bytes::from_static(b"VK2DOT> ")))
    );
    assert_eq!(
        table.list().await[0].placed,
        Some(urf::station::sessions::Placed {
            protocol: Protocol::Netrom,
            called: urf::transport::Address::Station(id("VK2DOT")),
            port: None,
        }),
        "the call is listed on the session that placed it"
    );
    far.disconnect();
    assert!(matches!(
        established.circuit.recv().await,
        Ok(urf::types::circuit::Received::Closed(_))
    ));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(table.list().await[0].placed, None, "and leaves it when the call ends");
}

fn w1aw_on_vhf() -> ax25::Established {
    let port = urf::types::port::Name::parse("vhf").unwrap();
    ax25::Established {
        remote: id("W1AW"),
        local: id("KZ2X-8"),
        via: Via::DIRECT,
        effective: ax25::Effective {
            version: Some(ax25::Version::V2_0),
            modulus: None,
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xF0,
            compression: false,
        },
        largest_packet: 256,
        link: Link { port, medium: Medium::Wire, bit_rate: 1200, largest_frame: 256 },
    }
}

async fn attached(double: Double, recorder: &Recorder) -> Packetd {
    recorder.routes_as(Routes::default());
    recorder.neighbors_as(Vec::new());
    let address = serve_at(double).await;
    let packetd = Packetd::attach(&address, None, None, broadcast::channel(4).0);
    let attached = async {
        while packetd.routes().await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), attached).await.unwrap();
    packetd
}

#[tokio::test]
async fn a_call_the_far_end_ends_with_dm_when_all_we_sent_is_acknowledged_ends_as_disconnected() {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(Some(w1aw_on_vhf()));
    let packetd = Arc::new(attached(double, &recorder).await);
    let call = Call {
        calls: Calls::new(Some(packetd), BTreeSet::new()),
        caller: caller("KZ2X-7", Protocol::Ax25, true),
        placed: None,
    };
    let socket = urf::test_util::station_socket(
        tonic::transport::Server::builder().add_service(v1::call_server::CallServer::new(call)),
    )
    .await;
    let mut client = v1::call_client::CallClient::new(socket.channel());
    let (up, rx) = mpsc::channel(4);
    up.send(w1aw()).await.unwrap();
    let up = tokio_stream::wrappers::ReceiverStream::new(rx);
    let mut down = client.connect(up).await.unwrap().into_inner();
    assert_eq!(down.message().await.unwrap(), Some(connected("KZ2X-8")));
    recorder.ends_ax25(0, Cause::Protocol(ax25::Ended::DmAllAcknowledged));
    let ended = v1::Ended { reason: v1::ended::Reason::Disconnected.into() };
    assert_eq!(
        down.message().await.unwrap(),
        Some(v1::CallDown { message: Some(v1::call_down::Message::Ended(ended)) })
    );
}

#[tokio::test]
async fn a_call_packetd_does_not_establish_ends_with_the_reason_station_v1_has_for_it() {
    use v1::ended::Reason;
    let cases = [
        (ProtocolError::NotConnected(NotConnected::Refused), Reason::Busy),
        (ProtocolError::NotConnected(NotConnected::TimedOut), Reason::NoAnswer),
        (ProtocolError::NotConnected(NotConnected::NoRoute), Reason::NoRoute),
        (ProtocolError::NotConnected(NotConnected::Failed("frame reject".into())), Reason::Failed),
        (ProtocolError::Failed("packetd is out of reach".into()), Reason::Failed),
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
