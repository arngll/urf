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
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Decompression produced output exceeding the size bound.
    #[error("decompressed output exceeds size bound")]
    OutputTooLarge,
    /// Zlib decompression failed (corrupt data).
    #[error("zlib decompression failed")]
    DecompressFailed,
    /// Non-compressed PID while accumulating compressed fragments.
    #[error("non-compressed PID while accumulating compressed fragments")]
    Interleaving,
}

/// Compress data using zlib deflate.
///
/// Returns `Some(compressed)` if the compressed output is strictly smaller
/// than the input. Returns `None` if compression doesn't save space.
pub fn compress(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data).ok()?;
    let compressed = encoder.finish().ok()?;
    if compressed.len() < data.len() { Some(compressed) } else { None }
}

/// Decompress zlib-compressed data with bounded output.
///
/// Returns the decompressed bytes, or an error if decompression fails,
/// the stream is cut short, or the output exceeds `max_output` bytes.
pub(crate) fn decompress(data: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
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
        let ended = inflate_piece(&mut inflate, data, &mut out)?;
        if out.len() > max_output {
            return Err(Error::OutputTooLarge);
        }
        if ended {
            return Ok(out);
        }
    }
}

/// Inflate what `out` has room for, and say whether the stream ended.
///
/// `out` always has room, so a call that neither takes input nor gives
/// output has found the stream cut short.
fn inflate_piece(inflate: &mut Decompress, data: &[u8], out: &mut Vec<u8>) -> Result<bool, Error> {
    let before = (inflate.total_in(), inflate.total_out());
    let consumed = usize::try_from(before.0).expect("no more than the input holds");
    let status = inflate
        .decompress_vec(&data[consumed..], out, FlushDecompress::None)
        .map_err(|_| Error::DecompressFailed)?;
    match status {
        Status::StreamEnd => Ok(true),
        _ if (inflate.total_in(), inflate.total_out()) == before => Err(Error::DecompressFailed),
        _ => Ok(false),
    }
}

// =========================================================================
// CompressSession — compression layer above the state machine
// =========================================================================

use bytes::Bytes;
use urf_protocol::ax25::Pid;

/// Maximum accumulated compressed fragments before overflow.
const MAX_ACCUMULATE: usize = 65536;

const LINBPQ_INFLATES_AT_MOST: usize = 8192;

/// Compression session for a single AX.25 data link.
///
/// Sits between the upper protocol and the state machine.  The state
/// machine is compression-unaware — it just passes PIDs through.
/// This layer handles compress/decompress, batch assembly, and error
/// detection (interleaving, overflow, corrupt data).
#[derive(Debug, Clone, Default)]
pub struct CompressSession {
    /// Accumulated PID 0xF2 fragment data.
    buf: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Batch {
    pub writes: usize,
    pub frames: Vec<(Pid, Bytes)>,
}

/// Result of feeding a frame to the decompression side.
#[derive(Debug, PartialEq, Eq)]
pub enum DecompressResult {
    /// Normal frame — deliver the data as-is.
    Data(Bytes),
    /// Compressed batch complete — deliver the decompressed data.
    Decompressed(Pid, Bytes),
    /// Intermediate compressed fragment accumulated — no data to deliver yet.
    Accumulating,
    /// What the peer sent could not be read and is lost; the link
    /// stays up.
    Error(Error),
    /// The batch being put together is lost, cut off by this frame,
    /// which is delivered as `Data` would be.
    Abandoned {
        /// Why the batch is lost.
        lost: Error,
        /// The frame that cut it off.
        then: Bytes,
    },
}

impl CompressSession {
    /// Create a new session.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the session is currently accumulating compressed fragments.
    pub fn is_accumulating(&self) -> bool {
        !self.buf.is_empty()
    }

    pub fn pid_under_way(&self) -> Option<Pid> {
        if self.buf.is_empty() {
            return None;
        }
        let mut first = Vec::with_capacity(1);
        Decompress::new(true).decompress_vec(&self.buf, &mut first, FlushDecompress::None).ok()?;
        first.first().copied().map(Pid::from)
    }

    /// Clear accumulated state.  Call on disconnect, link reset, SABM.
    pub fn reset(&mut self) {
        self.buf.clear();
    }

    /// TX: prepare outbound data for transmission.
    ///
    /// Returns a [`Batch`] with each frame's `(pid, payload)` — the caller
    /// passes these to `on_data_request` or `tx_window.send`.
    pub fn compress_outbound(
        &self,
        pid: Pid,
        writes: &[impl AsRef<[u8]>],
        longest: usize,
        window: u8,
    ) -> Option<Batch> {
        if pid != Pid::NoLayer3 {
            return None;
        }
        let (writes, compressed) = as_many_as_fit(pid, writes, longest, window)?;
        let mut frames: Vec<_> = compressed
            .chunks(longest)
            .map(|piece| (Pid::CompressedMore, compressed.slice_ref(piece)))
            .collect();
        let (last, _) = frames.last_mut()?;
        *last = Pid::CompressedFinal;
        Some(Batch { writes, frames })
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
                        let pid = Pid::from(decompressed[0]);
                        DecompressResult::Decompressed(pid, Bytes::from(decompressed).slice(1..))
                    }
                    Err(e) => DecompressResult::Error(e),
                }
            }

            // Non-compressed PID while accumulating: the batch is cut
            // off and lost, and the frame is delivered.
            _ if !self.buf.is_empty() => {
                self.buf.clear();
                DecompressResult::Abandoned { lost: Error::Interleaving, then: data }
            }

            // Normal frame, no pending batch.
            _ => DecompressResult::Data(data),
        }
    }
}

fn as_many_as_fit(
    pid: Pid,
    writes: &[impl AsRef<[u8]>],
    longest: usize,
    window: u8,
) -> Option<(usize, Bytes)> {
    // Prepend original PID byte before compressing.
    let mut plaintext = vec![u8::from(pid)];
    let mut fits = None;
    for (before, write) in writes.iter().enumerate() {
        plaintext.extend_from_slice(write.as_ref());
        if plaintext.len() > LINBPQ_INFLATES_AT_MOST {
            break;
        }
        let Some(compressed) = compress(&plaintext) else {
            continue;
        };
        if compressed.len().div_ceil(longest) > usize::from(window) {
            break;
        }
        fits = Some((before + 1, Bytes::from(compressed)));
    }
    fits
}

#[cfg(test)]
mod tests;
