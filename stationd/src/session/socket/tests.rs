// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use stationd::table::Entry;
use tonic::Code;
use urf::chat::message::Topic as Room;
use urf::station::conference::{Attributes, Conference, Event, Kind, Member, Node, Topic};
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
async fn a_station_socket_joins_and_speaks_as_its_sessions_caller() {
    let publisher = chatd::hub::Publisher::bind("tcp://127.0.0.1:*").unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let config = chatd::chat::Config {
        node_id: station::Id::parse("N7LEM").unwrap(),
        alias: None,
        links: Vec::new(),
    };
    let chat =
        chatd::chat::spawn(config, None, publisher.clone(), Clock::fixed(NOW), cancel.clone());
    let conferencing = Conferencing {
        chat: Some(chat.clone()),
        convers: None,
        endpoint: publisher.endpoint().to_owned(),
    };
    let service = Conferences {
        conferencing,
        caller: station::Id::parse("KZ2X").unwrap(),
        seats: tokio::sync::Mutex::default(),
    };
    let socket = urf::test_util::station_socket(
        tonic::transport::Server::builder()
            .add_service(v1::conferences_server::ConferencesServer::new(service)),
    )
    .await;
    let mut conferences = socket.conferences();
    let mut heard = conferences.subscribe(Conference::Chat, "KZ2X").await.unwrap();
    let general = Topic::Chat(Room::default());
    let attributes = Attributes { name: "W1AW".into(), ..Attributes::default() };
    let (seat, members) = conferences.join(&general, &attributes).await.unwrap();
    let kz2x = Member { callsign: "KZ2X".into(), node: Node::Seat(seat), attributes };
    assert_eq!(members, std::slice::from_ref(&kz2x));
    let said = loop {
        conferences.say(&general, Kind::Line, "hi", None).await.unwrap();
        let heard = tokio::time::timeout(Duration::from_millis(50), heard.next()).await;
        if let Ok(Some(down)) = heard
            && matches!(down.event, Event::Said { .. })
        {
            break down;
        }
    };
    assert_eq!(
        (said.at, said.origin, said.event),
        (
            NOW,
            Node::Here,
            Event::Said {
                topic: general.clone(),
                from: kz2x,
                kind: Kind::Line,
                text: "hi".into(),
                to: None
            }
        )
    );
    cancel.cancel();
}
