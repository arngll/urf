// SPDX-License-Identifier: MIT

//! WebMail session management with cookie-based authentication.
//!
//! Sessions expire after 30 minutes of inactivity.

use std::collections::HashMap;
use std::time::Instant;

use rand::Rng;

use crate::types::station;

/// Session expiry timeout: 30 minutes.
const SESSION_TIMEOUT_SECS: u64 = 30 * 60;

/// An authenticated WebMail session.
#[derive(Debug)]
pub struct WebMailSession {
    /// Callsign of the authenticated user.
    pub call: station::Callsign,
    /// Whether this user has sysop privileges.
    pub sysop: bool,
    /// Opaque session key stored in the cookie.
    pub session_key: String,
    /// Timestamp of last access (for expiry).
    pub last_access: Instant,
}

/// In-memory session store.
pub struct SessionStore {
    sessions: HashMap<String, WebMailSession>,
}

impl SessionStore {
    /// Create a new empty session store.
    pub fn new() -> Self {
        Self { sessions: HashMap::new() }
    }

    /// Create a new session for an authenticated user.
    ///
    /// Returns the generated session key.
    pub fn create(&mut self, operator: &station::Callsign, sysop: bool) -> String {
        let key = generate_session_key();
        let session = WebMailSession {
            call: operator.clone(),
            sysop,
            session_key: key.clone(),
            last_access: Instant::now(),
        };
        self.sessions.insert(key.clone(), session);
        key
    }

    /// Look up a session by key, returning it only if not expired.
    pub fn find(&self, key: &str) -> Option<&WebMailSession> {
        let session = self.sessions.get(key)?;
        if session.last_access.elapsed().as_secs() > SESSION_TIMEOUT_SECS {
            return None;
        }
        Some(session)
    }

    /// Update the last_access timestamp on a session.
    pub fn touch(&mut self, key: &str) {
        if let Some(session) = self.sessions.get_mut(key) {
            session.last_access = Instant::now();
        }
    }

    /// Remove all sessions that have exceeded the timeout.
    pub fn expire(&mut self) {
        self.sessions.retain(|_, s| s.last_access.elapsed().as_secs() <= SESSION_TIMEOUT_SECS);
    }

    /// Explicitly remove a session (logout).
    pub fn remove(&mut self, key: &str) {
        self.sessions.remove(key);
    }

    /// Number of active sessions.
    pub fn count(&self) -> usize {
        self.sessions.len()
    }
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Generate a random 32-character hex session key.
fn generate_session_key() -> String {
    let mut rng = rand::thread_rng();
    let bytes: [u8; 16] = rng.r#gen();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::who;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn create_and_find_session() {
        let mut store = SessionStore::new();
        let key = store.create(&who("N7LEM"), true);
        assert_eq!(key.len(), 32);

        let session = store.find(&key).unwrap();
        assert_eq!(session.call.as_str(), "N7LEM");
        assert!(session.sysop);
    }

    #[test]
    fn find_nonexistent_returns_none() {
        let store = SessionStore::new();
        assert!(store.find("nonexistent_key").is_none());
    }

    #[test]
    fn touch_updates_access() {
        let mut store = SessionStore::new();
        let key = store.create(&who("N7LEM"), false);
        let before = store.find(&key).unwrap().last_access;
        thread::sleep(Duration::from_millis(10));
        store.touch(&key);
        let after = store.find(&key).unwrap().last_access;
        assert!(after > before);
    }

    #[test]
    fn remove_session() {
        let mut store = SessionStore::new();
        let key = store.create(&who("N7LEM"), false);
        assert!(store.find(&key).is_some());
        store.remove(&key);
        assert!(store.find(&key).is_none());
    }

    #[test]
    fn expire_removes_old_sessions() {
        let mut store = SessionStore::new();
        let key = store.create(&who("N7LEM"), false);
        // Manually set the session's last_access to the past
        if let Some(session) = store.sessions.get_mut(&key) {
            session.last_access = Instant::now() - Duration::from_secs(SESSION_TIMEOUT_SECS + 1);
        }
        // find should now return None (expired)
        assert!(store.find(&key).is_none());
        // expire should remove it
        store.expire();
        assert_eq!(store.count(), 0);
    }

    #[test]
    fn case_normalizes_call() {
        let mut store = SessionStore::new();
        let key = store.create(&who("n7lem"), false);
        let session = store.find(&key).unwrap();
        assert_eq!(session.call.as_str(), "N7LEM");
    }

    #[test]
    fn unique_keys() {
        let mut store = SessionStore::new();
        let key1 = store.create(&who("N7LEM"), false);
        let key2 = store.create(&who("VK2DOT"), false);
        assert_ne!(key1, key2);
        assert_eq!(store.count(), 2);
    }

    #[test]
    fn default_creates_empty() {
        let store = SessionStore::default();
        assert_eq!(store.count(), 0);
    }
}
