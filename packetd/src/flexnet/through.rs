// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::oneshot;
use tracing::debug;
use urf::packet::wire::Settings;
use urf::station;
use urf_protocol::ax25::Pid;

use crate::pids::Carries;
use crate::session::{Attachment, Closed, Received, Request};
use crate::splice::{Answer, Side, Splice};
use crate::switch::Held;

pub(super) type Joined = Splice<FarEnd, FarEnd, Unanswered>;

pub(super) struct FarEnd(pub(super) station::Id);

impl Side for FarEnd {
    fn asks(&self, said: Received) -> Option<Request> {
        match said {
            Received::Data { pid, data } => Some(Request::Data { pid, data }),
            said => {
                debug!(from = %self.0, ?said, "FlexNet: not passed to the joined link");
                None
            }
        }
    }

    fn last_words(&self, why: Closed, was_up: bool) -> Option<Request> {
        let failed = matches!(
            why,
            Closed::Timeout
                | Closed::LinkFailure
                | Closed::FrameReject
                | Closed::NoLink
                | Closed::NoRoute
        );
        (was_up && failed).then(|| {
            let line = Bytes::from(format!("Link failure with {}\r", self.0));
            Request::Data { pid: Pid::NoLayer3, data: line }
        })
    }
}

pub(super) struct Unanswered {
    held: Held,
    abandoned: oneshot::Receiver<Closed>,
    attachment: Attachment,
}

impl Unanswered {
    pub(super) fn new(
        held: Held,
        abandoned: oneshot::Receiver<Closed>,
        attachment: Attachment,
    ) -> Self {
        Self { held, abandoned, attachment: attachment.carrying(Carries::Digipeated) }
    }

    pub(super) fn was_abandoned(&mut self) -> bool {
        self.abandoned.try_recv().is_ok()
    }

    pub(super) fn answer(self, answer: Answer) {
        match answer {
            Answer::Answered => {
                self.held.accept(Settings::default(), self.attachment);
            }
            Answer::Refused => drop(self.held),
            Answer::Absent => self.held.let_go(),
        }
    }
}
