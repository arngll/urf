// SPDX-License-Identifier: ISC

use internet_utils::handler::Protocol;
use internet_utils::handler::testing::{Program, Station};
use urf::station::lookup::Service;
use urf::types::message::Type;
use urf::types::message::testing::{NOW, new_message};
use urf::types::station::testing::who;

const STANZA: &str = "pop3 {\n    address \"tcp\" \"127.0.0.1\" 110\n}\n";

async fn pop3(station: &Station) -> Program {
    station.starts(env!("CARGO_BIN_EXE_pop3"), Protocol::Pop3, STANZA).await
}

#[tokio::test]
async fn pop3_reads_a_users_message() {
    let station = Station::running();
    station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let new = new_message(Type::Personal, "N7LEM", "K1ABC", "Test", NOW);
    station.messagesd.messages.create_message(new, "hello").unwrap();
    let mut pop3 = pop3(&station).await;
    pop3.is_told("USER K1ABC\r\nPASS hunter2\r\nRETR 1\r\nQUIT\r\n").await;
    assert_eq!(
        pop3.rest().await,
        "+OK N7LEM ubb POP3 server ready\r\n\
         +OK User K1ABC accepted\r\n\
         +OK Maildrop has 1 messages (126 octets)\r\n\
         +OK 126 octets\r\n\
         From: <n7lem@n7lem>\r\n\
         To: <k1abc@n7lem>\r\n\
         Subject: Test\r\n\
         Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
         Message-ID: <1@n7lem>\r\n\
         \r\n\
         hello\r\n\
         .\r\n\
         +OK Goodbye\r\n"
    );
    assert!(pop3.ended().await.success());
}

#[tokio::test]
async fn pop3_turns_a_client_away_with_an_error_while_a_service_is_away() {
    for service in [Service::Userd, Service::Messagesd] {
        let station = Station::running().away(service);
        let mut pop3 = pop3(&station).await;
        assert_eq!(pop3.rest().await, "-ERR [SYS/TEMP] Service not available\r\n");
        assert!(pop3.ended().await.success());
    }
}
