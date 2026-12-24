// SPDX-License-Identifier: ISC

use imap_next::imap_types::command::CommandBody;
use imap_next::imap_types::response::Greeting;
use imap_next::server::{Event, Options, Server};
use imap_next::{Interrupt, Io, State as _};

use crate::server::{expand_fetch_items, sequence_set_to_ranges};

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
