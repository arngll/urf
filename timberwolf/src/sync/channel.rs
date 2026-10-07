// SPDX-License-Identifier: ISC

//! crossbeam's bounded channel as the loom models see it: the part of
//! its contract the daemon relies on — `send` waits while the channel
//! is full and fails once the receiver is gone, `recv` waits while it
//! is empty and fails once every sender is gone and it is drained —
//! built on loom's primitives, which crossbeam's own are not.

use std::collections::VecDeque;
use std::sync::Arc;

use loom::sync::{Condvar, Mutex};

struct State<T> {
    queue: VecDeque<T>,
    capacity: usize,
    senders: usize,
    receiving: bool,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

/// The sending half.
pub(crate) struct Sender<T>(Arc<Shared<T>>);

/// The receiving half.
pub(crate) struct Receiver<T>(Arc<Shared<T>>);

/// A channel holding at most `capacity` messages.
pub(crate) fn bounded<T>(capacity: usize) -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            queue: VecDeque::new(),
            capacity,
            senders: 1,
            receiving: true,
        }),
        changed: Condvar::new(),
    });
    (Sender(Arc::clone(&shared)), Receiver(shared))
}

/// A channel holding as many messages as are sent.
#[cfg(test)]
pub(crate) fn unbounded<T>() -> (Sender<T>, Receiver<T>) {
    bounded(usize::MAX)
}

impl<T> Sender<T> {
    pub(crate) fn send(&self, message: T) -> Result<(), crossbeam_channel::SendError<T>> {
        let mut state = self.0.state.lock().expect("the channel");
        while state.receiving && state.queue.len() >= state.capacity {
            state = self.0.changed.wait(state).expect("the channel");
        }
        if !state.receiving {
            return Err(crossbeam_channel::SendError(message));
        }
        state.queue.push_back(message);
        self.0.changed.notify_all();
        Ok(())
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.0.state.lock().expect("the channel").senders += 1;
        Self(Arc::clone(&self.0))
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.0.state.lock().expect("the channel").senders -= 1;
        self.0.changed.notify_all();
    }
}

impl<T> Receiver<T> {
    pub(crate) fn recv(&self) -> Result<T, crossbeam_channel::RecvError> {
        let mut state = self.0.state.lock().expect("the channel");
        loop {
            if let Some(message) = state.queue.pop_front() {
                self.0.changed.notify_all();
                return Ok(message);
            }
            if state.senders == 0 {
                return Err(crossbeam_channel::RecvError);
            }
            state = self.0.changed.wait(state).expect("the channel");
        }
    }

    /// The messages as they arrive, until every sender is gone.
    pub(crate) fn iter(&self) -> impl Iterator<Item = T> + '_ {
        std::iter::from_fn(|| self.recv().ok())
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.0.state.lock().expect("the channel").receiving = false;
        self.0.changed.notify_all();
    }
}
