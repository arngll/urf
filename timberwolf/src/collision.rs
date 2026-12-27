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

/// Collision detector for a single channel.
pub struct CollisionDetector {
    /// Timestamp (ns) and hash of the last decoded frame.
    last_frame: Option<(i64, u64)>,
    /// Minimum inter-frame gap (ns) below which we declare a collision.
    min_gap_ns: i64,
    /// Total detected collisions.
    pub collisions: u64,
}

impl CollisionDetector {
    /// Create a collision detector.
    ///
    /// `min_gap_ms` is the minimum expected gap between distinct frames
    /// in milliseconds.  Frames arriving closer together than this are
    /// flagged as collisions.  50ms is a reasonable default for 1200 baud.
    pub fn new(min_gap_ms: u64) -> Self {
        Self {
            last_frame: None,
            min_gap_ns: min_gap_ms.saturating_mul(1_000_000).min(i64::MAX as u64) as i64,
            collisions: 0,
        }
    }

    /// Record a decoded frame.  Returns `true` if this frame collided
    /// with the previous one.
    pub fn record_frame(&mut self, timestamp_ns: i64, frame_data: &[u8]) -> bool {
        let hash = simple_hash(frame_data);

        let collided = match self.last_frame {
            Some((last_ns, last_hash)) if hash != last_hash => {
                (timestamp_ns - last_ns).abs() < self.min_gap_ns
            }
            _ => false,
        };

        if collided {
            self.collisions += 1;
        }

        self.last_frame = Some((timestamp_ns, hash));
        collided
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
