// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use urf_term::TtyWriter;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Slot(u64);

enum Call {
    Free,
    Talking { to_caller: TtyWriter, left: CancellationToken },
}

struct Open {
    to_operator: TtyWriter,
    call: Call,
}

pub(crate) struct Answered {
    pub(crate) slot: Slot,
    pub(crate) to_operator: TtyWriter,
    pub(crate) left: CancellationToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unanswered {
    Busy,
    Away,
    ShuttingDown,
}

struct Table {
    open: BTreeMap<Slot, Open>,
    next: u64,
    slots: NonZeroUsize,
    takes_calls: bool,
}

impl Table {
    fn new(slots: NonZeroUsize) -> Self {
        Self { open: BTreeMap::new(), next: 0, slots, takes_calls: true }
    }

    fn open(&mut self, to_operator: TtyWriter) -> Option<Slot> {
        if self.open.len() >= self.slots.get() {
            return None;
        }
        let slot = Slot(self.next);
        self.next += 1;
        self.open.insert(slot, Open { to_operator, call: Call::Free });
        Some(slot)
    }

    fn close(&mut self, slot: Slot) {
        if let Some(Open { call: Call::Talking { left, .. }, .. }) = self.open.remove(&slot) {
            left.cancel();
        }
    }

    fn answer(&mut self, to_caller: TtyWriter) -> Result<Answered, Unanswered> {
        if !self.takes_calls {
            return Err(Unanswered::ShuttingDown);
        }
        if self.open.is_empty() {
            return Err(Unanswered::Away);
        }
        let (slot, open) = self
            .open
            .iter_mut()
            .find(|(_, open)| matches!(open.call, Call::Free))
            .ok_or(Unanswered::Busy)?;
        let left = CancellationToken::new();
        open.call = Call::Talking { to_caller, left: left.clone() };
        Ok(Answered { slot: *slot, to_operator: open.to_operator.clone(), left })
    }

    fn typed(&self, slot: Slot) -> Option<TtyWriter> {
        match &self.open.get(&slot)?.call {
            Call::Talking { to_caller, .. } => Some(to_caller.clone()),
            Call::Free => None,
        }
    }

    fn done(&mut self, slot: Slot) {
        if let Some(open) = self.open.get_mut(&slot) {
            open.call = Call::Free;
        }
    }

    fn conversations(&self) -> Vec<[TtyWriter; 2]> {
        let ends = |open: &Open| match &open.call {
            Call::Talking { to_caller, .. } => Some([to_caller.clone(), open.to_operator.clone()]),
            Call::Free => None,
        };
        self.open.values().filter_map(ends).collect()
    }

    fn talking(&self) -> usize {
        self.open.values().filter(|open| matches!(open.call, Call::Talking { .. })).count()
    }
}

enum Command {
    Open { to_operator: TtyWriter, reply: oneshot::Sender<Option<Slot>> },
    Close(Slot),
    Answer { to_caller: TtyWriter, reply: oneshot::Sender<Result<Answered, Unanswered>> },
    Typed { slot: Slot, reply: oneshot::Sender<Option<TtyWriter>> },
    Done(Slot),
    Conversations(oneshot::Sender<Vec<[TtyWriter; 2]>>),
    TakeNoMore(oneshot::Sender<usize>),
}

#[derive(Clone)]
pub(crate) struct Slots {
    commands: mpsc::Sender<Command>,
    talking: watch::Receiver<usize>,
}

impl Slots {
    pub(crate) fn spawn(slots: NonZeroUsize) -> Self {
        let (commands, mut received) = mpsc::channel(64);
        let (counted, talking) = watch::channel(0);
        tokio::spawn(async move {
            let mut table = Table::new(slots);
            while let Some(command) = received.recv().await {
                match command {
                    Command::Open { to_operator, reply } => {
                        let _ = reply.send(table.open(to_operator));
                    }
                    Command::Close(slot) => table.close(slot),
                    Command::Answer { to_caller, reply } => {
                        let _ = reply.send(table.answer(to_caller));
                    }
                    Command::Typed { slot, reply } => {
                        let _ = reply.send(table.typed(slot));
                    }
                    Command::Done(slot) => table.done(slot),
                    Command::Conversations(reply) => {
                        let _ = reply.send(table.conversations());
                    }
                    Command::TakeNoMore(reply) => {
                        table.takes_calls = false;
                        let _ = reply.send(table.talking());
                    }
                }
                counted.send_replace(table.talking());
            }
        });
        Self { commands, talking }
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).await.ok()?;
        answer.await.ok()
    }

    pub(crate) async fn open(&self, to_operator: TtyWriter) -> Option<Slot> {
        self.ask(|reply| Command::Open { to_operator, reply }).await.flatten()
    }

    pub(crate) async fn close(&self, slot: Slot) {
        let _ = self.commands.send(Command::Close(slot)).await;
    }

    pub(crate) async fn answer(&self, to_caller: TtyWriter) -> Result<Answered, Unanswered> {
        self.ask(|reply| Command::Answer { to_caller, reply })
            .await
            .unwrap_or(Err(Unanswered::Away))
    }

    pub(crate) async fn typed(&self, slot: Slot) -> Option<TtyWriter> {
        self.ask(|reply| Command::Typed { slot, reply }).await.flatten()
    }

    pub(crate) async fn done(&self, slot: Slot) {
        let _ = self.commands.send(Command::Done(slot)).await;
    }

    pub(crate) async fn conversations(&self) -> Vec<[TtyWriter; 2]> {
        self.ask(Command::Conversations).await.unwrap_or_default()
    }

    pub(crate) async fn take_no_more(&self) -> usize {
        self.ask(Command::TakeNoMore).await.unwrap_or_default()
    }

    pub(crate) async fn last_is_over(&self) {
        let _ = self.talking.clone().wait_for(|&talking| talking == 0).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nowhere;

    impl urf_term::NetworkHandle for Nowhere {
        async fn write(&mut self, _: &[u8]) {}
        async fn flush(&mut self, done: oneshot::Sender<()>) {
            let _ = done.send(());
        }
        async fn set_mode(&mut self, _: urf_term::Mode) {}
    }

    fn caller() -> TtyWriter {
        let config = urf_term::Config {
            echo: None,
            line_ending: urf_term::LineEnding::Cr,
            mode: urf_term::Mode::Cooked,
            charset: urf_term::Charset::Ascii,
        };
        urf_term::spawn(config, Nowhere).1
    }

    fn slots(n: usize) -> Table {
        Table::new(NonZeroUsize::new(n).unwrap())
    }

    #[tokio::test]
    async fn with_nothing_connected_the_operator_is_away() {
        assert_eq!(slots(1).answer(caller()).err(), Some(Unanswered::Away));
    }

    #[tokio::test]
    async fn with_every_slot_taken_the_operator_is_busy_until_a_call_ends() {
        let mut table = slots(2);
        let one = table.open(caller()).unwrap();
        let two = table.open(caller()).unwrap();
        assert_eq!(table.open(caller()), None, "no more channels than slots");
        let first = table.answer(caller()).unwrap();
        let second = table.answer(caller()).unwrap();
        assert_eq!((first.slot, second.slot), (one, two));
        assert_eq!(table.answer(caller()).err(), Some(Unanswered::Busy));
        assert!(table.typed(one).is_some());
        table.done(one);
        assert!(table.typed(one).is_none(), "a free slot sends nowhere");
        assert_eq!(table.answer(caller()).unwrap().slot, one);
    }

    #[tokio::test]
    async fn a_channel_closed_mid_call_tells_the_call_and_leaves_the_operator_away() {
        let mut table = slots(1);
        let slot = table.open(caller()).unwrap();
        let answered = table.answer(caller()).unwrap();
        table.close(slot);
        assert!(answered.left.is_cancelled());
        assert_eq!(table.answer(caller()).err(), Some(Unanswered::Away));
        assert!(table.open(caller()).is_some(), "the slot is free to open again");
    }

    #[tokio::test]
    async fn the_task_answers_for_the_slots_it_keeps() {
        let slots = Slots::spawn(NonZeroUsize::MIN);
        assert_eq!(slots.answer(caller()).await.err(), Some(Unanswered::Away));
        let slot = slots.open(caller()).await.unwrap();
        assert_eq!(slots.open(caller()).await, None);
        assert_eq!(slots.answer(caller()).await.unwrap().slot, slot);
        assert!(slots.typed(slot).await.is_some());
        slots.done(slot).await;
        assert!(slots.typed(slot).await.is_none());
        slots.close(slot).await;
        assert_eq!(slots.answer(caller()).await.err(), Some(Unanswered::Away));
    }
}
