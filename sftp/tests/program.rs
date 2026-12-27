// SPDX-License-Identifier: ISC

use std::time::Duration;

use russh_sftp::client::SftpSession;
use stationd_session::session::{Caller, Program};
use testkit::stationd::Station;
use urf::circuit::{pair, pump};
use urf::station;
use urf::transport::Protocol;
use urf_config::services::Attach;
use urf_mail::message::{New, Type};

const WITHIN: Duration = Duration::from_secs(20);

fn sftp() -> Program {
    Program {
        path: env!("CARGO_BIN_EXE_sftp").into(),
        args: Vec::new(),
        attach: Attach::Socket,
        service: "sftp".to_owned(),
    }
}

fn caller(callsign: &str) -> Caller {
    Caller {
        id: callsign.parse::<station::Id>().unwrap(),
        protocol: Protocol::Sftp,
        authenticated: true,
        may_transmit: true,
        remote: None,
        port: None,
    }
}

fn filed(station: &Station, msg_type: Type, to: &str, body: &str) {
    let new = New {
        msg_type,
        from: urf_mail::message::testing::originator("W1AW"),
        dst: urf_mail::message::testing::station(to, ""),
        bid: None,
        subject: "x".into(),
        created: jiff::Timestamp::UNIX_EPOCH,
        attachments: Vec::new(),
        held: false,
    };
    station.store.messages.create_message(new, body).unwrap();
}

async fn listed(sftp: &SftpSession, path: &str) -> Vec<String> {
    sftp.read_dir(path).await.unwrap().map(|entry| entry.file_name().to_string()).collect()
}

#[tokio::test]
async fn sftp_lists_and_reads_the_callers_messages_and_ends_when_its_channel_closes() {
    let station = Station::running();
    filed(&station, Type::Bulletin, "WX", "weather");
    filed(&station, Type::Personal, "K1ABC", "their secret");
    filed(&station, Type::Personal, "KZ2X", "hello");
    let (ours, theirs) = pair(16);
    let server = station.server();
    let running =
        tokio::spawn(async move { server.run_aside(sftp(), caller("KZ2X"), theirs).await });
    let (channel, carried) = tokio::io::duplex(64 * 1024);
    pump(ours, carried);
    let sftp = tokio::time::timeout(WITHIN, SftpSession::new(channel)).await.unwrap().unwrap();

    assert_eq!(listed(&sftp, "/WX").await, ["1_x.txt"]);
    assert_eq!(listed(&sftp, "/KZ2X").await, ["SENT", "1_x.txt"]);
    assert!(sftp.read("/KZ2X/2_x.txt").await.is_err());
    assert_eq!(
        String::from_utf8(sftp.read("/KZ2X/1_x.txt").await.unwrap()).unwrap(),
        "From: <w1aw@n7lem>\r\n\
         To: <kz2x@n7lem>\r\n\
         Subject: x\r\n\
         Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
         Message-ID: <3@n7lem>\r\n\
         \r\n\
         hello"
    );

    sftp.close().await.unwrap();
    drop(sftp);
    tokio::time::timeout(WITHIN, running).await.expect("sftp ends").unwrap();
}
