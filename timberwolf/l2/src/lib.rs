//! twl2 — link-layer framing: bit stream to/from frames.
//!
//! Pluggable frame decoders (HDLC, IEEE 802.15.4, IL2P) that consume
//! a bit stream and emit validated frame bytes. Payloads are opaque.

/// A decoded frame with optional FEC statistics.
///
/// All L2 decoders produce types implementing this trait.  The
/// processing loop can handle any frame type uniformly — extracting
/// payload data and FEC metrics through this interface.
pub trait DecodedFrame {
    /// The decoded payload bytes.
    fn data(&self) -> &[u8];

    /// Number of RS symbol errors corrected by FEC (0 for HDLC).
    fn rs_corrections(&self) -> usize {
        0
    }
}

/// Implement DecodedFrame for Bytes (HDLC, 802.15.4 — no FEC stats).
impl DecodedFrame for bytes::Bytes {
    fn data(&self) -> &[u8] {
        self.as_ref()
    }
}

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
