//! AX.25 frame types and field encodings.
//!
//! This module provides the building blocks for AX.25 frame parsing and
//! construction: control field encoding, protocol identifiers, frame
//! assembly, and digipeating logic.

pub mod compress;
pub mod frame;
pub mod link;
pub mod n_n;
pub mod preempt;
pub mod segment;
// A transition consumes the state it leaves and may read nothing of
// it; that receiver is the point, so the lint that would drop it does
// not apply to the machine.
#[allow(clippy::unused_self)]
pub mod state;
pub mod timer;
pub(crate) mod tx_window;
pub(crate) mod xid;

#[cfg(test)]
mod connected_tests;
#[cfg(test)]
#[path = "paired/tests.rs"]
mod paired;
#[cfg(test)]
mod property_tests;

pub use frame::{
    Addressed, CommandResponse, ControlField, Error, Final, Frame, Modulus, Path, Pid, Poll,
    PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};
pub use state::Version;
