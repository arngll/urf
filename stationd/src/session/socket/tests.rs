// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use chatd_client::chat::Topic as Room;
use chatd_client::conference::{Attributes, Conference, Event, Kind, Member, Node, Topic};
use urf::types::station;
use urf::types::time::Clock;

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);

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
    let mut conferences = chatd_client::conference::Conferences::over(socket.channel());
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
