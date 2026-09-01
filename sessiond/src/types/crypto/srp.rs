// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SRP-6a (Secure Remote Password) authentication.
//!
//! Wraps the [`srp`] crate with domain-specific types for:
//!
//! - **Registration**: generating salt + verifier from a password.
//! - **Server-side authentication**: challenge/verify flow for BBS login
//!   and inter-node peering.
//! - **Client-side authentication**: used when this node connects to a
//!   peer for forwarding.
//!
//! All operations use RFC 5054 2048-bit parameters with SHA-256.
//!
//! # Protocol Flow
//!
//! ```text
//! Registration (one-time):
//!   password → (salt, verifier)   stored in user profile
//!
//! Authentication:
//!   Client → Server:  username
//!   Server → Client:  salt, B (server ephemeral)
//!   Client → Server:  A (client ephemeral), M1 (proof)
//!   Server → Client:  M2 (server proof)
//!   Both derive shared session key K
//! ```

use sha2::Sha256;

/// Length of randomly generated salt (bytes).
const SALT_LEN: usize = 32;

/// Length of random ephemeral secrets (bytes).
const EPHEMERAL_LEN: usize = 64;

/// RFC 5054 2048-bit SRP group parameters.
fn group() -> &'static srp::types::SrpGroup {
    &srp::groups::G_2048
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// SRP registration data: salt + verifier stored in the user profile.
///
/// Generated from a password during user registration or password change.
/// The password itself is never stored.
#[derive(Debug, Clone)]
pub struct Registration {
    /// Random salt (32 bytes).
    pub salt: Vec<u8>,
    /// Password verifier `v = g^H(salt, H(username:password)) mod N`.
    pub verifier: Vec<u8>,
}

/// Generate SRP registration data from a username and password.
///
/// # Examples
///
/// ```
/// use usrv::types::crypto::srp;
///
/// let reg = srp::register(b"N7LEM", b"s3cret");
/// assert_eq!(reg.salt.len(), 32);
/// assert!(!reg.verifier.is_empty());
/// ```
pub fn register(username: &[u8], password: &[u8]) -> Registration {
    use rand::RngCore;

    let mut salt = vec![0u8; SALT_LEN];
    rand::thread_rng().fill_bytes(&mut salt);

    let client = srp::client::SrpClient::<Sha256>::new(group());
    let verifier = client.compute_verifier(username, password, &salt);

    Registration { salt, verifier }
}

/// Generate SRP registration data with a caller-supplied salt.
///
/// Useful for deterministic tests and migration from existing databases.
pub fn register_with_salt(username: &[u8], password: &[u8], salt: &[u8]) -> Registration {
    let client = srp::client::SrpClient::<Sha256>::new(group());
    let verifier = client.compute_verifier(username, password, salt);
    Registration { salt: salt.to_vec(), verifier }
}

// ---------------------------------------------------------------------------
// Server-side authentication
// ---------------------------------------------------------------------------

/// Server-side SRP authentication error.
#[derive(Debug, Clone, thiserror::Error)]
pub enum AuthError {
    /// Client proof (M1) did not match.
    #[error("SRP authentication failed: bad client proof")]
    BadClientProof,
    /// Malicious or malformed ephemeral value.
    #[error("SRP authentication failed: illegal parameter")]
    IllegalParameter,
}

/// Server-side SRP session: generates a challenge and verifies the client.
///
/// # Usage
///
/// ```rust
/// use usrv::types::crypto::srp::{self, ServerSession, ClientSession};
///
/// // Registration (one-time)
/// let reg = srp::register_with_salt(b"N7LEM", b"s3cret", &[0xAA; 32]);
///
/// // Server creates session
/// let server = ServerSession::new(&reg.salt, &reg.verifier);
///
/// // Client creates session and processes challenge
/// let mut client = ClientSession::new(b"N7LEM", b"s3cret");
/// let client_proof = client.process_challenge(&reg.salt, server.public_ephemeral());
///
/// // Server verifies client proof
/// let result = server.verify(client.public_ephemeral(), &client_proof);
/// assert!(result.is_ok());
///
/// // Both sides derive the same session key
/// let server_result = result.unwrap();
/// assert_eq!(client.session_key().unwrap(), server_result.session_key);
/// ```
pub struct ServerSession {
    /// Random server ephemeral secret `b`.
    b: Vec<u8>,
    /// Server public ephemeral `B = kv + g^b mod N`.
    b_pub: Vec<u8>,
    /// Stored password verifier.
    verifier: Vec<u8>,
}

/// Successful server verification result.
pub struct ServerVerified {
    /// Server proof to send back to the client (M2).
    pub server_proof: Vec<u8>,
    /// Shared session key derived from the SRP exchange.
    pub session_key: Vec<u8>,
}

impl ServerSession {
    /// Create a new server session from stored registration data.
    pub fn new(salt: &[u8], verifier: &[u8]) -> Self {
        use rand::RngCore;

        let _ = salt; // Salt is sent to the client, not used here directly.
        let mut b = vec![0u8; EPHEMERAL_LEN];
        rand::thread_rng().fill_bytes(&mut b);

        let server = srp::server::SrpServer::<Sha256>::new(group());
        let b_pub = server.compute_public_ephemeral(&b, verifier);

        Self { b, b_pub, verifier: verifier.to_vec() }
    }

    /// Server's public ephemeral value `B` to send to the client.
    pub fn public_ephemeral(&self) -> &[u8] {
        &self.b_pub
    }

    /// Verify the client's proof and derive the shared session key.
    ///
    /// `a_pub` is the client's public ephemeral value `A`.
    /// `client_proof` is the client's proof `M1`.
    pub fn verify(self, a_pub: &[u8], client_proof: &[u8]) -> Result<ServerVerified, AuthError> {
        let server = srp::server::SrpServer::<Sha256>::new(group());
        let verifier = server
            .process_reply(&self.b, &self.verifier, a_pub)
            .map_err(|_| AuthError::IllegalParameter)?;

        verifier.verify_client(client_proof).map_err(|_| AuthError::BadClientProof)?;

        Ok(ServerVerified {
            server_proof: verifier.proof().to_vec(),
            session_key: verifier.key().to_vec(),
        })
    }
}

// ---------------------------------------------------------------------------
// Client-side authentication
// ---------------------------------------------------------------------------

/// Client-side SRP session: processes the server's challenge and produces
/// a proof.
pub struct ClientSession {
    username: Vec<u8>,
    password: Vec<u8>,
    /// Random client ephemeral secret `a`.
    a: Vec<u8>,
    /// Client public ephemeral `A = g^a mod N`.
    a_pub: Vec<u8>,
    /// Session key (set after `process_challenge`).
    session_key: Option<Vec<u8>>,
    /// Expected server proof M2 (set after `process_challenge`).
    expected_m2: Option<Vec<u8>>,
}

impl ClientSession {
    /// Create a new client session with the user's credentials.
    pub fn new(username: &[u8], password: &[u8]) -> Self {
        use rand::RngCore;

        let mut a = vec![0u8; EPHEMERAL_LEN];
        rand::thread_rng().fill_bytes(&mut a);

        let client = srp::client::SrpClient::<Sha256>::new(group());
        let a_pub = client.compute_public_ephemeral(&a);

        Self {
            username: username.to_vec(),
            password: password.to_vec(),
            a,
            a_pub,
            session_key: None,
            expected_m2: None,
        }
    }

    /// Client's public ephemeral value `A` to send to the server.
    pub fn public_ephemeral(&self) -> &[u8] {
        &self.a_pub
    }

    /// Process the server's challenge (salt + B) and produce a client proof.
    ///
    /// Returns `M1` (client proof) to send to the server.
    ///
    /// # Panics
    ///
    /// Panics if `b_pub` is malformed (zero mod N).  In production,
    /// callers should handle the error from `try_process_challenge` instead.
    pub fn process_challenge(&mut self, salt: &[u8], b_pub: &[u8]) -> Vec<u8> {
        self.try_process_challenge(salt, b_pub).expect("malformed server ephemeral B")
    }

    /// Process the server's challenge, returning an error on malformed input.
    pub fn try_process_challenge(
        &mut self,
        salt: &[u8],
        b_pub: &[u8],
    ) -> Result<Vec<u8>, AuthError> {
        let client = srp::client::SrpClient::<Sha256>::new(group());
        let verifier = client
            .process_reply(&self.a, &self.username, &self.password, salt, b_pub)
            .map_err(|_| AuthError::IllegalParameter)?;

        let proof = verifier.proof().to_vec();
        self.session_key = Some(verifier.key().to_vec());

        // Compute expected M2 = H(A | M1 | K) to verify the server later.
        // The srp crate computes this internally but provides no getter,
        // so we derive it from the same inputs.
        use sha2::Digest;
        let mut hasher = Sha256::new();
        hasher.update(&self.a_pub);
        hasher.update(&proof);
        hasher.update(verifier.key());
        self.expected_m2 = Some(hasher.finalize().to_vec());

        Ok(proof)
    }

    /// Verify the server's proof (M2).
    ///
    /// Call this after receiving the server's reply to the client proof.
    /// Returns an error if `process_challenge` has not been called or if
    /// the server proof does not match.
    pub fn verify_server(&self, server_proof: &[u8]) -> Result<(), AuthError> {
        let expected = self.expected_m2.as_deref().ok_or(AuthError::IllegalParameter)?;
        if expected != server_proof {
            return Err(AuthError::BadClientProof);
        }
        Ok(())
    }

    /// Shared session key derived from the SRP exchange.
    ///
    /// Returns `None` if `process_challenge` has not been called yet.
    pub fn session_key(&self) -> Option<&[u8]> {
        self.session_key.as_deref()
    }
}

// ---------------------------------------------------------------------------
// Hex encoding helpers
// ---------------------------------------------------------------------------

/// Encode bytes as a hex string.
pub fn to_hex(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

/// Decode a hex string to bytes.
pub fn from_hex(s: &str) -> Result<Vec<u8>, hex::FromHexError> {
    hex::decode(s)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_produces_salt_and_verifier() {
        let reg = register(b"N7LEM", b"s3cret");
        assert_eq!(reg.salt.len(), SALT_LEN);
        assert!(!reg.verifier.is_empty());
    }

    #[test]
    fn deterministic_registration() {
        let salt = [0xAA; 32];
        let r1 = register_with_salt(b"N7LEM", b"pass", &salt);
        let r2 = register_with_salt(b"N7LEM", b"pass", &salt);
        assert_eq!(r1.verifier, r2.verifier);
    }

    #[test]
    fn different_passwords_different_verifiers() {
        let salt = [0xBB; 32];
        let r1 = register_with_salt(b"N7LEM", b"pass1", &salt);
        let r2 = register_with_salt(b"N7LEM", b"pass2", &salt);
        assert_ne!(r1.verifier, r2.verifier);
    }

    #[test]
    fn different_usernames_different_verifiers() {
        let salt = [0xCC; 32];
        let r1 = register_with_salt(b"N7LEM", b"pass", &salt);
        let r2 = register_with_salt(b"VK2DOT", b"pass", &salt);
        assert_ne!(r1.verifier, r2.verifier);
    }

    #[test]
    fn full_authentication_happy_path() {
        let username = b"N7LEM";
        let password = b"s3cret";

        // Registration
        let salt = [0xDD; 32];
        let reg = register_with_salt(username, password, &salt);

        // Server creates session
        let server_session = ServerSession::new(&reg.salt, &reg.verifier);
        let b_pub = server_session.public_ephemeral().to_vec();

        // Client processes challenge
        let mut client_session = ClientSession::new(username, password);
        let a_pub = client_session.public_ephemeral().to_vec();
        let client_proof = client_session.process_challenge(&reg.salt, &b_pub);

        // Server verifies client
        let result = server_session.verify(&a_pub, &client_proof);
        assert!(result.is_ok(), "server should accept valid proof");

        // Both derive the same session key
        let verified = result.unwrap();
        let client_key = client_session.session_key().unwrap();
        assert_eq!(client_key, &verified.session_key);
        assert!(!verified.session_key.is_empty());
    }

    #[test]
    fn wrong_password_fails() {
        let username = b"N7LEM";
        let salt = [0xEE; 32];
        let reg = register_with_salt(username, b"correct_password", &salt);

        // Server creates session
        let server_session = ServerSession::new(&reg.salt, &reg.verifier);
        let b_pub = server_session.public_ephemeral().to_vec();

        // Client uses WRONG password
        let mut client_session = ClientSession::new(username, b"wrong_password");
        let a_pub = client_session.public_ephemeral().to_vec();
        let client_proof = client_session.process_challenge(&reg.salt, &b_pub);

        // Server should reject
        let result = server_session.verify(&a_pub, &client_proof);
        assert!(result.is_err(), "server should reject wrong password");
    }

    #[test]
    fn server_proof_verification() {
        let username = b"N7LEM";
        let password = b"s3cret";
        let salt = [0xFF; 32];
        let reg = register_with_salt(username, password, &salt);

        let server_session = ServerSession::new(&reg.salt, &reg.verifier);
        let b_pub = server_session.public_ephemeral().to_vec();

        let mut client_session = ClientSession::new(username, password);
        let a_pub = client_session.public_ephemeral().to_vec();
        let client_proof = client_session.process_challenge(&reg.salt, &b_pub);

        let verified = server_session.verify(&a_pub, &client_proof).unwrap();

        // Client verifies the server's proof (M2)
        assert!(client_session.verify_server(&verified.server_proof).is_ok());

        // Wrong M2 should fail
        let mut bad_proof = verified.server_proof.clone();
        bad_proof[0] ^= 0xFF;
        assert!(client_session.verify_server(&bad_proof).is_err());
    }

    #[test]
    fn verify_server_before_challenge_fails() {
        let client = ClientSession::new(b"N7LEM", b"pass");
        assert!(client.verify_server(b"anything").is_err());
    }

    #[test]
    fn hex_roundtrip() {
        let data = b"hello world";
        let encoded = to_hex(data);
        let decoded = from_hex(&encoded).unwrap();
        assert_eq!(&decoded, data);
    }

    #[test]
    fn registration_hex_encoding() {
        let reg = register(b"N7LEM", b"s3cret");
        let salt_hex = to_hex(&reg.salt);
        let verifier_hex = to_hex(&reg.verifier);

        let salt_back = from_hex(&salt_hex).unwrap();
        let verifier_back = from_hex(&verifier_hex).unwrap();

        assert_eq!(salt_back, reg.salt);
        assert_eq!(verifier_back, reg.verifier);
    }
}
