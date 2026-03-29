//! Zlib compression for AX.25 data links (BPQ-compatible).
//!
//! Per-batch deflate/inflate with bounded output. Each batch is
//! independently compressed — no persistent dictionary across batches.

use flate2::Compression;
use flate2::write::{ZlibDecoder, ZlibEncoder};
use std::io::Write;

/// Maximum decompressed output size (defense against decompression bombs).
#[allow(dead_code)] // Callers arrive with RX decompression (ukza-96w.7).
pub(crate) const MAX_DECOMPRESS_OUTPUT: usize = 65536;

/// Compression error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Decompression produced output exceeding the size bound.
    OutputTooLarge,
    /// Zlib decompression failed (corrupt data).
    DecompressFailed,
    /// Non-compressed PID while accumulating compressed fragments.
    Interleaving,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutputTooLarge => f.write_str("decompressed output exceeds size bound"),
            Self::DecompressFailed => f.write_str("zlib decompression failed"),
            Self::Interleaving => {
                f.write_str("non-compressed PID while accumulating compressed fragments")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Compress data using zlib deflate.
///
/// Returns `Some(compressed)` if the compressed output is strictly smaller
/// than the input. Returns `None` if compression doesn't save space.
pub fn compress(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data).ok()?;
    let compressed = encoder.finish().ok()?;
    if compressed.len() < data.len() {
        Some(compressed)
    } else {
        None
    }
}

/// Decompress zlib-compressed data with bounded output.
///
/// Returns the decompressed bytes, or an error if decompression fails
/// or the output exceeds `max_output` bytes.
pub fn decompress(data: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    let mut decoder = ZlibDecoder::new(Vec::new());
    decoder
        .write_all(data)
        .map_err(|_| Error::DecompressFailed)?;
    let decompressed = decoder.finish().map_err(|_| Error::DecompressFailed)?;
    if decompressed.len() > max_output {
        return Err(Error::OutputTooLarge);
    }
    Ok(decompressed)
}

// =========================================================================
// CompressSession — compression layer above the state machine
// =========================================================================

use super::frame::Pid;
use bytes::Bytes;

/// Maximum accumulated compressed fragments before overflow.
const MAX_ACCUMULATE: usize = 65536;

/// Compression session for a single AX.25 data link.
///
/// Sits between the upper protocol and the state machine.  The state
/// machine is compression-unaware — it just passes PIDs through.
/// This layer handles compress/decompress, batch assembly, and error
/// detection (interleaving, overflow, corrupt data).
#[derive(Debug, Clone)]
pub struct CompressSession {
    /// Accumulated PID 0xF2 fragment data.
    buf: Vec<u8>,
    /// Whether compression was negotiated for this link.
    enabled: bool,
    /// Maximum I-field length (for checking compressed output fits).
    max_info_len: u16,
}

/// Result of feeding a frame to the decompression side.
#[derive(Debug, PartialEq, Eq)]
pub enum DecompressResult {
    /// Normal frame — deliver the data as-is.
    Data(Bytes),
    /// Compressed batch complete — deliver the decompressed data.
    Decompressed(Bytes),
    /// Intermediate compressed fragment accumulated — no data to deliver yet.
    Accumulating,
    /// Unrecoverable compression error — caller must reset the connection.
    Error(Error),
}

impl CompressSession {
    /// Create a new session.
    pub fn new(enabled: bool, max_info_len: u16) -> Self {
        Self {
            buf: Vec::new(),
            enabled,
            max_info_len,
        }
    }

    /// Create a disabled session (no compression).
    pub fn disabled() -> Self {
        Self::new(false, 256)
    }

    /// Whether the session is currently accumulating compressed fragments.
    pub fn is_accumulating(&self) -> bool {
        !self.buf.is_empty()
    }

    /// Clear accumulated state.  Call on disconnect, link reset, SABM.
    pub fn reset(&mut self) {
        self.buf.clear();
    }

    /// TX: prepare outbound data for transmission.
    ///
    /// Returns `(pid, payload)` — the caller passes these to
    /// `on_data_request` or `tx_window.send`.
    pub fn compress_outbound(&self, data: &[u8]) -> (Pid, Bytes) {
        if !self.enabled {
            return (Pid::NoLayer3, Bytes::copy_from_slice(data));
        }
        // Prepend original PID byte before compressing.
        let mut plaintext = vec![Pid::NoLayer3.to_byte()];
        plaintext.extend_from_slice(data);
        match compress(&plaintext) {
            Some(compressed) if compressed.len() <= self.max_info_len as usize => {
                (Pid::CompressedFinal, Bytes::from(compressed))
            }
            _ => (Pid::NoLayer3, Bytes::copy_from_slice(data)),
        }
    }

    /// RX: process a frame delivered by `take_rx_data`.
    ///
    /// The caller feeds `(pid, data)` from `Connected::take_rx_data`.
    /// Returns what to do with the result.
    pub fn decompress_inbound(&mut self, pid: Pid, data: Bytes) -> DecompressResult {
        match pid {
            Pid::CompressedMore => {
                if self.buf.len() + data.len() > MAX_ACCUMULATE {
                    self.buf.clear();
                    return DecompressResult::Error(Error::OutputTooLarge);
                }
                self.buf.extend_from_slice(&data);
                DecompressResult::Accumulating
            }

            Pid::CompressedFinal => {
                self.buf.extend_from_slice(&data);
                let compressed = std::mem::take(&mut self.buf);
                match decompress(&compressed, MAX_DECOMPRESS_OUTPUT) {
                    Ok(decompressed) if decompressed.is_empty() => {
                        DecompressResult::Error(Error::DecompressFailed)
                    }
                    Ok(decompressed) => {
                        // First byte is original PID — strip it.
                        DecompressResult::Decompressed(Bytes::from(decompressed[1..].to_vec()))
                    }
                    Err(e) => DecompressResult::Error(e),
                }
            }

            // Non-compressed PID while accumulating: interleaving.
            _ if !self.buf.is_empty() => {
                self.buf.clear();
                DecompressResult::Error(Error::Interleaving)
            }

            // Normal frame, no pending batch.
            _ => DecompressResult::Data(data),
        }
    }
}

/// Interleaving error — non-compressed PID while accumulating compressed fragments.
impl Error {
    /// True if this error requires connection reset.
    pub fn requires_reset(&self) -> bool {
        true // all compression errors require reset
    }
}

// Extend the Error enum with Interleaving variant.
// (Needs to be added to the enum definition above.)

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_compressible_data() {
        let data = b"hello world hello world hello world hello world hello world";
        let compressed = compress(data).expect("should compress");
        assert!(compressed.len() < data.len());
        let decompressed = decompress(&compressed, MAX_DECOMPRESS_OUTPUT).unwrap();
        assert_eq!(&decompressed, data);
    }

    #[test]
    fn incompressible_returns_none() {
        // Random-ish bytes that won't compress well.
        let data: Vec<u8> = (0..64).collect();
        assert!(compress(&data).is_none());
    }

    #[test]
    fn empty_input_roundtrip() {
        let compressed = compress(b"").unwrap_or_else(|| {
            // Empty might not compress smaller, but should still decompress.
            let mut e = ZlibEncoder::new(Vec::new(), Compression::best());
            e.write_all(b"").unwrap();
            e.finish().unwrap()
        });
        let decompressed = decompress(&compressed, MAX_DECOMPRESS_OUTPUT).unwrap();
        assert!(decompressed.is_empty());
    }

    #[test]
    fn decompress_output_bound() {
        // Compress a large payload, then try to decompress with a tiny bound.
        let data = vec![b'A'; 1024];
        let compressed = compress(&data).expect("repetitive data compresses");
        assert_eq!(decompress(&compressed, 10), Err(Error::OutputTooLarge));
    }

    #[test]
    fn decompress_corrupt_data() {
        assert_eq!(
            decompress(&[0xFF, 0xFE, 0xFD], MAX_DECOMPRESS_OUTPUT),
            Err(Error::DecompressFailed),
        );
    }
}
