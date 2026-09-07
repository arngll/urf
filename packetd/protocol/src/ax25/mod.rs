//! AX.25 frame types and field encodings.
//!
//! This module provides the building blocks for AX.25 frame parsing and
//! construction: control field encoding, protocol identifiers, frame
//! assembly, and digipeating logic.

pub mod compress;
pub mod digipeat;
pub mod frame;
pub mod link;
pub(crate) mod recv_window;
pub mod segment;
pub mod state;
pub mod timer;
pub(crate) mod tx_window;
pub mod xid;

#[cfg(test)]
mod proptest_connected;

pub use frame::{
    Addressed, CommandResponse, ControlDecodeError, ControlField, Error, Final, Frame, Modulus,
    Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};
pub use state::VersionOverride;
