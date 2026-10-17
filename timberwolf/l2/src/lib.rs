//! twl2 — link-layer framing: bit stream to/from frames.
//!
//! Pluggable frame decoders (HDLC, IEEE 802.15.4, IL2P) that consume
//! a bit stream and emit validated frame bytes. Payloads are opaque.

pub mod bits;
pub mod chase;
pub mod fcs;
pub mod fx25;
pub mod fx25_encode;
pub mod hdlc;
pub mod hdlc_encode;
pub mod ieee802154;
pub mod il2p;
pub mod il2p_encode;
pub mod rs;
