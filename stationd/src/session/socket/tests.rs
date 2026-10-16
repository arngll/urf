// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;
use std::time::Duration;

use super::*;
use crate::backlog::Limits;
use urf::chat::message::Topic as Room;
use urf::station::bus::{Attributes, Event, Kind, Member, Node, Topic, Up};
use urf::types::station;
use urf::types::time::Clock;

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);

#[tokio::test]
async fn a_bus_stream_speaks_as_its_sessions_caller() {
    let limits = Limits { limit: 64, cap: 1024, period: Duration::from_secs(60) };
    let bus = crate::bus::Bus::spawn(Clock::fixed(NOW), limits);
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let service = Bus { bus: bus.clone(), caller: station::Id::parse("KZ2X").unwrap() };
    let server = tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(v1::bus_server::BusServer::new(service))
            .serve_with_incoming(tokio_stream::StreamExt::chain(
                tokio_stream::once(Ok::<_, std::io::Error>(UnixStream::from_std(ours).unwrap())),
                tokio_stream::pending(),
            )),
    );
    let socket = urf::station::Socket::over(OwnedFd::from(theirs)).await.unwrap();
    let (speaker, mut listener) = socket.bus().attach().await.unwrap();
    let general = Topic::Chat(Room::default());
    let attributes = Attributes { name: "W1AW".into(), ..Attributes::default() };
    speaker
        .send(&Up::Join { topic: general.clone(), attributes: attributes.clone() })
        .await
        .unwrap();
    speaker
        .send(&Up::Say { topic: general.clone(), kind: Kind::Line, text: "hi".into(), to: None })
        .await
        .unwrap();
    let kz2x = Member { callsign: "KZ2X".into(), node: Node::Here, attributes };
    let joined = listener.next().await.unwrap().unwrap();
    assert_eq!(joined.event, Event::Joined { topic: general.clone(), members: vec![kz2x.clone()] });
    let said = listener.next().await.unwrap().unwrap();
    assert_eq!(
        (said.at, said.origin, said.sequence, said.event),
        (
            NOW,
            Node::Here,
            2,
            Event::Said {
                topic: general.clone(),
                from: kz2x,
                kind: Kind::Line,
                text: "hi".into(),
                to: None
            }
        )
    );

    server.abort();
}

#[tokio::test]
async fn a_reader_the_bus_cut_off_is_told_resource_exhausted() {
    use tokio_stream::StreamExt;
    let (writer, reader) =
        crate::backlog::backlog(Limits { limit: 1, cap: 1, period: Duration::from_secs(60) });
    let down = urf::station::bus::Down {
        at: NOW,
        origin: Node::Here,
        sequence: 1,
        event: Event::Joined { topic: Topic::Chat(Room::default()), members: Vec::new() },
    };
    assert!(writer.push(down).is_err());
    let mut stream = heard(reader);
    let Some(Err(status)) = stream.next().await else { panic!("an error") };
    assert_eq!(status.code(), tonic::Code::ResourceExhausted);
    drop(writer);
    assert!(stream.next().await.is_none());
}
