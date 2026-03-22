//! AX.25 frame types and field encodings.
//!
//! This module provides the building blocks for AX.25 frame parsing and
//! construction: control field encoding, protocol identifiers, frame
//! assembly, and digipeating logic.

pub mod frame;
pub use frame::{ControlField, DecodeError, Pid, SupervisoryKind, UnnumberedKind};
