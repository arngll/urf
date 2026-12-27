// SPDX-License-Identifier: ISC

use internet_utils::handler::Protocol;
use messagesd_client::message::{Requester, Scope};
use testkit::stationd::{Program, Station};
use urf::station::testing::who;
use urf::stationd::lookup::Service;
use urf_mail::message;

const STANZA: &str = "smtp {\n    address \"tcp\" \"127.0.0.1\" 25\n}\n";
const LOGIN: &str = "EHLO client.example\r\nAUTH LOGIN\r\nSzFBQkM=\r\naHVudGVyMg==\r\n";
const LOGGED_IN: &str = "220 N7LEM ubb SMTP Service Ready\r\n\
                         250-N7LEM Hello\r\n\
                         250-SIZE 67108864\r\n\
                         250-AUTH LOGIN\r\n\
                         250 OK\r\n\
                         334 VXNlcm5hbWU6\r\n\
                         334 UGFzc3dvcmQ6\r\n\
                         235 Authentication successful\r\n";

async fn smtp(station: &Station) -> Program {
    station.starts(env!("CARGO_BIN_EXE_smtp"), Protocol::Smtp, STANZA).await
}

async fn logged_in(station: &Station) -> Program {
    station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let mut smtp = smtp(station).await;
    smtp.is_told(LOGIN).await;
    smtp
}

#[tokio::test]
async fn a_message_submitted_to_smtp_is_in_the_store() {
    let station = Station::running();
    let mut smtp = logged_in(&station).await;
    smtp.is_told("MAIL FROM:<k1abc@n7lem>\r\nRCPT TO:<w1aw@n7lem>\r\nDATA\r\n").await;
    smtp.is_told("Subject: Field Day\r\n\r\nBring a generator.\r\n.\r\nQUIT\r\n").await;
    assert_eq!(
        smtp.rest().await,
        format!(
            "{LOGGED_IN}\
             250 OK\r\n\
             250 OK\r\n\
             354 Start mail input; end with <CRLF>.<CRLF>\r\n\
             250 OK Message accepted\r\n\
             221 N7LEM closing connection\r\n"
        )
    );
    assert!(smtp.ended().await.success());
    let messages = &station.messagesd.messages;
    let header = messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!((header.from.to_bstring(), header.subject), ("K1ABC".into(), "Field Day".into()));
    assert_eq!(
        messages.read_body(message::Id(1), Requester::Station).await.unwrap(),
        "Bring a generator."
    );
}

#[tokio::test]
async fn a_message_submitted_to_smtp_is_not_new_to_its_author() {
    let station = Station::running();
    let mut smtp = logged_in(&station).await;
    smtp.is_told("MAIL FROM:<k1abc@n7lem>\r\nRCPT TO:<w1aw@n7lem>\r\nDATA\r\n").await;
    smtp.is_told("Subject: Field Day\r\n\r\nBring a generator.\r\n.\r\nQUIT\r\n").await;
    smtp.rest().await;
    let scope = Scope { requester: Requester::User(who("K1ABC")), killed: false };
    let messages = &station.messagesd.messages;
    let listed = async |which| {
        let entries = messages.select(&which, &scope).await.unwrap();
        entries.iter().map(|entry| entry.header.id).collect::<Vec<_>>()
    };
    assert_eq!(listed(message::Selection::All).await, [message::Id(1)]);
    assert_eq!(listed(message::Selection::New).await, []);
}

#[tokio::test]
async fn a_message_submitted_to_smtp_is_held_when_its_r_lines_name_the_station_twice() {
    let station = Station::running();
    let mut smtp = logged_in(&station).await;
    smtp.is_told("MAIL FROM:<k1abc@n7lem>\r\nRCPT TO:<w1aw@n7lem>\r\nDATA\r\n").await;
    smtp.is_told("Subject: R: lines\r\n\r\n").await;
    smtp.is_told("R:231114/2200Z 2@N7LEM.CT.USA.NA ubb\r\n").await;
    smtp.is_told("R:231114/2100Z 1@N7LEM.CT.USA.NA ubb\r\n.\r\nQUIT\r\n").await;
    smtp.rest().await;
    let messages = &station.messagesd.messages;
    let header = messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert!(header.held());
}

#[tokio::test]
async fn smtp_takes_internet_mail_when_the_configuration_has_an_isp() {
    let refused = "550 Internet mail is not configured on this BBS\r\n";
    for (settings, answer) in
        [("", refused), ("isp {\n    smtp_host \"mail.example.com\"\n}\n", "250 OK\r\n")]
    {
        let station = Station::running().configured(settings);
        let mut smtp = logged_in(&station).await;
        smtp.is_told("MAIL FROM:<k1abc@n7lem>\r\n").await;
        smtp.is_told("RCPT TO:<smtp/hiram@example.com>\r\nQUIT\r\n").await;
        assert_eq!(
            smtp.rest().await,
            format!("{LOGGED_IN}250 OK\r\n{answer}221 N7LEM closing connection\r\n")
        );
    }
}

#[tokio::test]
async fn smtp_turns_a_client_away_with_421_while_a_service_is_away() {
    for service in [Service::Userd, Service::Messagesd] {
        let station = Station::running().away(service);
        let mut smtp = smtp(&station).await;
        assert_eq!(
            smtp.rest().await,
            "421 N7LEM Service not available, closing transmission channel\r\n"
        );
        assert!(smtp.ended().await.success());
    }
}

#[tokio::test]
async fn smtp_turns_a_client_away_with_421_when_it_cannot_read_the_configuration() {
    let station = Station::running().configured("no_such_block {\n}\n");
    let mut smtp = smtp(&station).await;
    assert_eq!(
        smtp.rest().await,
        "421 N7LEM Service not available, closing transmission channel\r\n"
    );
}
