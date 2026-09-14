// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! LZMA compression/decompression wrapper for B2 forwarding.
//!
//! Thin wrapper around `lzma-rs`. B2 (Winlink) uses LZMA compression
//! for message bodies in FC (encapsulated) proposals.

use std::io::{self, Cursor, Write};

/// Compress data using LZMA.
pub fn lzma_compress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    lzma_rs::lzma_compress(&mut Cursor::new(data), &mut output)
        .map_err(|e| format!("LZMA compress failed: {e}"))?;
    Ok(output)
}

/// Decompress LZMA data with a size limit.
///
/// Decoding stops at the first byte past `max_size`, so neither the
/// output nor the decoder's dictionary grows beyond the limit.
pub fn lzma_decompress(data: &[u8], max_size: usize) -> Result<Vec<u8>, String> {
    let mut output = Bounded { out: Vec::new(), limit: max_size, exceeded: false };
    let options = lzma_rs::decompress::Options {
        memlimit: Some(max_size),
        ..lzma_rs::decompress::Options::default()
    };
    match lzma_rs::lzma_decompress_with_options(&mut Cursor::new(data), &mut output, &options) {
        Ok(()) => Ok(output.out),
        Err(_) if output.exceeded => Err(format!("decompressed size exceeds limit {max_size}")),
        Err(lzma_rs::error::Error::LzmaError(e)) if e.starts_with("exceeded memory limit") => {
            Err(format!("decompressed size exceeds limit {max_size}"))
        }
        Err(e) => Err(format!("LZMA decompress failed: {e}")),
    }
}

/// An output sink that refuses to grow past its limit.
struct Bounded {
    out: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.out.len() + buf.len() > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("decompressed size exceeds limit"));
        }
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_small() {
        let data = b"Hello, World! This is a test of LZMA compression.";
        let compressed = lzma_compress(data).unwrap();
        let decompressed = lzma_decompress(&compressed, 1024).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn roundtrip_empty() {
        let data = b"";
        let compressed = lzma_compress(data).unwrap();
        let decompressed = lzma_decompress(&compressed, 1024).unwrap();
        assert_eq!(decompressed, data.to_vec());
    }

    #[test]
    fn roundtrip_large() {
        let data: Vec<u8> = (0..10000).map(|i| (i % 256) as u8).collect();
        let compressed = lzma_compress(&data).unwrap();
        let decompressed = lzma_decompress(&compressed, 20000).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn bad_data_returns_error() {
        let result = lzma_decompress(&[0xFF, 0xFE, 0xFD], 1024);
        assert!(result.is_err());
    }

    #[test]
    fn size_limit_enforced() {
        let data = vec![0x42; 1000];
        let compressed = lzma_compress(&data).unwrap();
        assert_eq!(
            lzma_decompress(&compressed, 500),
            Err("decompressed size exceeds limit 500".to_owned())
        );
    }

    #[test]
    fn exactly_the_limit_is_allowed() {
        let data = vec![0x42; 500];
        let compressed = lzma_compress(&data).unwrap();
        assert_eq!(lzma_decompress(&compressed, 500), Ok(data));
    }

    #[test]
    fn a_bomb_is_refused_at_the_limit_not_after_inflating() {
        let data = vec![0u8; 4 * 1024 * 1024];
        let compressed = lzma_compress(&data).unwrap();
        assert_eq!(
            lzma_decompress(&compressed, 1024),
            Err("decompressed size exceeds limit 1024".to_owned())
        );
    }

    #[test]
    fn compresses_text() {
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(100);
        let compressed = lzma_compress(text.as_bytes()).unwrap();
        assert!(compressed.len() < text.len());
        let decompressed = lzma_decompress(&compressed, text.len() * 2).unwrap();
        assert_eq!(decompressed, text.as_bytes());
    }
}
