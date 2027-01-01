// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::Instant;

use tokio::sync::mpsc;
use urf::ax25::codec::{Addressed, CommandResponse, Frame};
use urf::packet::link::Reception;
use urf_protocol::ax25::{ControlField, Modulus, UnnumberedKind};

use crate::switch::LinkKey;
use crate::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Question {
    Test,
    Xid,
}

impl Question {
    fn is_answered_by(self, frame: &Frame) -> bool {
        let ControlField::U { kind, poll_final } = frame.control() else {
            return false;
        };
        let is_final_response =
            poll_final.is_set() && frame.command_response() == CommandResponse::Response;
        match self {
            Self::Test => kind == UnnumberedKind::Test && is_final_response,
            Self::Xid => match kind {
                UnnumberedKind::Xid => is_final_response,
                UnnumberedKind::Dm => poll_final.is_set(),
                UnnumberedKind::Frmr => true,
                _ => false,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answer {
    pub(crate) frame: Frame,
    pub(crate) reception: Option<Reception>,
    pub(crate) at: Instant,
}

struct Waiting {
    question: Question,
    heard: Option<mpsc::Sender<Answer>>,
}

#[derive(Default)]
pub(crate) struct Answers {
    waiting: Mutex<BTreeMap<LinkKey, Waiting>>,
}

impl Answers {
    pub(crate) fn expect(&self, key: LinkKey, question: Question) -> Option<Awaiting<'_>> {
        let mut waiting = self.lock();
        if waiting.contains_key(&key) {
            return None;
        }
        let (heard, hears) = mpsc::channel(1);
        waiting.insert(key, Waiting { question, heard: Some(heard) });
        Some(Awaiting { answers: self, key, hears })
    }

    pub(crate) fn heard(
        &self,
        key: &LinkKey,
        frame: &Addressed,
        reception: Option<Reception>,
        at: Instant,
    ) -> bool {
        let waiting = self.lock();
        let Some(Waiting { question, heard: Some(heard) }) = waiting.get(key) else {
            return false;
        };
        let Ok(frame) = frame.clone().into_frame(Modulus::Mod8) else {
            return false;
        };
        if !question.is_answered_by(&frame) {
            return false;
        }
        let _ = heard.try_send(Answer { frame, reception, at });
        true
    }

    pub(crate) fn leave_xid_to_link(&self, key: &LinkKey) {
        if let Some(waiting) = self.lock().get_mut(key)
            && waiting.question == Question::Xid
        {
            waiting.heard = None;
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<LinkKey, Waiting>> {
        self.waiting.lock()
    }
}

pub(crate) struct Awaiting<'a> {
    answers: &'a Answers,
    key: LinkKey,
    hears: mpsc::Receiver<Answer>,
}

impl Awaiting<'_> {
    pub(crate) async fn answer(&mut self) -> Option<Answer> {
        self.hears.recv().await
    }
}

impl Drop for Awaiting<'_> {
    fn drop(&mut self) {
        self.answers.lock().remove(&self.key);
    }
}

#[cfg(test)]
mod tests;
