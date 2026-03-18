//! Reed-Solomon GF(2^8) codec stub for FX.25 / IL2P.
//!
//! All available Rust RS crates use fcr=0 (first consecutive root at alpha^0).
//! FX.25/CCSDS/Direwolf use fcr=1 (first root at alpha^1).
//! A custom implementation with configurable fcr is needed.
//!
//! TODO: implement RS encoder/decoder with fcr=1 support.
