// SPDX-License-Identifier: ISC

use internet_utils::handler::Protocol;
use internet_utils::handler::testing::{Program, Station};
use urf::station::lookup::Service;
use urf::types::message::Type;
use urf::types::message::testing::{NOW, new_message};
use urf::types::station::testing::who;

const STANZA: &str = "imap {\n    address \"tcp\" \"127.0.0.1\" 143\n}\n";

async fn imap(station: &Station) -> Program {
    station.starts(env!("CARGO_BIN_EXE_imap"), Protocol::Imap, STANZA).await
}

#[tokio::test]
async fn imap_reads_a_users_message() {
    let station = Station::running();
    station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let new = new_message(Type::Personal, "N7LEM", "K1ABC", "Test", NOW);
    station.messagesd.messages.create_message(new, "hello").unwrap();
    let mut imap = imap(&station).await;
    assert_eq!(imap.says("\r\n").await, "* OK N7LEM IMAP4rev1 ready\r\n");
    imap.is_told("a LOGIN K1ABC hunter2\r\n").await;
    assert_eq!(imap.says("\r\n").await, "a OK LOGIN completed\r\n");
    imap.is_told("b EXAMINE INBOX\r\n").await;
    let examined = imap.says("b OK [READ-ONLY] EXAMINE completed\r\n").await;
    assert!(examined.starts_with("* 1 EXISTS\r\n* 0 RECENT\r\n"), "{examined}");
    imap.is_told("c FETCH 1 BODY.PEEK[TEXT]\r\n").await;
    assert_eq!(
        imap.says("c OK FETCH completed\r\n").await,
        "* 1 FETCH (BODY[TEXT] {5}\r\nhello)\r\nc OK FETCH completed\r\n"
    );
    imap.is_told("d LOGOUT\r\n").await;
    assert_eq!(imap.rest().await, "* BYE Server logging out\r\nd OK LOGOUT completed\r\n");
    assert!(imap.ended().await.success());
}

#[tokio::test]
async fn imap_turns_a_client_away_with_bye_while_a_service_is_away() {
    for service in [Service::Userd, Service::Messagesd] {
        let station = Station::running().away(service);
        let mut imap = imap(&station).await;
        assert_eq!(imap.rest().await, "* BYE Service not available\r\n");
        assert!(imap.ended().await.success());
    }
}
