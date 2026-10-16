// SPDX-License-Identifier: ISC

//! Who is at the keyboard, and whether they can be put on the air.
//!
//! Design: [keyboard-to-keyboard](/docs/stationd/design/keyboard-to-keyboard.md)
//!
//! An operator attaches a terminal and is then idle or in a
//! conversation.  A call reaches an idle one, or it does not, and the
//! difference is what the caller is told: the operator is busy, or
//! nobody is home.  The owner ruled that one in the middle of
//! something is not asked at all.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};
use urf::tty::TtyWriter;
use urf::types::station;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id(u64);

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

struct Seat {
    who: station::Callsign,
    terminal: Terminal,
}

enum Terminal {
    Idle(mpsc::Sender<Bytes>),
    Talking { to_terminal: mpsc::Sender<Bytes>, to_caller: TtyWriter },
}

impl Terminal {
    fn to_terminal(&self) -> &mpsc::Sender<Bytes> {
        match self {
            Self::Idle(to_terminal) | Self::Talking { to_terminal, .. } => to_terminal,
        }
    }
}

#[derive(Debug)]
pub struct Answered {
    pub id: Id,
    pub who: station::Callsign,
    pub to_terminal: mpsc::Sender<Bytes>,
}

/// Why a call cannot be answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    /// Someone is attached, but every one of them is in a
    /// conversation, or the station is holding as many as it will.
    Busy,
    /// Nobody has attached a terminal at all.
    Away,
}

struct Terminals {
    attached: BTreeMap<Id, Seat>,
    next: u64,
    at_once: NonZeroUsize,
}

impl Terminals {
    fn new(at_once: NonZeroUsize) -> Self {
        Self { attached: BTreeMap::new(), next: 0, at_once }
    }

    fn attach(&mut self, who: station::Callsign, to_terminal: mpsc::Sender<Bytes>) -> Id {
        let id = Id(self.next);
        self.next += 1;
        self.attached.insert(id, Seat { who, terminal: Terminal::Idle(to_terminal) });
        id
    }

    fn detach(&mut self, id: Id) {
        self.attached.remove(&id);
    }

    fn attached(&self) -> usize {
        self.attached.len()
    }

    fn talking(&self) -> usize {
        self.attached.values().filter(|s| matches!(s.terminal, Terminal::Talking { .. })).count()
    }

    /// Take an idle operator for a call, or say why not.
    ///
    /// Taking marks them busy, so two calls arriving together do not
    /// both reach the same operator.
    fn answer(&mut self, to_caller: TtyWriter) -> Result<Answered, Unanswered> {
        if self.attached.is_empty() {
            return Err(Unanswered::Away);
        }
        if self.talking() >= self.at_once.get() {
            return Err(Unanswered::Busy);
        }
        let (id, seat) = self
            .attached
            .iter_mut()
            .find(|(_, s)| matches!(s.terminal, Terminal::Idle(_)))
            .ok_or(Unanswered::Busy)?;
        let to_terminal = seat.terminal.to_terminal().clone();
        seat.terminal = Terminal::Talking { to_terminal: to_terminal.clone(), to_caller };
        Ok(Answered { id: *id, who: seat.who, to_terminal })
    }

    fn typed(&self, id: Id) -> Option<TtyWriter> {
        match &self.attached.get(&id)?.terminal {
            Terminal::Talking { to_caller, .. } => Some(to_caller.clone()),
            Terminal::Idle(_) => None,
        }
    }

    fn done(&mut self, id: Id) {
        if let Some(seat) = self.attached.get_mut(&id) {
            seat.terminal = Terminal::Idle(seat.terminal.to_terminal().clone());
        }
    }
}

enum Command {
    Attach { who: station::Callsign, to_terminal: mpsc::Sender<Bytes>, reply: oneshot::Sender<Id> },
    Detach(Id),
    Attached { reply: oneshot::Sender<usize> },
    Answer { to_caller: TtyWriter, reply: oneshot::Sender<Result<Answered, Unanswered>> },
    Typed { id: Id, reply: oneshot::Sender<Option<TtyWriter>> },
    Done(Id),
}

/// The operators attached to this station.
#[derive(Clone)]
pub struct Operators {
    tx: mpsc::Sender<Command>,
}

impl Operators {
    /// A station that holds `at_once` conversations.
    pub fn spawn(at_once: NonZeroUsize) -> Self {
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut terminals = Terminals::new(at_once);
            while let Some(command) = rx.recv().await {
                match command {
                    Command::Attach { who, to_terminal, reply } => {
                        let _ = reply.send(terminals.attach(who, to_terminal));
                    }
                    Command::Detach(id) => terminals.detach(id),
                    Command::Attached { reply } => {
                        let _ = reply.send(terminals.attached());
                    }
                    Command::Answer { to_caller, reply } => {
                        let _ = reply.send(terminals.answer(to_caller));
                    }
                    Command::Typed { id, reply } => {
                        let _ = reply.send(terminals.typed(id));
                    }
                    Command::Done(id) => terminals.done(id),
                }
            }
        });
        Self { tx }
    }

    /// The task's answer, or nothing when the task is gone.
    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.tx.send(command(reply)).await.ok()?;
        answer.await.ok()
    }

    /// An operator attached a terminal; the name it is known by, or
    /// nothing when there is no task left to hold it.
    pub async fn attach(
        &self,
        who: station::Callsign,
        to_terminal: mpsc::Sender<Bytes>,
    ) -> Option<Id> {
        self.ask(|reply| Command::Attach { who, to_terminal, reply }).await
    }

    /// An operator's terminal went away.
    pub async fn detach(&self, id: Id) {
        let _ = self.tx.send(Command::Detach(id)).await;
    }

    /// How many terminals are attached.
    pub async fn attached(&self) -> usize {
        self.ask(|reply| Command::Attached { reply }).await.unwrap_or(0)
    }

    pub async fn answer(&self, to_caller: TtyWriter) -> Result<Answered, Unanswered> {
        self.ask(|reply| Command::Answer { to_caller, reply })
            .await
            .unwrap_or(Err(Unanswered::Away))
    }

    /// Where what this operator just typed should go, if anywhere.
    ///
    /// Nowhere when no call is up: what an operator types to an
    /// empty room is theirs.
    pub async fn typed(&self, id: Id) -> Option<TtyWriter> {
        self.ask(|reply| Command::Typed { id, reply }).await.flatten()
    }

    /// A conversation ended; the operator is idle again.
    pub async fn done(&self, id: Id) {
        let _ = self.tx.send(Command::Done(id)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(call: &str) -> station::Callsign {
        station::Callsign::new(call).unwrap()
    }

    fn terminal() -> mpsc::Sender<Bytes> {
        mpsc::channel(4).0
    }

    struct Nowhere;

    impl urf::tty::NetworkHandle for Nowhere {
        async fn write(&mut self, _data: &[u8]) {}
        async fn flush(&mut self) {}
        async fn set_mode(&mut self, _mode: urf::tty::Mode) {}
    }

    fn caller() -> TtyWriter {
        let config = urf::tty::Config {
            echo: None,
            line_ending: urf::tty::LineEnding::Cr,
            mode: urf::tty::Mode::Cooked,
            charset: urf::tty::Charset::Ascii,
        };
        urf::tty::spawn(config, Nowhere).1
    }

    fn holding(at_once: usize) -> Terminals {
        Terminals::new(NonZeroUsize::new(at_once).unwrap())
    }

    #[tokio::test]
    async fn a_call_reaching_an_empty_shack_is_told_nobody_is_home() {
        let mut operators = holding(1);
        assert_eq!(operators.answer(caller()).unwrap_err(), Unanswered::Away);
    }

    #[tokio::test]
    async fn a_call_reaching_the_one_operator_who_is_talking_is_told_they_are_busy() {
        let mut operators = holding(1);
        operators.attach(who("KZ2X"), terminal());

        let Answered { id, .. } = operators.answer(caller()).expect("the operator is idle");
        assert!(operators.typed(id).is_some(), "what they type reaches the caller");
        assert_eq!(
            operators.answer(caller()).unwrap_err(),
            Unanswered::Busy,
            "someone is home, which is not the same as nobody being here"
        );

        operators.done(id);
        assert!(operators.typed(id).is_none(), "and what they type stays theirs");
        assert!(operators.answer(caller()).is_ok(), "and idle again once it ends");
    }

    #[tokio::test]
    async fn a_second_operator_takes_the_second_call() {
        let mut operators = holding(2);
        operators.attach(who("KZ2X"), terminal());
        operators.attach(who("KZ2X"), terminal());

        let Answered { id: first, .. } = operators.answer(caller()).expect("one");
        let Answered { id: second, .. } = operators.answer(caller()).expect("the other");
        assert_ne!(first, second, "a call does not reach an operator twice");
        assert_eq!(
            operators.answer(caller()).unwrap_err(),
            Unanswered::Busy,
            "and both being busy is busy"
        );
    }

    #[tokio::test]
    async fn a_station_holds_no_more_at_once_than_it_said() {
        let mut operators = holding(1);
        operators.attach(who("KZ2X"), terminal());
        operators.attach(who("KZ2X"), terminal());

        operators.answer(caller()).expect("the first");
        assert_eq!(
            operators.answer(caller()).unwrap_err(),
            Unanswered::Busy,
            "the second operator is idle, but the station holds one at a time"
        );
    }

    #[tokio::test]
    async fn an_operator_who_goes_away_mid_conversation_frees_the_slot() {
        let mut operators = holding(1);
        let id = operators.attach(who("KZ2X"), terminal());
        operators.answer(caller()).expect("the operator is idle");

        operators.detach(id);
        assert_eq!(operators.attached(), 0);
        assert_eq!(
            operators.answer(caller()).unwrap_err(),
            Unanswered::Away,
            "a dropped terminal is not a conversation still running"
        );
    }

    #[tokio::test]
    async fn with_the_task_gone_nothing_is_attached_or_answered() {
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let operators = Operators { tx };
        assert_eq!(operators.attach(who("KZ2X"), terminal()).await, None);
        assert_eq!(operators.attached().await, 0);
        assert_eq!(operators.answer(caller()).await.unwrap_err(), Unanswered::Away);
        assert!(operators.typed(Id(1)).await.is_none());
    }

    #[tokio::test]
    async fn the_task_answers_for_the_terminals_it_keeps() {
        let operators = Operators::spawn(NonZeroUsize::MIN);
        assert_eq!(operators.attached().await, 0);
        let id = operators.attach(who("KZ2X"), terminal()).await.expect("the task is running");
        assert_eq!(operators.attached().await, 1);
        let answered = operators.answer(caller()).await.expect("idle");
        assert_eq!((answered.id, answered.who.as_str()), (id, "KZ2X"));
        assert!(operators.typed(id).await.is_some());
        operators.done(id).await;
        assert!(operators.typed(id).await.is_none());
        operators.detach(id).await;
        assert_eq!(operators.answer(caller()).await.unwrap_err(), Unanswered::Away);
    }
}
