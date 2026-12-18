// SPDX-License-Identifier: ISC

use super::*;
use crate::wire::status::refused;

#[test]
fn a_status_is_a_lost_connection_a_lost_registration_an_ended_object_or_a_refusal() {
    let cases = [
        (ErrorReason::NotRegistered, Fault::Unregistered),
        (ErrorReason::StaleInstance, Fault::Unregistered),
        (ErrorReason::UnknownDescriptor, Fault::Ended),
        (ErrorReason::Ended, Fault::Ended),
        (ErrorReason::Stopping, Fault::Lost),
        (ErrorReason::Malformed, Fault::Refused),
        (ErrorReason::InUse, Fault::Refused),
    ];
    for (reason, fault) in cases {
        assert_eq!(Fault::from(&refused(reason, "")), fault, "{reason:?}");
    }
    assert_eq!(Fault::from(&Status::unknown("transport error")), Fault::Lost);
    assert_eq!(Fault::from(&Status::unimplemented("")), Fault::Refused);
}

#[cfg(feature = "full")]
mod recording {
    use std::time::Duration;

    use bytes::Bytes;
    use packet_api::v1;

    use crate::packet::double::{Double, serve_at};
    use crate::packet::{Arrival, Handle};
    use crate::types::port;
    use crate::types::station::testing::id;
    use crate::wire::Via;
    use crate::wire::ax25;
    use crate::wire::calls::{Ax25, Bind};

    async fn client(double: Double) -> Handle {
        let address = serve_at(double).await;
        Handle::register(crate::dial::dial(&address).await.unwrap()).await.unwrap()
    }

    fn bind(call: &str) -> Bind<Ax25> {
        Bind { name: ax25::Name::new(id(call).into(), vec![]), backlog: None, answer_time: None }
    }

    #[tokio::test]
    async fn a_bind_is_recorded_and_answered() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        client.bind::<Ax25>(bind("KZ2X-7")).await.unwrap();
        let binds = recorder.binds();
        assert_eq!(binds.len(), 1);
        let Some(v1::bind_request::Protocol::Ax25(asked)) = &binds[0].protocol else {
            panic!("an AX.25 bind");
        };
        assert_eq!(asked.clone(), bind("KZ2X-7").into());
    }

    #[tokio::test]
    async fn a_bind_at_an_address_told_in_use_is_refused_with_in_use_and_others_are_not() {
        let (double, recorder) = Double::recording();
        recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
        let client = client(double).await;
        let refused = client.bind::<Ax25>(bind("KZ2X-7")).await.err().expect("refused");
        assert!(refused.to_string().contains("in use"), "{refused}");
        client.bind::<Ax25>(bind("KZ2X-8")).await.unwrap();
    }

    fn received() -> ax25::Received {
        ax25::Received {
            port: port::Name::parse("vhf").unwrap(),
            at: jiff::Timestamp::UNIX_EPOCH,
            source: id("W1AW"),
            destination: id("KZ2X-7"),
            via: vec![],
            pid: 0xCC,
            command: true,
            poll: false,
            info: Bytes::from_static(b"ip"),
            reception: None,
        }
    }

    #[tokio::test]
    async fn a_packet_fed_to_a_listen_stream_arrives_at_the_endpoint() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let mut endpoint = client.bind::<Ax25>(bind("KZ2X-7")).await.unwrap();
        let received = ax25::Received {
            port: port::Name::parse("vhf").unwrap(),
            at: jiff::Timestamp::UNIX_EPOCH,
            source: id("W1AW"),
            destination: id("KZ2X-7"),
            via: vec![],
            pid: 0xCC,
            command: true,
            poll: false,
            info: Bytes::from_static(b"ip"),
            reception: None,
        };
        recorder.hears(0, received.clone());
        let arrived = tokio::time::timeout(Duration::from_secs(5), endpoint.next()).await.unwrap();
        assert!(matches!(arrived, Some(Arrival::Packet(packet)) if packet == received));
    }

    #[tokio::test]
    async fn a_send_pkt_is_recorded_byte_for_byte() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let sent = ax25::Send {
            port: port::Name::parse("vhf").unwrap(),
            source: id("KZ2X-7"),
            destination: id("QST"),
            via: Via::DIRECT,
            pid: ax25::ClientPid::TEXT,
            info: Bytes::from_static(b"hello"),
            mode: None,
        };
        client.send(sent.clone()).await.unwrap();
        let recorded = recorder.sent();
        assert_eq!(
            recorded,
            vec![v1::SendPktRequest {
                packet: Some(v1::send_pkt_request::Packet::Ax25(sent.into()))
            }]
        );
    }

    #[tokio::test]
    async fn an_endpoint_is_unbound_while_its_registration_is_lost_and_bound_once_bound_again() {
        let (double, recorder) = Double::recording();
        let client = client(double).await;
        let mut endpoint = client.bind::<Ax25>(bind("KZ2X-7")).await.unwrap();
        let mut bound = endpoint.bound();
        assert!(*bound.borrow());
        recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
        recorder.end_registration();
        let wait = Duration::from_secs(5);
        tokio::time::timeout(wait, bound.wait_for(|bound| !*bound)).await.unwrap().unwrap();
        recorder.refuse_binds_at(vec![]);
        tokio::time::timeout(wait, bound.wait_for(|bound| *bound)).await.unwrap().unwrap();
        recorder.hears(0, received());
        let arrived = tokio::time::timeout(wait, endpoint.next()).await.unwrap();
        assert!(matches!(arrived, Some(Arrival::Packet(packet)) if packet == received()));
    }
}

#[cfg(feature = "full")]
#[tokio::test]
async fn a_client_attaches_to_a_packetd_that_starts_after_it() {
    use std::time::Duration;

    use crate::packet::Handle;
    use crate::packet::double::{Double, serve_on};
    use crate::types::port;

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = reserved.local_addr().unwrap();
    drop(reserved);
    let attaching = tokio::spawn(Handle::attach(crate::dial::dial_lazy(&at.into())));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!attaching.is_finished());
    serve_on(Double::default(), tokio::net::TcpListener::bind(at).await.unwrap());
    let client = tokio::time::timeout(Duration::from_secs(10), attaching).await.unwrap().unwrap();
    let ports = client.ports().await.unwrap().into_iter().map(|port| port.name);
    assert_eq!(ports.collect::<Vec<_>>(), [port::Name::parse("vhf").unwrap(), port::Name::local()]);
}
