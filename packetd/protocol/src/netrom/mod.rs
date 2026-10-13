//! NET/ROM Layer 3/4 protocol.
//!
//! NET/ROM provides network-layer routing and transport-layer circuit
//! management over AX.25.  Sent in AX.25 frames with PID=0xCF.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

pub mod frame;
pub mod header;
pub mod inp3;
#[cfg(test)]
mod property_tests;
pub mod routing;
pub mod transport;
