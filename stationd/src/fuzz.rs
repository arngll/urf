// SPDX-License-Identifier: ISC

use imap_next::imap_types::command::CommandBody;
use imap_next::imap_types::response::Greeting;
use imap_next::server::{Event, Options, Server};
use imap_next::{Interrupt, Io, State as _};
use jiff::Timestamp;
use urf::types::station;

use crate::imap::server::{expand_fetch_items, sequence_set_to_ranges};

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
