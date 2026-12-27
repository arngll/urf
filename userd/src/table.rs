// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroU64;

use bstr::{BStr, BString, ByteSlice};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};

use urf::station;
use urf_store::StoreError;
use userd_client::sessions::{Lines, Number, Opening, Placed, Session, Terminal};

use crate::store::numbers;

const TOLD: usize = 16;
const BLOCK: u64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Token(pub(crate) u64);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refused {
    #[error("there is no session {0}")]
    NoSession(Number),
    #[error("there is a session {0} already")]
    Taken(Number),
    #[error("the session's number is not recorded: {0}")]
    NotRecorded(String),
    #[error("the session has no terminal")]
    NoTerminal,
    #[error("the session is forwarding mail or transferring a file")]
    Transferring,
    #[error("the program that holds the session has its terminal")]
    HeldElsewhere,
    #[error("the session has not taken what it was told before")]
    Behind,
    #[error("the session has gone")]
    Gone,
    #[error("the session table has stopped")]
    Stopped,
    #[error("the station is shutting down")]
    ShuttingDown,
}

type Reply<T> = oneshot::Sender<Result<T, Refused>>;

enum Command {
    Enter(Opening, Table, Reply<Seat>),
    Leave(Occupancy),
    HangUp(Number, Reply<()>),
    List(Reply<Vec<Session>>),
    Started(Number, u32, Reply<()>),
    Doing(Number, String, Lines, Reply<()>),
    Placed(Number, Placed, Reply<Token>),
    CallEnded(Number, Token, Reply<()>),
    Tell(Number, BString, Reply<()>),
    Hear(Number, Reply<mpsc::Receiver<BString>>),
    TellAll(BString, Reply<usize>),
    TellUser(station::Callsign, BString, Reply<usize>),
    Drain(Reply<Draining>),
}

#[derive(Debug)]
pub(crate) struct Draining {
    pub(crate) sessions: usize,
    pub(crate) drained: oneshot::Receiver<()>,
}

#[derive(Clone)]
pub(crate) struct Table {
    commands: mpsc::UnboundedSender<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Occupancy {
    number: Number,
    entry: u64,
}

pub(crate) struct Seat {
    table: Table,
    occupancy: Occupancy,
    told: mpsc::Receiver<BString>,
}

impl Seat {
    pub(crate) fn number(&self) -> Number {
        self.occupancy.number
    }

    pub(crate) async fn told(&mut self) -> Option<BString> {
        self.told.recv().await
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let _ = self.table.commands.send(Command::Leave(self.occupancy));
    }
}

impl Table {
    pub(crate) fn spawn(numbers: numbers::Handle) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        tokio::spawn(keep(Entries::numbered_by(numbers), received));
        Self { commands }
    }

    async fn ask<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, Refused> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).map_err(|_| Refused::Stopped)?;
        answer.await.unwrap_or(Err(Refused::Stopped))
    }

    pub(crate) async fn enter(&self, opening: Opening) -> Result<Seat, Refused> {
        self.ask(|reply| Command::Enter(opening, self.clone(), reply)).await
    }

    pub(crate) async fn hang_up(&self, number: Number) -> Result<(), Refused> {
        self.ask(|reply| Command::HangUp(number, reply)).await
    }

    pub(crate) async fn list(&self) -> Result<Vec<Session>, Refused> {
        self.ask(Command::List).await
    }

    pub(crate) async fn started(&self, number: Number, pid: u32) -> Result<(), Refused> {
        self.ask(|reply| Command::Started(number, pid, reply)).await
    }

    pub(crate) async fn doing(
        &self,
        number: Number,
        doing: String,
        lines: Lines,
    ) -> Result<(), Refused> {
        self.ask(|reply| Command::Doing(number, doing, lines, reply)).await
    }

    pub(crate) async fn placed(&self, number: Number, placed: Placed) -> Result<Token, Refused> {
        self.ask(|reply| Command::Placed(number, placed, reply)).await
    }

    pub(crate) async fn call_ended(&self, number: Number, token: Token) -> Result<(), Refused> {
        self.ask(|reply| Command::CallEnded(number, token, reply)).await
    }

    pub(crate) async fn tell(&self, number: Number, text: BString) -> Result<(), Refused> {
        self.ask(|reply| Command::Tell(number, text, reply)).await
    }

    pub(crate) async fn hear(&self, number: Number) -> Result<mpsc::Receiver<BString>, Refused> {
        self.ask(|reply| Command::Hear(number, reply)).await
    }

    pub(crate) async fn tell_all(&self, text: BString) -> Result<usize, Refused> {
        self.ask(|reply| Command::TellAll(text, reply)).await
    }

    pub(crate) async fn tell_user(
        &self,
        user: station::Callsign,
        text: BString,
    ) -> Result<usize, Refused> {
        self.ask(|reply| Command::TellUser(user, text, reply)).await
    }

    pub(crate) async fn drain(&self) -> Result<Draining, Refused> {
        self.ask(Command::Drain).await
    }
}

async fn keep(mut entries: Entries, mut commands: mpsc::UnboundedReceiver<Command>) {
    while let Some(command) = commands.recv().await {
        match command {
            Command::Enter(opening, table, reply) => {
                let entered = entries.enter(opening).await;
                let _ =
                    reply.send(entered.map(|(occupancy, told)| Seat { table, occupancy, told }));
            }
            Command::Leave(occupancy) => entries.leave(occupancy),
            Command::HangUp(number, reply) => {
                let _ = reply.send(entries.hang_up(number));
            }
            Command::List(reply) => {
                let _ = reply.send(Ok(entries.list()));
            }
            Command::Started(number, pid, reply) => {
                let _ = reply.send(entries.started(number, pid));
            }
            Command::Doing(number, doing, lines, reply) => {
                let _ = reply.send(entries.doing(number, doing, lines));
            }
            Command::Placed(number, placed, reply) => {
                let _ = reply.send(entries.placed(number, placed));
            }
            Command::CallEnded(number, token, reply) => {
                let _ = reply.send(entries.call_ended(number, token));
            }
            Command::Tell(number, text, reply) => {
                let _ = reply.send(entries.tell(number, text));
            }
            Command::Hear(number, reply) => {
                let _ = reply.send(entries.hear(number));
            }
            Command::TellAll(text, reply) => {
                let _ = reply.send(Ok(entries.tell_all(text.as_bstr())));
            }
            Command::TellUser(user, text, reply) => {
                let _ = reply.send(Ok(entries.tell_user(user, text.as_bstr())));
            }
            Command::Drain(reply) => {
                let _ = reply.send(Ok(entries.drain()));
            }
        }
        entries.report_if_drained();
    }
}

struct Hearing {
    tell: mpsc::Sender<BString>,
    unheard: Option<mpsc::Receiver<BString>>,
}

impl Hearing {
    fn new() -> Self {
        let (tell, told) = mpsc::channel(TOLD);
        Self { tell, unheard: Some(told) }
    }

    fn hear(&mut self) -> mpsc::Receiver<BString> {
        self.unheard.take().unwrap_or_else(|| {
            let (tell, told) = mpsc::channel(TOLD);
            self.tell = tell;
            told
        })
    }
}

enum Shown {
    Nowhere,
    ByHolder,
    ByProgram(Hearing),
}

impl From<Terminal> for Shown {
    fn from(terminal: Terminal) -> Self {
        match terminal {
            Terminal::Absent => Self::Nowhere,
            Terminal::Holder => Self::ByHolder,
            Terminal::Program => Self::ByProgram(Hearing::new()),
        }
    }
}

struct Entry {
    id: u64,
    session: Session,
    call: Option<Token>,
    shown: Shown,
    lines: Lines,
    holder: mpsc::Sender<BString>,
}

struct Numbers {
    store: numbers::Handle,
    next: NonZeroU64,
    bound: NonZeroU64,
}

impl Numbers {
    fn new(store: numbers::Handle) -> Self {
        Self { store, next: NonZeroU64::MIN, bound: NonZeroU64::MIN }
    }

    async fn unused(&mut self) -> Result<Number, Refused> {
        if self.next == self.bound {
            self.next = self.record(|store| store.take_block(BLOCK)).await?;
            self.bound = self.next.saturating_add(BLOCK);
        }
        let number = Number::from(self.next);
        self.next = self.next.saturating_add(1);
        Ok(number)
    }

    async fn grant(&mut self, number: Number) -> Result<(), Refused> {
        if number >= Number::from(self.bound) {
            self.record(move |store| store.raise_above(number)).await?;
            self.next = self.bound;
        } else if number >= Number::from(self.next) {
            self.next = NonZeroU64::MIN.saturating_add(number.get());
        }
        Ok(())
    }

    async fn record<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&numbers::Handle) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, Refused> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || ask(&store))
            .await
            .map_err(|_| Refused::Stopped)?
            .map_err(|e| Refused::NotRecorded(e.to_string()))
    }
}

struct Entries {
    sessions: BTreeMap<Number, Entry>,
    numbers: Numbers,
    entered: u64,
    calls: u64,
    draining: Option<Vec<oneshot::Sender<()>>>,
}

impl Entries {
    fn numbered_by(numbers: numbers::Handle) -> Self {
        Self {
            sessions: BTreeMap::new(),
            numbers: Numbers::new(numbers),
            entered: 0,
            calls: 0,
            draining: None,
        }
    }

    async fn enter(
        &mut self,
        opening: Opening,
    ) -> Result<(Occupancy, mpsc::Receiver<BString>), Refused> {
        if self.draining.is_some() {
            return Err(Refused::ShuttingDown);
        }
        let number = match opening.number {
            Some(number) if self.sessions.contains_key(&number) => {
                return Err(Refused::Taken(number));
            }
            Some(number) => {
                self.numbers.grant(number).await?;
                number
            }
            None => self.numbers.unused().await?,
        };
        self.entered += 1;
        let (holder, told) = mpsc::channel(TOLD);
        let entry = Entry {
            id: self.entered,
            session: Session {
                number,
                caller: opening.caller,
                protocol: opening.protocol,
                service: opening.service,
                pid: opening.pid,
                since: opening.since,
                remote: opening.remote,
                port: opening.port,
                doing: None,
                placed: None,
            },
            call: None,
            shown: opening.terminal.into(),
            lines: Lines::Shown,
            holder,
        };
        let occupancy = Occupancy { number, entry: entry.id };
        self.sessions.insert(number, entry);
        Ok((occupancy, told))
    }

    fn entry(&mut self, number: Number) -> Result<&mut Entry, Refused> {
        self.sessions.get_mut(&number).ok_or(Refused::NoSession(number))
    }

    fn leave(&mut self, occupancy: Occupancy) {
        if self.sessions.get(&occupancy.number).is_some_and(|entry| entry.id == occupancy.entry) {
            self.sessions.remove(&occupancy.number);
        }
    }

    fn hang_up(&mut self, number: Number) -> Result<(), Refused> {
        self.sessions.remove(&number).map(drop).ok_or(Refused::NoSession(number))
    }

    fn list(&self) -> Vec<Session> {
        self.sessions.values().map(|entry| entry.session.clone()).collect()
    }

    fn started(&mut self, number: Number, pid: u32) -> Result<(), Refused> {
        self.entry(number)?.session.pid = Some(pid);
        Ok(())
    }

    fn doing(&mut self, number: Number, doing: String, lines: Lines) -> Result<(), Refused> {
        let entry = self.entry(number)?;
        entry.session.doing = Some(doing);
        entry.lines = lines;
        Ok(())
    }

    fn placed(&mut self, number: Number, placed: Placed) -> Result<Token, Refused> {
        let token = Token(self.calls + 1);
        let entry = self.entry(number)?;
        entry.session.placed = Some(placed);
        entry.call = Some(token);
        self.calls = token.0;
        Ok(token)
    }

    fn call_ended(&mut self, number: Number, token: Token) -> Result<(), Refused> {
        let entry = self.entry(number)?;
        if entry.call == Some(token) {
            entry.session.placed = None;
            entry.call = None;
        }
        Ok(())
    }

    fn tell(&mut self, number: Number, text: BString) -> Result<(), Refused> {
        let entry = self.entry(number)?;
        if entry.lines == Lines::Refused {
            return Err(Refused::Transferring);
        }
        let tell = match &entry.shown {
            Shown::Nowhere => return Err(Refused::NoTerminal),
            Shown::ByHolder => &entry.holder,
            Shown::ByProgram(hearing) => &hearing.tell,
        };
        tell.try_send(text).map_err(|e| match e {
            TrySendError::Full(_) => Refused::Behind,
            TrySendError::Closed(_) => Refused::Gone,
        })
    }

    fn tell_all(&mut self, text: &BStr) -> usize {
        self.tell_each(|_| true, text)
    }

    fn tell_user(&mut self, user: station::Callsign, text: &BStr) -> usize {
        self.tell_each(|session| session.caller.callsign() == user, text)
    }

    fn tell_each(&mut self, which: impl Fn(&Session) -> bool, text: &BStr) -> usize {
        let sessions = self.sessions.values().map(|entry| &entry.session);
        let numbers: Vec<Number> =
            sessions.filter(|session| which(session)).map(|session| session.number).collect();
        let told = numbers.into_iter().filter(|&number| {
            self.tell(number, text.to_owned())
                .inspect_err(|why| log::debug!("session {number} is not told: {why}"))
                .is_ok()
        });
        told.count()
    }

    fn drain(&mut self) -> Draining {
        let (report, drained) = oneshot::channel();
        self.draining.get_or_insert_default().push(report);
        Draining { sessions: self.sessions.len(), drained }
    }

    fn report_if_drained(&mut self) {
        if let Some(waiting) = &mut self.draining
            && self.sessions.is_empty()
        {
            for report in waiting.drain(..) {
                let _ = report.send(());
            }
        }
    }

    fn hear(&mut self, number: Number) -> Result<mpsc::Receiver<BString>, Refused> {
        match &mut self.entry(number)?.shown {
            Shown::Nowhere => Err(Refused::NoTerminal),
            Shown::ByHolder => Err(Refused::HeldElsewhere),
            Shown::ByProgram(hearing) => Ok(hearing.hear()),
        }
    }
}

#[cfg(test)]
mod tests;
