//! ARNGLL link-layer frame types.
//!
//! ARNGLL frames use HamAddr addresses and a two-byte Frame Control Field (FCF)
//! encoding version, frame type, address lengths, and optional fields.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

pub mod beacon;
pub mod counter;
pub mod frame;
pub mod hello;
#[cfg(test)]
mod property_tests;
pub mod relay;
pub mod retry;
pub mod security;
pub use frame::{Direction, Error, FrameInfo, FrameType, KeyId, MicLen, NetworkId, Security};
