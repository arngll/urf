// SPDX-License-Identifier: ISC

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
//!   password → (salt, verifier)   stored by userd
//!
//! Authentication:
//!   Client → Server:  username
//!   Server → Client:  salt, B (server ephemeral)
//!   Client → Server:  A (client ephemeral), M1 (proof)
//!   Server → Client:  M2 (server proof)
//!   Both derive shared session key K
//! ```

use rand::CryptoRng;
use sha2::Sha256;
use urf::station;

/// Length of randomly generated salt (bytes).
const SALT_LEN: usize = 32;

/// Length of random ephemeral secrets (bytes).
const EPHEMERAL_LEN: usize = 64;

/// RFC 5054 2048-bit SRP group parameters.
fn group() -> &'static srp::types::SrpGroup {
    &srp::groups::G_2048
}

fn random(rng: &mut impl CryptoRng, len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    rng.fill_bytes(&mut bytes);
    bytes
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// SRP registration data: salt + verifier stored by `userd`.
///
/// Generated from a password during user registration or password change.
/// The password itself is never stored.
#[derive(Debug, Clone, PartialEq, Eq)]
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
/// use urf::station::Callsign;
/// use userd_client::srp;
///
/// let username = "N7LEM".parse::<Callsign>().unwrap();
/// let reg = srp::register(&mut rand::rng(), &username, b"s3cret");
/// assert_eq!(reg.salt.len(), 32);
/// assert!(!reg.verifier.is_empty());
/// ```
pub fn register(
    rng: &mut impl CryptoRng,
    username: &station::Callsign,
    password: &[u8],
) -> Registration {
    let salt = random(rng, SALT_LEN);
    let client = srp::client::SrpClient::<Sha256>::new(group());
    let verifier = client.compute_verifier(username.as_bytes(), password, &salt);
    Registration { salt, verifier }
}

// ---------------------------------------------------------------------------
// Server-side authentication
// ---------------------------------------------------------------------------

/// Server-side SRP authentication error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// Client proof (M1) did not match.
    #[error("SRP authentication failed: bad client proof")]
    BadClientProof,
    #[error("SRP authentication failed: bad server proof")]
    BadServerProof,
    /// Malicious or malformed ephemeral value.
    #[error("SRP authentication failed: illegal parameter")]
    IllegalParameter,
}

/// Server-side SRP session: generates a challenge and verifies the client.
///
/// # Usage
///
/// ```rust
/// use urf::station::Callsign;
/// use userd_client::srp::{self, ServerSession, ClientSession};
///
/// let mut rng = rand::rng();
/// let username = "N7LEM".parse::<Callsign>().unwrap();
///
/// // Registration (one-time)
/// let reg = srp::register(&mut rng, &username, b"s3cret");
///
/// // Server creates session
/// let server = ServerSession::new(&mut rng, &reg.verifier);
///
/// // Client creates session and processes challenge
/// let client = ClientSession::new(&mut rng, &username, b"s3cret");
/// let a_pub = client.public_ephemeral().to_vec();
/// let (client_proof, proved) = client.process_challenge(&reg.salt, server.public_ephemeral()).unwrap();
///
/// // Server verifies client proof
/// let verified = server.verify(&a_pub, &client_proof).unwrap();
///
/// // Both sides derive the same session key
/// assert_eq!(proved.session_key(), &verified.session_key[..]);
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
    pub fn new(rng: &mut impl CryptoRng, verifier: &[u8]) -> Self {
        let b = random(rng, EPHEMERAL_LEN);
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
    username: station::Callsign,
    password: Vec<u8>,
    /// Random client ephemeral secret `a`.
    a: Vec<u8>,
    /// Client public ephemeral `A = g^a mod N`.
    a_pub: Vec<u8>,
}

pub struct Proved {
    session_key: Vec<u8>,
    expected_m2: Vec<u8>,
}

impl ClientSession {
    /// Create a new client session with the user's credentials.
    pub fn new(rng: &mut impl CryptoRng, username: &station::Callsign, password: &[u8]) -> Self {
        let a = random(rng, EPHEMERAL_LEN);
        let client = srp::client::SrpClient::<Sha256>::new(group());
        let a_pub = client.compute_public_ephemeral(&a);
        Self { username: *username, password: password.to_vec(), a, a_pub }
    }

    /// Client's public ephemeral value `A` to send to the server.
    pub fn public_ephemeral(&self) -> &[u8] {
        &self.a_pub
    }

    /// Process the server's challenge (salt + B) and produce a client proof.
    ///
    /// Returns `M1` (client proof) to send to the server.
    pub fn process_challenge(
        self,
        salt: &[u8],
        b_pub: &[u8],
    ) -> Result<(Vec<u8>, Proved), AuthError> {
        let client = srp::client::SrpClient::<Sha256>::new(group());
        let verifier = client
            .process_reply(&self.a, self.username.as_bytes(), &self.password, salt, b_pub)
            .map_err(|_| AuthError::IllegalParameter)?;

        let proof = verifier.proof().to_vec();

        // Compute expected M2 = H(A | M1 | K) to verify the server later.
        // The srp crate computes this internally but provides no getter,
        // so we derive it from the same inputs.
        use sha2::Digest;
        let mut hasher = Sha256::new();
        hasher.update(&self.a_pub);
        hasher.update(&proof);
        hasher.update(verifier.key());
        let expected_m2 = hasher.finalize().to_vec();

        Ok((proof, Proved { session_key: verifier.key().to_vec(), expected_m2 }))
    }
}

impl Proved {
    /// Verify the server's proof (M2).
    pub fn verify_server(&self, server_proof: &[u8]) -> Result<(), AuthError> {
        if self.expected_m2 != server_proof {
            return Err(AuthError::BadServerProof);
        }
        Ok(())
    }

    /// Shared session key derived from the SRP exchange.
    pub fn session_key(&self) -> &[u8] {
        &self.session_key
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use urf::station::testing::who;

    fn rng(seed: u64) -> StdRng {
        StdRng::seed_from_u64(seed)
    }

    #[test]
    fn registration_is_the_rng_s_salt_and_the_password_s_verifier() {
        let reg = register(&mut rng(1), &who("N7LEM"), b"s3cret");
        assert_eq!(reg.salt.len(), SALT_LEN);
        assert_eq!(reg.salt, random(&mut rng(1), SALT_LEN));
        assert_eq!(reg, register(&mut rng(1), &who("N7LEM"), b"s3cret"));
        assert_ne!(reg.verifier, register(&mut rng(1), &who("N7LEM"), b"pass2").verifier);
        assert_ne!(reg.verifier, register(&mut rng(1), &who("VK2DOT"), b"s3cret").verifier);
    }

    #[test]
    fn full_authentication_happy_path() {
        let reg = register(&mut rng(2), &who("N7LEM"), b"s3cret");
        let server = ServerSession::new(&mut rng(3), &reg.verifier);
        let b_pub = server.public_ephemeral().to_vec();

        let client = ClientSession::new(&mut rng(4), &who("N7LEM"), b"s3cret");
        let a_pub = client.public_ephemeral().to_vec();
        let (client_proof, proved) = client.process_challenge(&reg.salt, &b_pub).unwrap();

        let verified = server.verify(&a_pub, &client_proof).expect("server accepts a valid proof");
        assert_eq!(proved.session_key(), &verified.session_key[..]);
        assert!(!verified.session_key.is_empty());
        assert_eq!(proved.verify_server(&verified.server_proof), Ok(()));

        let mut bad_proof = verified.server_proof.clone();
        bad_proof[0] ^= 0xFF;
        assert_eq!(proved.verify_server(&bad_proof), Err(AuthError::BadServerProof));
    }

    #[test]
    fn wrong_password_fails() {
        let reg = register(&mut rng(5), &who("N7LEM"), b"correct_password");
        let server = ServerSession::new(&mut rng(6), &reg.verifier);
        let b_pub = server.public_ephemeral().to_vec();

        let client = ClientSession::new(&mut rng(7), &who("N7LEM"), b"wrong_password");
        let a_pub = client.public_ephemeral().to_vec();
        let (client_proof, _) = client.process_challenge(&reg.salt, &b_pub).unwrap();

        assert_eq!(server.verify(&a_pub, &client_proof).err(), Some(AuthError::BadClientProof));
    }

    #[test]
    fn a_zero_ephemeral_is_an_illegal_parameter_on_both_sides() {
        let reg = register(&mut rng(8), &who("N7LEM"), b"s3cret");
        let client = ClientSession::new(&mut rng(9), &who("N7LEM"), b"s3cret");
        assert_eq!(
            client.process_challenge(&reg.salt, &[0u8; 256]).err(),
            Some(AuthError::IllegalParameter)
        );
        let server = ServerSession::new(&mut rng(10), &reg.verifier);
        assert_eq!(server.verify(&[0u8; 256], &[0u8; 32]).err(), Some(AuthError::IllegalParameter));
    }
}
