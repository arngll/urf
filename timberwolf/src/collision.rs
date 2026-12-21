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
                let gap = timestamp_ns - last_ns;
                gap >= 0 && gap < self.min_gap_ns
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
pub(crate) fn simple_hash(data: &[u8]) -> u64 {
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
        let mut det = CollisionDetector::new(50);

        // Two frames 100ms apart — no collision.
        assert!(!det.record_frame(0, b"frame1"));
        assert!(!det.record_frame(100_000_000, b"frame2"));
        assert_eq!(det.collisions, 0);
    }

    #[test]
    fn collision_when_close() {
        let mut det = CollisionDetector::new(50);

        // Two different frames 10ms apart — collision.
        assert!(!det.record_frame(0, b"frame1"));
        assert!(det.record_frame(10_000_000, b"frame2"));
        assert_eq!(det.collisions, 1);
    }

    #[test]
    fn no_collision_for_same_frame() {
        let mut det = CollisionDetector::new(50);

        // Same frame content close together — dedup, not collision.
        assert!(!det.record_frame(0, b"same"));
        assert!(!det.record_frame(5_000_000, b"same"));
        assert_eq!(det.collisions, 0);
    }

    #[test]
    fn collision_count_accumulates() {
        let mut det = CollisionDetector::new(50);

        det.record_frame(0, b"a");
        det.record_frame(1_000_000, b"b"); // collision
        det.record_frame(100_000_000, b"c"); // no collision (100ms gap)
        det.record_frame(101_000_000, b"d"); // collision (1ms gap)

        assert_eq!(det.collisions, 2);
    }

    #[test]
    fn first_frame_never_collides() {
        let mut det = CollisionDetector::new(50);
        assert!(!det.record_frame(0, b"first"));
        assert_eq!(det.collisions, 0);
    }
}
