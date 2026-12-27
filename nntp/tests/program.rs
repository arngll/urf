// SPDX-License-Identifier: ISC

use internet_utils::handler::Protocol;
use messagesd_client::message::{Requester, Scope};
use testkit::stationd::{Program, Station};
use urf::station::testing::who;
use urf::stationd::lookup::Service;
use urf_mail::message::testing::{NOW, new_message};
use urf_mail::message::{Id, Selection, Type};

const STANZA: &str = "nntp {\n    address \"tcp\" \"127.0.0.1\" 119\n}\n";

async fn nntp(station: &Station) -> Program {
    station.starts(env!("CARGO_BIN_EXE_nntp"), Protocol::Nntp, STANZA).await
}

#[tokio::test]
async fn nntp_reads_a_bulletin_and_posts_one() {
    let station = Station::running();
    station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let messages = &station.messagesd.messages;
    let new = new_message(Type::Bulletin, "N7LEM", "WX", "Forecast", NOW);
    station.store.messages.create_message(new, "Sunny").unwrap();
    let mut nntp = nntp(&station).await;
    nntp.is_told("GROUP bbs.wx\r\nBODY 1\r\n").await;
    nntp.is_told("AUTHINFO USER K1ABC\r\nAUTHINFO PASS hunter2\r\nPOST\r\n").await;
    nntp.is_told("Newsgroups: bbs.wx\r\nSubject: Storm\r\n\r\nWindy\r\n.\r\nQUIT\r\n").await;
    assert_eq!(
        nntp.rest().await,
        "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
         211 1 1 1 bbs.wx\r\n\
         222 1 <1@n7lem> article\r\n\
         Sunny\r\n\
         .\r\n\
         381 Password required\r\n\
         281 Authentication accepted\r\n\
         340 Send article to be posted\r\n\
         240 Article posted successfully\r\n\
         205 Goodbye\r\n"
    );
    assert!(nntp.ended().await.success());
    let header = messages.get_header(Id(2), Requester::Station).await.unwrap();
    assert_eq!((header.msg_type, header.subject), (Type::Bulletin, "Storm".into()));
    assert_eq!(messages.read_body(Id(2), Requester::Station).await.unwrap(), "Windy");
}

#[tokio::test]
async fn an_article_posted_is_not_new_to_its_author() {
    let station = Station::running();
    station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let mut nntp = nntp(&station).await;
    nntp.is_told("AUTHINFO USER K1ABC\r\nAUTHINFO PASS hunter2\r\nPOST\r\n").await;
    nntp.is_told("Newsgroups: bbs.wx\r\nSubject: Storm\r\n\r\nWindy\r\n.\r\nQUIT\r\n").await;
    nntp.rest().await;
    let scope = Scope { requester: Requester::User(who("K1ABC")), killed: false };
    let messages = &station.messagesd.messages;
    let listed = async |which| {
        let entries = messages.select(&which, &scope).await.unwrap();
        entries.iter().map(|entry| entry.header.id).collect::<Vec<_>>()
    };
    assert_eq!(listed(Selection::All).await, [Id(1)]);
    assert_eq!(listed(Selection::New).await, []);
}

#[tokio::test]
async fn nntp_turns_a_client_away_with_400_while_a_service_is_away() {
    for service in [Service::Userd, Service::Messagesd] {
        let station = Station::running().away(service);
        let mut nntp = nntp(&station).await;
        assert_eq!(nntp.rest().await, "400 Service not available\r\n");
        assert!(nntp.ended().await.success());
    }
}

#[tokio::test]
async fn nntp_turns_a_client_away_with_400_when_it_cannot_read_the_configuration() {
    let station = Station::running().configured("no_such_block {\n}\n");
    let mut nntp = nntp(&station).await;
    assert_eq!(nntp.rest().await, "400 Service not available\r\n");
    assert!(nntp.ended().await.success());
}
