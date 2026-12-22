//! Link-layer framing.
//!
//! Contains encoders and decoders for HDLC, FX.25, IL2P and IEEE 802.15.4.
//! The decoders take received bits (bytes, for 802.15.4) and return the
//! contents of valid frames, which this crate does not interpret.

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
