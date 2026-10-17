// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use crate::backlog::Limits;
use stationd::table::Entry;
use tonic::Code;
use urf::chat::message::Topic as Room;
use urf::station::bus::{Attributes, Event, Kind, Member, Node, Topic, Up};
use urf::types::station;
use urf::types::time::Clock;

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);

struct Heard(std::sync::Mutex<Vec<String>>);

#[async_trait::async_trait]
impl stationd::table::Tell for Heard {
    async fn tell(&self, text: &str) -> bool {
        self.0.lock().unwrap().push(text.to_owned());
        true
    }
}

fn seated(caller: &str, tell: Option<std::sync::Arc<dyn stationd::table::Tell>>) -> Entry {
    Entry {
        caller: station::Id::parse(caller).unwrap(),
        protocol: urf::transport::Protocol::Telnet,
        service: "NODE".to_owned(),
        pid: 4242,
        since: NOW,
        remote: None,
        port: None,
        tell,
    }
}

async fn sessions_of(table: &Table, number: u64, sysop: bool) -> urf::station::sessions::Sessions {
    let service = Sessions { table: table.clone(), number: Some(number), sysop };
    urf::test_util::station_socket(
        tonic::transport::Server::builder()
            .add_service(v1::sessions_server::SessionsServer::new(service)),
    )
    .await
    .sessions()
}

#[tokio::test]
async fn a_session_says_what_it_is_doing_and_a_sysop_tells_another_session_something() {
    let table = Table::spawn();
    let heard = std::sync::Arc::new(Heard(std::sync::Mutex::new(Vec::new())));
    let sysop = table.enter(seated("KZ2X", None)).await.unwrap();
    let user = table.enter(seated("W1AW", Some(heard.clone()))).await.unwrap();
    let sessions = sessions_of(&table, sysop.number(), true).await;

    sessions.doing("BBS").await.unwrap();
    let listed = sessions.list().await.unwrap();
    assert_eq!(
        listed.iter().map(|s| (s.number, s.doing.as_deref())).collect::<Vec<_>>(),
        [(sysop.number(), Some("BBS")), (user.number(), None)]
    );

    sessions.tell(user.number(), "\n*** KZ2X: hello\n").await.unwrap();
    assert_eq!(heard.0.lock().unwrap().as_slice(), ["\n*** KZ2X: hello\n"]);
    let code = |e: urf::station::Error| match e {
        urf::station::Error::Status(status) => status.code(),
        other => panic!("{other}"),
    };
    assert_eq!(
        code(sessions.tell(sysop.number(), "hi").await.unwrap_err()),
        Code::FailedPrecondition
    );
    assert_eq!(code(sessions.tell(99, "hi").await.unwrap_err()), Code::NotFound);

    let users = sessions_of(&table, user.number(), false).await;
    assert_eq!(code(users.tell(sysop.number(), "hi").await.unwrap_err()), Code::PermissionDenied);
}

#[tokio::test]
async fn a_bus_stream_speaks_as_its_sessions_caller() {
    let limits = Limits { limit: 64, cap: 1024, period: Duration::from_secs(60) };
    let bus = crate::bus::Bus::spawn(Clock::fixed(NOW), limits);
    let service = Bus { bus: bus.clone(), caller: station::Id::parse("KZ2X").unwrap() };
    let socket = urf::test_util::station_socket(
        tonic::transport::Server::builder().add_service(v1::bus_server::BusServer::new(service)),
    )
    .await;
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
