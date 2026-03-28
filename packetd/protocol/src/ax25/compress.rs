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
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutputTooLarge => f.write_str("decompressed output exceeds size bound"),
            Self::DecompressFailed => f.write_str("zlib decompression failed"),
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
