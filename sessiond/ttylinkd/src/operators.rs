// SPDX-License-Identifier: MIT

//! Who is at the keyboard, and whether they can be put on the air.
//!
//! Design: [keyboard-to-keyboard](/docs/design/keyboard-to-keyboard.md)
//!
//! An operator attaches a terminal and is then idle or in a
//! conversation.  A call reaches an idle one, or it does not, and the
//! difference is what the caller is told: the operator is busy, or
//! nobody is home.  The owner ruled that one in the middle of
//! something is not asked at all.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use tokio::sync::mpsc;
use usrv::protocol::transport::Sender;

/// Names one attached terminal.
pub type Id = u64;

/// What an attached operator's terminal is reached by.
#[derive(Debug, Clone)]
pub struct Attached {
    /// What to write to their terminal.
    pub to_terminal: mpsc::Sender<Bytes>,
    /// Whether they are already in a conversation.
    busy: bool,
    /// Where what they type goes, while they are in one.
    to_caller: Option<Sender>,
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

/// The operators attached to this station.
#[derive(Clone, Default)]
pub struct Operators {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    attached: BTreeMap<Id, Attached>,
    next: Id,
    /// How many conversations are running.
    talking: usize,
    /// How many this station holds at once.
    at_once: usize,
}

impl Operators {
    /// A station that holds `at_once` conversations.
    pub fn new(at_once: usize) -> Self {
        Self { inner: Arc::new(Mutex::new(Inner { at_once, ..Inner::default() })) }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An operator attached a terminal; the name it is known by.
    pub fn attach(&self, to_terminal: mpsc::Sender<Bytes>) -> Id {
        let mut held = self.held();
        let id = held.next;
        held.next += 1;
        held.attached.insert(id, Attached { to_terminal, busy: false, to_caller: None });
        id
    }

    /// An operator's terminal went away.
    pub fn detach(&self, id: Id) {
        let mut held = self.held();
        if let Some(gone) = held.attached.remove(&id)
            && gone.busy
        {
            held.talking -= 1;
        }
    }

    /// How many terminals are attached.
    pub fn attached(&self) -> usize {
        self.held().attached.len()
    }

    /// Take an idle operator for a call, or say why not.
    ///
    /// Taking marks them busy, so two calls arriving together do not
    /// both reach the same operator.
    pub fn answer(&self) -> Result<(Id, Attached), Unanswered> {
        let mut held = self.held();
        if held.attached.is_empty() {
            return Err(Unanswered::Away);
        }
        if held.talking >= held.at_once {
            return Err(Unanswered::Busy);
        }
        let free = held.attached.iter().find(|(_, a)| !a.busy).map(|(id, _)| *id);
        let Some(id) = free else {
            return Err(Unanswered::Busy);
        };
        held.talking += 1;
        let attached = held.attached.get_mut(&id).expect("just found");
        attached.busy = true;
        Ok((id, attached.clone()))
    }

    /// Where what this operator types goes, once a call is up.
    pub fn talking(&self, id: Id, to_caller: Sender) {
        if let Some(attached) = self.held().attached.get_mut(&id) {
            attached.to_caller = Some(to_caller);
        }
    }

    /// Where what this operator just typed should go, if anywhere.
    ///
    /// Nowhere when no call is up: what an operator types to an
    /// empty room is theirs.
    pub fn typed(&self, id: Id) -> Option<Sender> {
        self.held().attached.get(&id).and_then(|a| a.to_caller.clone())
    }

    /// A conversation ended; the operator is idle again.
    pub fn done(&self, id: Id) {
        let mut held = self.held();
        if let Some(attached) = held.attached.get_mut(&id)
            && attached.busy
        {
            attached.busy = false;
            attached.to_caller = None;
            held.talking -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal() -> mpsc::Sender<Bytes> {
        mpsc::channel(4).0
    }

    #[test]
    fn a_call_reaching_an_empty_shack_is_told_nobody_is_home() {
        let operators = Operators::new(1);
        assert_eq!(operators.answer().unwrap_err(), Unanswered::Away);
    }

    #[test]
    fn a_call_reaching_the_one_operator_who_is_talking_is_told_they_are_busy() {
        let operators = Operators::new(1);
        operators.attach(terminal());

        let (id, _) = operators.answer().expect("the operator is idle");
        assert_eq!(
            operators.answer().unwrap_err(),
            Unanswered::Busy,
            "someone is home, which is not the same as nobody being here"
        );

        operators.done(id);
        assert!(operators.answer().is_ok(), "and idle again once it ends");
    }

    #[test]
    fn a_second_operator_takes_the_second_call() {
        let operators = Operators::new(2);
        operators.attach(terminal());
        operators.attach(terminal());

        let (first, _) = operators.answer().expect("one");
        let (second, _) = operators.answer().expect("the other");
        assert_ne!(first, second, "a call does not reach an operator twice");
        assert_eq!(
            operators.answer().unwrap_err(),
            Unanswered::Busy,
            "and both being busy is busy"
        );
    }

    #[test]
    fn a_station_holds_no_more_at_once_than_it_said() {
        let operators = Operators::new(1);
        operators.attach(terminal());
        operators.attach(terminal());

        operators.answer().expect("the first");
        assert_eq!(
            operators.answer().unwrap_err(),
            Unanswered::Busy,
            "the second operator is idle, but the station holds one at a time"
        );
    }

    #[test]
    fn an_operator_who_goes_away_mid_conversation_frees_the_slot() {
        let operators = Operators::new(1);
        let id = operators.attach(terminal());
        operators.answer().expect("the operator is idle");

        operators.detach(id);
        assert_eq!(operators.attached(), 0);
        assert_eq!(
            operators.answer().unwrap_err(),
            Unanswered::Away,
            "a dropped terminal is not a conversation still running"
        );
    }
}
