// SPDX-License-Identifier: ISC

//! WebMail session management with cookie-based authentication.
//!
//! Sessions expire after 30 minutes of inactivity.

use std::collections::HashMap;
use std::time::Duration;

use rand::RngExt;
use rand::rngs::StdRng;
use tokio::time::Instant;

use urf::station;

/// Session expiry timeout: 30 minutes.
const SESSION_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    ByUser,
    ByReload,
}

/// An authenticated WebMail session.
#[derive(Debug)]
pub(crate) struct WebMailSession {
    /// Callsign of the authenticated user.
    pub call: station::Callsign,
    /// Timestamp of last access (for expiry).
    pub last_access: Instant,
}

impl WebMailSession {
    fn has_ended(&self) -> bool {
        self.last_access.elapsed() >= SESSION_TIMEOUT
    }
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
    pub(crate) fn create(&mut self, operator: &station::Callsign) -> String {
        let key = self.generate_session_key();
        let session = WebMailSession { call: *operator, last_access: Instant::now() };
        self.sessions.insert(key.clone(), session);
        key
    }

    pub(crate) fn authenticate(&mut self, key: &str, access: Access) -> Option<station::Callsign> {
        let session = self.sessions.get_mut(key)?;
        if session.has_ended() {
            return None;
        }
        if access == Access::ByUser {
            session.last_access = Instant::now();
        }
        Some(session.call)
    }

    /// Remove all sessions that have exceeded the timeout.
    pub(crate) fn expire(&mut self) {
        self.sessions.retain(|_, s| !s.has_ended());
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
    use urf::station::testing::who;

    fn seeded() -> SessionStore {
        SessionStore::new(StdRng::seed_from_u64(1))
    }

    #[test]
    fn a_session_authenticates_its_key_as_who_logged_in() {
        let mut store = seeded();
        let key = store.create(&who("n7lem"));
        assert_eq!(key, "61644a25da5ad31754e23bc1eca8c766");
        assert_eq!(store.authenticate(&key, Access::ByUser), Some(who("N7LEM")));
        assert_eq!(store.authenticate("nonexistent_key", Access::ByUser), None);
    }

    #[tokio::test(start_paused = true)]
    async fn authenticating_for_the_user_keeps_a_session_alive_and_for_a_reload_does_not() {
        let mut store = seeded();
        let key = store.create(&who("N7LEM"));
        let minutes = |n: u64| tokio::time::advance(Duration::from_secs(60 * n));
        minutes(29).await;
        assert_eq!(store.authenticate(&key, Access::ByUser), Some(who("N7LEM")));
        minutes(29).await;
        assert_eq!(store.authenticate(&key, Access::ByReload), Some(who("N7LEM")));
        minutes(1).await;
        assert_eq!(store.authenticate(&key, Access::ByReload), None);
        assert_eq!(store.authenticate(&key, Access::ByUser), None);
    }

    #[test]
    fn remove_session() {
        let mut store = seeded();
        let key = store.create(&who("N7LEM"));
        assert!(store.authenticate(&key, Access::ByUser).is_some());
        store.remove(&key);
        assert_eq!(store.authenticate(&key, Access::ByUser), None);
    }

    #[tokio::test(start_paused = true)]
    async fn an_expired_session_is_refused_and_then_forgotten() {
        let mut store = seeded();
        let key = store.create(&who("N7LEM"));
        tokio::time::advance(Duration::from_secs(30 * 60)).await;
        assert_eq!(store.authenticate(&key, Access::ByUser), None);
        store.expire();
        assert_eq!(store.sessions.len(), 0);
    }

    #[test]
    fn unique_keys() {
        let mut store = seeded();
        let key1 = store.create(&who("N7LEM"));
        let key2 = store.create(&who("VK2DOT"));
        assert_ne!(key1, key2);
        assert_eq!(store.sessions.len(), 2);
    }
}
