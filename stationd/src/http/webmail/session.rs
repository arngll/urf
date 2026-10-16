// SPDX-License-Identifier: ISC

//! WebMail session management with cookie-based authentication.
//!
//! Sessions expire after 30 minutes of inactivity.

use std::collections::HashMap;
use std::time::Instant;

use rand::RngExt;
use rand::rngs::StdRng;

use urf::types::station;

/// Session expiry timeout: 30 minutes.
const SESSION_TIMEOUT_SECS: u64 = 30 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Proven {
    Callsign,
    Sysop,
}

impl Proven {
    pub(crate) fn sysop(self) -> bool {
        self == Self::Sysop
    }
}

/// An authenticated WebMail session.
#[derive(Debug)]
pub(crate) struct WebMailSession {
    /// Callsign of the authenticated user.
    pub call: station::Callsign,
    pub proven: Proven,
    /// Timestamp of last access (for expiry).
    pub last_access: Instant,
}

/// In-memory session store.
pub(crate) struct SessionStore {
    sessions: HashMap<String, WebMailSession>,
    rng: StdRng,
}

impl SessionStore {
    /// Create a new empty session store.
    pub(crate) fn new(rng: StdRng) -> Self {
        Self { sessions: HashMap::new(), rng }
    }

    /// Create a new session for an authenticated user.
    ///
    /// Returns the generated session key.
    pub(crate) fn create(&mut self, operator: &station::Callsign, proven: Proven) -> String {
        let key = self.generate_session_key();
        let session = WebMailSession { call: *operator, proven, last_access: Instant::now() };
        self.sessions.insert(key.clone(), session);
        key
    }

    pub(crate) fn authenticate(&mut self, key: &str) -> Option<(station::Callsign, Proven)> {
        let session = self.sessions.get_mut(key)?;
        if session.last_access.elapsed().as_secs() > SESSION_TIMEOUT_SECS {
            return None;
        }
        session.last_access = Instant::now();
        Some((session.call, session.proven))
    }

    /// Remove all sessions that have exceeded the timeout.
    pub(crate) fn expire(&mut self) {
        self.sessions.retain(|_, s| s.last_access.elapsed().as_secs() <= SESSION_TIMEOUT_SECS);
    }

    /// Explicitly remove a session (logout).
    pub(crate) fn remove(&mut self, key: &str) {
        self.sessions.remove(key);
    }
}

impl SessionStore {
    /// Generate a random 32-character hex session key.
    fn generate_session_key(&mut self) -> String {
        let bytes: [u8; 16] = self.rng.random();
        hex::encode(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use std::time::Duration;
    use urf::test_util::who;

    fn seeded() -> SessionStore {
        SessionStore::new(StdRng::seed_from_u64(1))
    }

    #[test]
    fn a_session_authenticates_its_key_as_who_logged_in() {
        let mut store = seeded();
        let key = store.create(&who("n7lem"), Proven::Sysop);
        assert_eq!(key, "61644a25da5ad31754e23bc1eca8c766");
        assert_eq!(store.authenticate(&key), Some((who("N7LEM"), Proven::Sysop)));
        assert_eq!(store.authenticate("nonexistent_key"), None);
    }

    #[test]
    fn authenticating_keeps_a_session_alive() {
        let mut store = seeded();
        let key = store.create(&who("N7LEM"), Proven::Callsign);
        let before = store.sessions[&key].last_access;
        std::thread::sleep(Duration::from_millis(10));
        assert!(store.authenticate(&key).is_some());
        assert!(store.sessions[&key].last_access > before);
    }

    #[test]
    fn remove_session() {
        let mut store = seeded();
        let key = store.create(&who("N7LEM"), Proven::Callsign);
        assert!(store.authenticate(&key).is_some());
        store.remove(&key);
        assert_eq!(store.authenticate(&key), None);
    }

    #[test]
    fn an_expired_session_is_refused_and_then_forgotten() {
        let mut store = seeded();
        let key = store.create(&who("N7LEM"), Proven::Callsign);
        store.sessions.get_mut(&key).unwrap().last_access =
            Instant::now() - Duration::from_secs(SESSION_TIMEOUT_SECS + 1);
        assert_eq!(store.authenticate(&key), None);
        store.expire();
        assert_eq!(store.sessions.len(), 0);
    }

    #[test]
    fn unique_keys() {
        let mut store = seeded();
        let key1 = store.create(&who("N7LEM"), Proven::Callsign);
        let key2 = store.create(&who("VK2DOT"), Proven::Callsign);
        assert_ne!(key1, key2);
        assert_eq!(store.sessions.len(), 2);
    }
}
