// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};

use urf::station::sessions::{Placed, Session};
use urf::transport::Address;
use urf::transport::Protocol;
use urf::types::{port, station};

/// A way to write text to a session that is waiting for its operator.
///
/// The write goes to the terminal, not through the session's own loop, so
/// it arrives while the session is blocked reading the operator's next
/// line.  This works because the TTY is split into a write half that can
/// be cloned and a read half with a single owner
/// ([tty](/docs/stationd/design/tty.md)).
#[async_trait::async_trait]
pub trait Tell: Send + Sync {
    /// Write `text` to the session.  Returns false if the session has
    /// gone.
    async fn tell(&self, text: &str) -> bool;
}

pub struct Entry {
    pub caller: station::Id,
    pub protocol: Protocol,
    pub service: String,
    pub pid: u32,
    pub since: Timestamp,
    pub remote: Option<Address>,
    pub port: Option<port::Name>,
    pub tell: Option<Arc<dyn Tell>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotTold {
    #[error("there is no such session")]
    NoSession,
    #[error("the session has no terminal")]
    NoTerminal,
    #[error("the session has gone")]
    Gone,
}

enum Command {
    Enter(Entry, oneshot::Sender<u64>),
    Leave(u64),
    List(oneshot::Sender<Vec<Session>>),
    Doing(u64, String),
    Placed(u64, Placed, oneshot::Sender<Option<Token>>),
    CallEnded(u64, Token),
    Teller(u64, oneshot::Sender<Result<Arc<dyn Tell>, NotTold>>),
}

#[derive(Clone)]
pub struct Table {
    commands: mpsc::UnboundedSender<Command>,
}

pub struct Seat {
    table: Table,
    number: u64,
}

impl Seat {
    pub fn number(&self) -> u64 {
        self.number
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let _ = self.table.commands.send(Command::Leave(self.number));
    }
}

impl Table {
    pub fn spawn() -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        tokio::spawn(keep(received));
        Self { commands }
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).ok()?;
        answer.await.ok()
    }

    pub async fn enter(&self, entry: Entry) -> Option<Seat> {
        let number = self.ask(|reply| Command::Enter(entry, reply)).await?;
        Some(Seat { table: self.clone(), number })
    }

    pub async fn list(&self) -> Vec<Session> {
        self.ask(Command::List).await.unwrap_or_default()
    }

    pub fn doing(&self, number: u64, doing: &str) {
        let _ = self.commands.send(Command::Doing(number, doing.to_owned()));
    }

    pub async fn placed(&self, number: u64, placed: Placed) -> Option<Token> {
        self.ask(|reply| Command::Placed(number, placed, reply)).await.flatten()
    }

    pub fn call_ended(&self, number: u64, token: Token) {
        let _ = self.commands.send(Command::CallEnded(number, token));
    }

    pub async fn tell(&self, number: u64, text: &str) -> Result<(), NotTold> {
        let teller =
            self.ask(|reply| Command::Teller(number, reply)).await.ok_or(NotTold::Gone)??;
        teller.tell(text).await.then_some(()).ok_or(NotTold::Gone)
    }
}

struct Kept {
    session: Session,
    tell: Option<Arc<dyn Tell>>,
    call: Option<Token>,
}

#[derive(Default)]
struct Kept_ {
    sessions: BTreeMap<u64, Kept>,
    numbers: u64,
    calls: u64,
}

async fn keep(mut commands: mpsc::UnboundedReceiver<Command>) {
    let mut table = Kept_::default();
    while let Some(command) = commands.recv().await {
        match command {
            Command::Enter(entry, reply) => {
                table.numbers += 1;
                let number = table.numbers;
                let session = Session {
                    number,
                    caller: entry.caller,
                    protocol: entry.protocol,
                    service: entry.service,
                    pid: entry.pid,
                    since: entry.since,
                    remote: entry.remote,
                    port: entry.port,
                    doing: None,
                    placed: None,
                };
                table.sessions.insert(number, Kept { session, tell: entry.tell, call: None });
                let _ = reply.send(number);
            }
            Command::Leave(number) => {
                table.sessions.remove(&number);
            }
            Command::List(reply) => {
                let _ = reply.send(table.sessions.values().map(|k| k.session.clone()).collect());
            }
            Command::Doing(number, doing) => {
                if let Some(kept) = table.sessions.get_mut(&number) {
                    kept.session.doing = Some(doing);
                }
            }
            Command::Placed(number, placed, reply) => {
                let token = table.sessions.get_mut(&number).map(|kept| {
                    table.calls += 1;
                    let token = Token(table.calls);
                    kept.session.placed = Some(placed);
                    kept.call = Some(token);
                    token
                });
                let _ = reply.send(token);
            }
            Command::CallEnded(number, token) => {
                if let Some(kept) = table.sessions.get_mut(&number)
                    && kept.call == Some(token)
                {
                    kept.session.placed = None;
                    kept.call = None;
                }
            }
            Command::Teller(number, reply) => {
                let teller = match table.sessions.get(&number) {
                    None => Err(NotTold::NoSession),
                    Some(Kept { tell: None, .. }) => Err(NotTold::NoTerminal),
                    Some(Kept { tell: Some(tell), .. }) => Ok(tell.clone()),
                };
                let _ = reply.send(teller);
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
            remote: None,
            port: None,
            tell: None,
        }
    }

    fn call(to: &str) -> Placed {
        Placed {
            protocol: Protocol::Netrom,
            called: Address::Station(station::Id::parse(to).unwrap()),
            port: None,
        }
    }

    struct Heard(std::sync::Mutex<Vec<String>>, bool);

    #[async_trait::async_trait]
    impl Tell for Heard {
        async fn tell(&self, text: &str) -> bool {
            self.0.lock().unwrap().push(text.to_owned());
            self.1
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

    #[tokio::test]
    async fn what_a_session_is_doing_is_listed_with_it() {
        let table = Table::spawn();
        let seat = table.enter(entry("KZ2X", 100)).await.unwrap();
        assert_eq!(table.list().await[0].doing, None);
        table.doing(seat.number(), "BBS");
        assert_eq!(table.list().await[0].doing.as_deref(), Some("BBS"));
    }

    #[tokio::test]
    async fn a_placed_call_is_listed_until_that_call_ends_and_a_stale_ending_clears_nothing() {
        let table = Table::spawn();
        let seat = table.enter(entry("KZ2X", 100)).await.unwrap();
        let first = table.placed(seat.number(), call("N7LEM")).await.unwrap();
        assert_eq!(table.list().await[0].placed, Some(call("N7LEM")));
        let second = table.placed(seat.number(), call("VK2DOT")).await.unwrap();
        table.call_ended(seat.number(), first);
        assert_eq!(table.list().await[0].placed, Some(call("VK2DOT")), "the first call ending");
        table.call_ended(seat.number(), second);
        assert_eq!(table.list().await[0].placed, None);
        drop(seat);
        assert_eq!(table.placed(1, call("N7LEM")).await, None, "no session to record it on");
    }

    #[tokio::test]
    async fn a_session_is_told_something_through_its_terminal_or_the_reason_it_is_not() {
        let table = Table::spawn();
        let heard = Arc::new(Heard(std::sync::Mutex::new(Vec::new()), true));
        let gone = Arc::new(Heard(std::sync::Mutex::new(Vec::new()), false));
        let told =
            table.enter(Entry { tell: Some(heard.clone()), ..entry("KZ2X", 100) }).await.unwrap();
        let _mute = table.enter(entry("N7LEM", 200)).await.unwrap();
        let _left = table.enter(Entry { tell: Some(gone), ..entry("VK2DOT", 300) }).await.unwrap();
        assert_eq!(table.tell(1, "\n*** hello\n").await, Ok(()));
        assert_eq!(heard.0.lock().unwrap().as_slice(), ["\n*** hello\n"]);
        assert_eq!(table.tell(2, "hello").await, Err(NotTold::NoTerminal));
        assert_eq!(table.tell(3, "hello").await, Err(NotTold::Gone));
        assert_eq!(table.tell(4, "hello").await, Err(NotTold::NoSession));
        drop(told);
        assert_eq!(table.tell(1, "hello").await, Err(NotTold::NoSession));
    }
}
