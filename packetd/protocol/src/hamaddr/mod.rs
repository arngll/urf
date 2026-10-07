//! ARNCE (Amateur Radio Numeric Callsign Encoding) address types.
//!
//! ARNCE encodes callsigns as compact numeric addresses using a base-40
//! character set.  Three characters pack into a 16-bit chunk; a full
//! callsign fits in 2–8 bytes (1–4 chunks).
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

pub use urf::types::arngll::{HamAddr, HamAddrError as Error, Kind};
