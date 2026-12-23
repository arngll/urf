// SPDX-License-Identifier: ISC

use bytes::BytesMut;
use futures_util::StreamExt;
use imap_next::imap_types::command::CommandBody;
use imap_next::imap_types::response::Greeting;
use imap_next::server::{Event, Options, Server};
use imap_next::{Interrupt, Io, State as _};
use jiff::Timestamp;
use nectar::event::TelnetEvent;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::codec::Decoder;
use urf::types::station;

use crate::imap::server::{expand_fetch_items, sequence_set_to_ranges};
use crate::telnet::codec;

fn node() -> station::Id {
    station::Id::parse("N0CALL").expect("N0CALL is a station")
}

fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split(|octet| *octet == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

pub fn smtp(data: &[u8]) {
    for gateway in [false, true] {
        let mut session = crate::smtp::Session::new(node(), gateway);
        let _ = session.on_connect();
        for line in lines(data) {
            let _ = session.process_line(line);
        }
    }
}

pub fn pop3(data: &[u8]) {
    let mut session = crate::pop3::Session::new(node());
    let _ = session.on_connect();
    for line in lines(data) {
        let _ = session.process_line(&String::from_utf8_lossy(line));
    }
}

pub fn nntp(data: &[u8]) {
    let mut session = crate::nntp::session::Session::new(node());
    let _ = session.on_connect();
    for line in lines(data) {
        let _ = session.process_line(line, Timestamp::UNIX_EPOCH);
    }
}

pub fn imap(data: &[u8]) {
    let greeting = Greeting::ok(None, "N0CALL IMAP4rev1 ready").expect("a greeting");
    let mut server = Server::new(Options::default(), greeting);
    server.enqueue_input(data);
    for _ in 0..1024 {
        let command = match server.next() {
            Ok(Event::CommandReceived { command }) => command,
            Ok(_) | Err(Interrupt::Io(Io::Output(_))) => continue,
            Err(_) => break,
        };
        match command.body {
            CommandBody::Fetch { sequence_set, macro_or_item_names, .. } => {
                let _ = sequence_set_to_ranges(&sequence_set, 7);
                let _ = expand_fetch_items(&macro_or_item_names);
            }
            CommandBody::Store { sequence_set, .. } => {
                let _ = sequence_set_to_ranges(&sequence_set, 7);
            }
            _ => {}
        }
    }
}

fn events(chunks: &[&[u8]]) -> Vec<String> {
    let mut decode = codec::Decode::default();
    let mut buf = BytesMut::new();
    let mut said = Vec::new();
    for chunk in chunks {
        buf.extend_from_slice(chunk);
        while let Some(event) = decode.decode(&mut buf).expect("decoding never fails") {
            said.push(format!("{event:?}"));
        }
    }
    said
}

pub fn telnet(data: &[u8]) {
    let split = data.first().map_or(0, |&at| usize::from(at)).min(data.len());
    assert_eq!(events(&[data]), events(&[&data[..split], &data[split..]]));
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    runtime.block_on(async {
        let (server, client) = tokio::io::duplex(1 << 16);
        let (mut from_server, mut to_server) = tokio::io::split(client);
        let mut telnet = codec::TelnetStream::new(server);
        if telnet.negotiate().await.is_err() {
            return;
        }
        to_server.write_all(data).await.expect("the duplex holds the input");
        to_server.shutdown().await.expect("the duplex shuts down");
        drop(to_server);
        let drain = async {
            let mut sink = Vec::new();
            let _ = from_server.read_to_end(&mut sink).await;
        };
        let session = async {
            for turn in 0usize.. {
                let read = if turn % 2 == 0 {
                    telnet.read_line().await
                } else {
                    telnet.read_password().await
                };
                if read.is_err() {
                    break;
                }
            }
            while let Some(Ok(event)) = telnet.reader.next().await {
                if !matches!(event, TelnetEvent::Character(_))
                    && telnet.answer(&event).await.is_err()
                {
                    break;
                }
            }
            drop(telnet);
        };
        tokio::join!(drain, session);
    });
}
