//! ARNCE (Amateur Radio Numeric Callsign Encoding) address types.
//!
//! ARNCE encodes callsigns as compact numeric addresses using a base-40
//! character set.  Three characters pack into a 16-bit chunk; a full
//! callsign fits in 2–8 bytes (1–4 chunks).
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

pub mod eui;
pub mod ham_addr;
pub mod ham_char;
pub use eui::{Eui48, Eui64};
pub use ham_addr::{HamAddr, Kind};
pub use ham_char::{Chunk, HamChar};
