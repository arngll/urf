// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};

use urf::station::Protocol;
use urf::station::sessions::Session;
use urf::types::station;

pub(crate) struct Entry {
    pub(crate) caller: station::Id,
    pub(crate) protocol: Protocol,
    pub(crate) service: String,
    pub(crate) pid: u32,
    pub(crate) since: Timestamp,
}

enum Command {
    Enter(Entry, oneshot::Sender<u64>),
    Leave(u64),
    List(oneshot::Sender<Vec<Session>>),
}

#[derive(Clone)]
pub(crate) struct Table {
    commands: mpsc::UnboundedSender<Command>,
}

pub(crate) struct Seat {
    table: Table,
    number: u64,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let _ = self.table.commands.send(Command::Leave(self.number));
    }
}

impl Table {
    pub(crate) fn spawn() -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        tokio::spawn(keep(received));
        Self { commands }
    }

    pub(crate) async fn enter(&self, entry: Entry) -> Option<Seat> {
        let (reply, number) = oneshot::channel();
        self.commands.send(Command::Enter(entry, reply)).ok()?;
        let number = number.await.ok()?;
        Some(Seat { table: self.clone(), number })
    }

    pub(crate) async fn list(&self) -> Vec<Session> {
        let (reply, sessions) = oneshot::channel();
        if self.commands.send(Command::List(reply)).is_err() {
            return Vec::new();
        }
        sessions.await.unwrap_or_default()
    }
}

async fn keep(mut commands: mpsc::UnboundedReceiver<Command>) {
    let mut sessions: BTreeMap<u64, Session> = BTreeMap::new();
    let mut next = 1;
    while let Some(command) = commands.recv().await {
        match command {
            Command::Enter(entry, reply) => {
                let number = next;
                next += 1;
                sessions.insert(
                    number,
                    Session {
                        number,
                        caller: entry.caller,
                        protocol: entry.protocol,
                        service: entry.service,
                        pid: entry.pid,
                        since: entry.since,
                    },
                );
                let _ = reply.send(number);
            }
            Command::Leave(number) => {
                sessions.remove(&number);
            }
            Command::List(reply) => {
                let _ = reply.send(sessions.values().cloned().collect());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(caller: &str, pid: u32) -> Entry {
        Entry {
            caller: station::Id::parse(caller).unwrap(),
            protocol: Protocol::Telnet,
            service: "NODE".to_owned(),
            pid,
            since: Timestamp::constant(1_760_000_000, 0),
        }
    }

    #[tokio::test]
    async fn a_session_is_listed_while_its_seat_is_held() {
        let table = Table::spawn();
        let first = table.enter(entry("KZ2X", 100)).await.unwrap();
        let second = table.enter(entry("N7LEM-7", 200)).await.unwrap();
        let listed = |sessions: Vec<Session>| {
            sessions
                .into_iter()
                .map(|s| (s.number, s.caller.to_string(), s.pid))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            listed(table.list().await),
            [(1, "KZ2X".to_owned(), 100), (2, "N7LEM-7".to_owned(), 200)]
        );
        drop(first);
        assert_eq!(listed(table.list().await), [(2, "N7LEM-7".to_owned(), 200)]);
        drop(second);
        assert_eq!(listed(table.list().await), []);
    }
}
