//! AX.25 frame types and field encodings.
//!
//! This module provides the building blocks for AX.25 frame parsing and
//! construction: control field encoding, protocol identifiers, frame
//! assembly, and digipeating logic.

pub mod digipeat;
pub mod frame;
pub mod link;
#[allow(dead_code)] // Wired into Connected in upcoming commit.
pub(crate) mod outbox;
pub(crate) mod recv_window;
pub mod state;
pub mod timer;
#[allow(dead_code)] // Callers arrive with state machine XID integration.
pub mod xid;

#[cfg(test)]
mod proptest_connected;

pub use frame::{
    CommandResponse, ControlDecodeError, ControlField, Error, Final, Frame, Modulus, Pid, Poll,
    PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};
pub use state::VersionOverride;
