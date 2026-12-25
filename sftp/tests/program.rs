// SPDX-License-Identifier: ISC

use std::time::Duration;

use internet_utils::handler::testing::Station;
use internet_utils::session::{Caller, Program};
use russh_sftp::client::SftpSession;
use urf::circuit::{pair, pump};
use urf::config::services::Attach;
use urf::mail::message::{New, Type};
use urf::station;
use urf::transport::Protocol;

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
        id: station::Id::parse(callsign).unwrap(),
        protocol: Protocol::Sftp,
        authenticated: true,
        may_transmit: true,
        remote: None,
        port: None,
    }
}

async fn filed(station: &Station, msg_type: Type, to: &str, body: &str) {
    let new = New {
        msg_type,
        from: "W1AW".into(),
        dst: urf::mail::message::testing::station(to, ""),
        subject: "x".into(),
        created: jiff::Timestamp::UNIX_EPOCH,
        ..Default::default()
    };
    station.messagesd.messages.create_message(new, body).await.unwrap();
}

async fn listed(sftp: &SftpSession, path: &str) -> Vec<String> {
    sftp.read_dir(path).await.unwrap().map(|entry| entry.file_name().to_string()).collect()
}

#[tokio::test]
async fn sftp_lists_and_reads_the_callers_messages_and_ends_when_its_channel_closes() {
    let station = Station::running();
    filed(&station, Type::Bulletin, "WX", "weather").await;
    filed(&station, Type::Personal, "K1ABC", "their secret").await;
    filed(&station, Type::Personal, "KZ2X", "hello").await;
    let (ours, theirs) = pair(16);
    let manager = station.manager();
    let running =
        tokio::spawn(async move { manager.run_aside(sftp(), caller("KZ2X"), theirs).await });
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
