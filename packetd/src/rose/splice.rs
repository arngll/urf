// SPDX-License-Identifier: ISC

//! A user's AX.25 link spliced to a ROSE call (W2VY, "The
//! ROSE X.25 Packet Switch", 1989, Addressing, USERPORT;
//! `docs/packetd/formal/rose_splice.tla`).
//!
//! The user's link's end comes from the switch, and the call's from the
//! ROSE thread's own serving of it.  So a slow side is slowed the way a
//! slow client is, the call's far end told RNR and the user's link its
//! receiver busy.  A call put through to a user is held unanswered until
//! the link to the user is up, and cleared if it never comes up.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), rose.

use bytes::Bytes;
use protocol::rose::qualified::{Carried, Qualified};
use tracing::debug;
use urf::rose::codec::packet::{Cause, ResetCause};
use urf::station;
use urf_protocol::ax25::Pid;

use super::{CallKey, Setting};
use crate::served::Held;
use crate::session::{self, Received, Request};
use crate::splice::Side;

/// A user's link and a ROSE call, spliced.
pub(super) type Splice = crate::splice::Splice<RoseCall, UserLink, Unanswered>;

pub(super) struct RoseCall {
    placed_to: Option<station::Id>,
    resets_link: bool,
}

impl RoseCall {
    pub(super) fn placed(called: station::Id, resets_link: bool) -> Self {
        Self { placed_to: Some(called), resets_link }
    }

    pub(super) fn held(resets_link: bool) -> Self {
        Self { placed_to: None, resets_link }
    }
}

impl Side for RoseCall {
    fn asks(&self, said: Received) -> Option<Request> {
        match said {
            Received::Reset(_) | Received::Lost(_) | Received::Dropped { .. }
                if !self.resets_link =>
            {
                debug!(
                    ?said,
                    "ROSE: a call was reset; its user's link is left as it is (user-link-resets #false)"
                );
                None
            }
            said => asked_of_the_other(said),
        }
    }

    fn last_words(&self, why: session::Closed, was_up: bool) -> Option<Request> {
        let unplaced = self.placed_to.filter(|_| !was_up);
        unplaced.zip(reason(why)).map(|(called, why)| failure(called, why))
    }
}

pub(super) struct UserLink;

impl Side for UserLink {
    fn asks(&self, said: Received) -> Option<Request> {
        asked_of_the_other(said)
    }

    fn last_words(&self, _why: session::Closed, _was_up: bool) -> Option<Request> {
        None
    }
}

pub(super) enum Unanswered {
    Call(CallKey),
    Here(Held<Setting>),
}

fn asked_of_the_other(said: Received) -> Option<Request> {
    match said {
        Received::Data { pid, data } => Some(across(pid, data)),
        Received::Qualified(data) => carried(data),
        Received::Reset(why) => Some(reset(why)),
        Received::Lost(_) | Received::Dropped { .. } => Some(reset_for_a_loss()),
        Received::Interrupt(data) => {
            debug!(?data, "ROSE: an interrupt for a user, whose link has none; dropped");
            None
        }
        Received::Progress(_) | Received::Connected(_) | Received::Closed(_) => None,
    }
}

fn reset(why: session::Reset) -> Request {
    match why {
        session::Reset::Rose { cause, diagnostic } => Request::reset(cause, diagnostic),
        session::Reset::Remote => Request::reset(ResetCause::DteOriginated, 0),
        session::Reset::FrameReject => reset_for_a_loss(),
    }
}

fn reset_for_a_loss() -> Request {
    Request::reset(ResetCause::RemoteProcedure, 0)
}

fn across(pid: Pid, data: Bytes) -> Request {
    match pid {
        Pid::NoLayer3 => Request::Data { pid, data },
        _ => Request::Qualified(Carried { pid, data }.encode()),
    }
}

fn carried(data: Bytes) -> Option<Request> {
    match Qualified::parse(data) {
        Qualified::Carried(Carried { pid, data }) => Some(Request::Data { pid, data }),
        Qualified::Other(data) => {
            debug!(
                len = data.len(),
                "ROSE: Qualified data for a user that carries no PID; dropped"
            );
            None
        }
    }
}

fn reason(why: session::Closed) -> Option<String> {
    use session::Closed;
    let cause = match why {
        Closed::Timeout => return Some("timed out".to_owned()),
        Closed::NoRoute => Cause::NotObtainable,
        Closed::LinkFailure => Cause::OutOfOrder,
        Closed::Busy | Closed::NoRoom => Cause::NetworkCongestion,
        Closed::Cleared { cause, local, .. } if !local || cause == Cause::OutOfOrder => cause,
        Closed::Normal
        | Closed::Local
        | Closed::NoLink
        | Closed::Cleared { .. }
        | Closed::Reset
        | Closed::FrameReject
        | Closed::Idle
        | Closed::DaemonShutdown
        | Closed::InternodeLink
        | Closed::AlreadyLinked => return None,
    };
    Some(cause.to_string())
}

/// The line a user whose call through this switch was not put through
/// is told before its link comes down, naming the station it called
/// and why, as a node tells a connect that failed (LinBPQ's "*** Failure
/// with").
fn failure(called: station::Id, why: impl std::fmt::Display) -> Request {
    let line = Bytes::from(format!("*** Failure with {called}: {why}\r"));
    Request::Data { pid: Pid::NoLayer3, data: line }
}
