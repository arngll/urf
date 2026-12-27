//! Frame collision detection.
//!
//! Detects when two different frames are decoded in quick succession,
//! indicating that their transmissions overlapped on the air.  This
//! happens when two stations transmit simultaneously (hidden terminal
//! problem, broken carrier sense, etc.).
//!
//! The detector uses a simple timing heuristic: if two different frames
//! arrive within a window shorter than the minimum frame duration, they
//! likely collided.

/// Minimum inter-frame gap (ns) below which we declare a collision.
/// 50ms is a reasonable default for 1200 baud.
const MIN_GAP_NS: u64 = 50_000_000;

#[derive(Clone, Copy)]
pub struct Frame {
    pub timestamp_ns: i64,
    hash: u64,
}

impl Frame {
    pub fn new(timestamp_ns: i64, payload: &[u8]) -> Self {
        Self { timestamp_ns, hash: simple_hash(payload) }
    }

    pub fn collided_with(&self, last: &Self) -> bool {
        self.hash != last.hash && self.timestamp_ns.abs_diff(last.timestamp_ns) < MIN_GAP_NS
    }
}

/// Simple non-cryptographic hash for frame identity comparison.
fn simple_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325; // FNV offset basis
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3); // FNV prime
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_collision_with_gap() {
        // Two frames 100ms apart — no collision.
        let first = Frame::new(0, b"frame1");
        let second = Frame::new(100_000_000, b"frame2");
        assert!(!second.collided_with(&first));
    }

    #[test]
    fn collision_when_close() {
        // Two different frames 10ms apart — collision.
        let first = Frame::new(0, b"frame1");
        let second = Frame::new(10_000_000, b"frame2");
        assert!(second.collided_with(&first));
    }

    #[test]
    fn frames_50_ms_apart_did_not_collide() {
        let first = Frame::new(0, b"frame1");
        assert!(Frame::new(49_999_999, b"frame2").collided_with(&first));
        assert!(!Frame::new(50_000_000, b"frame2").collided_with(&first));
    }

    #[test]
    fn no_collision_for_same_frame() {
        // Same frame content close together — dedup, not collision.
        let first = Frame::new(0, b"same");
        let second = Frame::new(5_000_000, b"same");
        assert!(!second.collided_with(&first));
    }
}
