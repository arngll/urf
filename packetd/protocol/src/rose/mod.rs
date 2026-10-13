//! ROSE — X.25 Packet Layer Protocol over AX.25.
//!
//! Implements packet parsing and encoding for the ROSE amateur radio
//! network protocol (PID 0x01).  ROSE uses ITU-T X.25 PLP adapted
//! for amateur radio, with 10-digit BCD addresses and virtual circuit
//! switching.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

pub mod access;
pub mod address;
pub mod facility;
pub mod neighbor;
pub mod packet;
#[cfg(test)]
mod property_tests;
pub mod route;
pub mod state;
