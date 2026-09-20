//! Zlib compression for AX.25 data links (BPQ-compatible).
//!
//! Per-batch deflate/inflate with bounded output. Each batch is
//! independently compressed — no persistent dictionary across batches.

use flate2::Compression;
use flate2::write::ZlibEncoder;
use flate2::{Decompress, FlushDecompress, Status};
use std::io::Write;

/// Maximum decompressed output size (defense against decompression bombs).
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
/// Returns the decompressed bytes, or an error if decompression fails,
/// the stream is cut short, or the output exceeds `max_output` bytes.
pub fn decompress(data: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    // The output grows a piece at a time and stops one byte past the
    // bound, so a stream that would inflate past it is stopped there
    // rather than held in full and measured.  Inflating by hand, with
    // the stream's own end awaited, is what tells a stream cut short
    // from one that ended: both of flate2's decoders hand back what
    // they have when the input runs out.
    const PIECE: usize = 4096;
    let mut inflate = Decompress::new(true);
    let mut out = Vec::new();
    loop {
        if out.len() == out.capacity() {
            out.reserve_exact((max_output + 1 - out.len()).min(PIECE));
        }
        let consumed = usize::try_from(inflate.total_in()).expect("no more than the input holds");
        let status = inflate
            .decompress_vec(&data[consumed..], &mut out, FlushDecompress::Finish)
            .map_err(|_| Error::DecompressFailed)?;
        if out.len() > max_output {
            return Err(Error::OutputTooLarge);
        }
        match status {
            Status::StreamEnd => return Ok(out),
            Status::Ok => {}
            Status::BufError => return Err(Error::DecompressFailed),
        }
    }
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
                // The last piece is bounded as the rest were.
                if self.buf.len() + data.len() > MAX_ACCUMULATE {
                    self.buf.clear();
                    return DecompressResult::Error(Error::OutputTooLarge);
                }
                self.buf.extend_from_slice(&data);
                let compressed = std::mem::take(&mut self.buf);
                match decompress(&compressed, MAX_DECOMPRESS_OUTPUT) {
                    Ok(decompressed) if decompressed.is_empty() => {
                        DecompressResult::Error(Error::DecompressFailed)
                    }
                    Ok(decompressed) => {
                        // First byte is original PID — strip it.
                        DecompressResult::Decompressed(Bytes::from(decompressed).slice(1..))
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
    fn a_final_piece_past_the_accumulate_limit_is_refused() {
        // The pieces before the last are bounded as they accumulate;
        // the last was appended unchecked, so a peer could make the
        // buffer one piece bigger than the limit says (ukza-1nl.4).
        let mut session = CompressSession::new(true, 256);
        let up_to_the_limit = Bytes::from(std::vec![0u8; MAX_ACCUMULATE]);
        assert!(matches!(
            session.decompress_inbound(Pid::CompressedMore, up_to_the_limit),
            DecompressResult::Accumulating
        ));
        assert!(matches!(
            session.decompress_inbound(Pid::CompressedFinal, Bytes::from_static(&[0])),
            DecompressResult::Error(Error::OutputTooLarge)
        ));
    }

    #[test]
    fn decompress_output_bound() {
        // Compress a large payload, then try to decompress with a tiny bound.
        let data = vec![b'A'; 1024];
        let compressed = compress(&data).expect("repetitive data compresses");
        assert_eq!(decompress(&compressed, 10), Err(Error::OutputTooLarge));
    }

    #[test]
    fn a_stream_that_inflates_to_exactly_the_bound_is_taken() {
        let data = std::vec![b'A'; 1024];
        let compressed = compress(&data).expect("repetitive data compresses");
        assert_eq!(decompress(&compressed, 1024), Ok(data));
        assert_eq!(decompress(&compressed, 1023), Err(Error::OutputTooLarge));
    }

    #[test]
    fn a_stream_cut_short_is_an_error_not_a_shorter_answer() {
        let data = std::vec![b'A'; 1024];
        let compressed = compress(&data).expect("repetitive data compresses");
        let cut = &compressed[..compressed.len() / 2];
        assert_eq!(
            decompress(cut, MAX_DECOMPRESS_OUTPUT),
            Err(Error::DecompressFailed),
            "reading to the bound must still notice the stream never ended"
        );
    }

    #[test]
    fn decompress_corrupt_data() {
        assert_eq!(
            decompress(&[0xFF, 0xFE, 0xFD], MAX_DECOMPRESS_OUTPUT),
            Err(Error::DecompressFailed),
        );
    }
}
