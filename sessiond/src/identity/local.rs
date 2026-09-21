// SPDX-License-Identifier: MIT

//! Design: [session-daemon](/docs/design/session-daemon.md),
//! [authentication](/docs/design/authentication.md)

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{Challenge, Error, Flags, Identity, Proven, Role, Token, Verified, store};
use crate::types::crypto::srp;
use crate::types::station;

pub const CHALLENGE_TTL: Duration = Duration::from_secs(60);
pub struct Local {
    store: store::Handle,
    pending: Mutex<HashMap<Token, (srp::ServerSession, Instant)>>,
}

pub fn hash_password(plain: &str) -> Option<String> {
    use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
    if plain.is_empty() {
        return None;
    }
    let salt = SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    Argon2::default().hash_password(plain.as_bytes(), &salt).ok().map(|h| h.to_string())
}

pub fn verify_hash(hash: &str, plain: &str) -> bool {
    use argon2::{Argon2, PasswordVerifier, password_hash::PasswordHash};
    if hash.is_empty() || plain.is_empty() {
        return false;
    }
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default().verify_password(plain.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

impl Local {
    pub fn new(store: store::Handle) -> Result<Self, Error> {
        Ok(Self { store, pending: Mutex::new(HashMap::new()) })
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<Token, (srp::ServerSession, Instant)>> {
        let mut pending = self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.retain(|_, (_, issued)| issued.elapsed() < CHALLENGE_TTL);
        pending
    }
}

#[async_trait::async_trait]
impl Identity for Local {
    async fn verify(
        &self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Verified, Error> {
        let record = self.store.get(operator)?;
        if record.as_ref().is_some_and(|r| r.flags.contains(Flags::DISABLED)) {
            return Ok(Verified::Disabled);
        }
        let Some(record) = record else { return Ok(Verified::Failed) };
        let password = password.to_string();
        let hash = record.password_hash.clone();
        let matched = tokio::task::spawn_blocking(move || verify_hash(&hash, &password))
            .await
            .map_err(|e| Error::Hashing(format!("password check: {e}")))?;
        Ok(if matched {
            Verified::Authenticated { sysop: self.store.roles(operator)?.contains(&Role::Sysop) }
        } else {
            Verified::Failed
        })
    }

    async fn is_sysop(&self, operator: &station::Callsign) -> Result<bool, Error> {
        Ok(self.store.roles(operator)?.contains(&Role::Sysop))
    }

    async fn set_password(
        &self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<(), Error> {
        if password.is_empty() {
            return Ok(self.store.update(operator, |r| {
                r.password_hash.clear();
                r.srp_salt.clear();
                r.srp_verifier.clear();
                r.flags.remove(Flags::HAS_PASSWORD | Flags::HAS_SRP);
            })?);
        }
        let password = password.to_string();
        let username = operator.clone();
        let (hash, registration) = tokio::task::spawn_blocking(move || {
            (
                hash_password(&password),
                srp::register(&mut rand::thread_rng(), username.as_bytes(), password.as_bytes()),
            )
        })
        .await
        .map_err(|e| Error::Hashing(format!("password hashing: {e}")))?;
        let hash = hash.ok_or_else(|| Error::Hashing("password hashing failed".into()))?;
        Ok(self.store.update(operator, move |r| {
            r.password_hash = hash;
            r.srp_salt = registration.salt;
            r.srp_verifier = registration.verifier;
            r.flags.insert(Flags::HAS_PASSWORD | Flags::HAS_SRP);
        })?)
    }

    async fn srp_challenge(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<Challenge>, Error> {
        let (salt, verifier) = match self.store.get(operator)? {
            Some(record) if record.has_srp() => (record.srp_salt, record.srp_verifier),
            _ => return Ok(None),
        };
        let session = srp::ServerSession::new(&mut rand::thread_rng(), &verifier);
        let b_pub = session.public_ephemeral().to_vec();
        let token = Token(rand::random());
        self.pending().insert(token, (session, Instant::now()));
        Ok(Some(Challenge { salt, b_pub, token }))
    }

    async fn srp_prove(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Proven>, Error> {
        let Some((session, _)) = self.pending().remove(&token) else { return Ok(None) };
        Ok(session.verify(a_pub, m1).ok().map(|verified| Proven {
            server_proof: verified.server_proof,
            session_key: verified.session_key,
        }))
    }

    async fn ssh_keys(&self, operator: &station::Callsign) -> Result<String, Error> {
        Ok(self.store.get(operator)?.map(|r| r.ssh_keys).unwrap_or_default())
    }

    async fn set_ssh_keys(&self, operator: &station::Callsign, keys: &str) -> Result<(), Error> {
        let keys = keys.to_string();
        Ok(self.store.update(operator, move |r| r.ssh_keys = keys)?)
    }

    async fn flags(&self, operator: &station::Callsign) -> Result<Flags, Error> {
        Ok(self.store.get(operator)?.map(|r| r.flags).unwrap_or_default())
    }

    async fn set_flags(&self, operator: &station::Callsign, flags: Flags) -> Result<(), Error> {
        Ok(self.store.update(operator, move |r| r.flags = flags)?)
    }

    async fn roles(&self, operator: &station::Callsign) -> Result<Vec<Role>, Error> {
        Ok(self.store.roles(operator)?)
    }

    async fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        Ok(self.store.grant(operator, role)?)
    }

    async fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        Ok(self.store.revoke(operator, role)?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> Local {
        Local::new(store::Handle::in_memory()).unwrap()
    }

    fn who(text: &str) -> station::Callsign {
        station::Callsign::of(text).unwrap()
    }

    #[tokio::test]
    async fn a_callsign_the_database_does_not_know_is_nobody() {
        let local = local();
        assert!(!local.is_sysop(&who("N7LEM")).await.unwrap());
        assert_eq!(local.verify(&who("N7LEM"), "anything").await.unwrap(), Verified::Failed);
        assert!(local.srp_challenge(&who("N7LEM")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_set_password_verifies_and_an_empty_one_clears_it() {
        let local = local();
        local.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        assert_eq!(
            local.verify(&who("K1ABC"), "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(
            local.verify(&who("k1abc"), "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(local.verify(&who("K1ABC"), "hunter3").await.unwrap(), Verified::Failed);
        assert_eq!(local.flags(&who("K1ABC")).await.unwrap(), Flags::HAS_PASSWORD | Flags::HAS_SRP);
        local.set_password(&who("K1ABC"), "").await.unwrap();
        assert_eq!(local.verify(&who("K1ABC"), "hunter2").await.unwrap(), Verified::Failed);
        assert_eq!(local.flags(&who("K1ABC")).await.unwrap(), Flags::empty());
        assert!(local.srp_challenge(&who("K1ABC")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_callsign_with_the_sysop_role_is_one_and_a_disabled_account_is_told_so() {
        let local = local();
        local.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        assert_eq!(local.roles(&who("K1ABC")).await.unwrap(), vec![]);
        local.grant(&who("K1ABC"), Role::Sysop).await.unwrap();
        assert_eq!(local.roles(&who("k1abc")).await.unwrap(), vec![Role::Sysop]);
        assert!(local.is_sysop(&who("K1ABC")).await.unwrap());
        assert_eq!(
            local.verify(&who("K1ABC"), "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        local.revoke(&who("K1ABC"), Role::Sysop).await.unwrap();
        assert!(!local.is_sysop(&who("K1ABC")).await.unwrap());
        local.set_flags(&who("K1ABC"), Flags::HAS_PASSWORD | Flags::DISABLED).await.unwrap();
        assert_eq!(local.verify(&who("K1ABC"), "hunter2").await.unwrap(), Verified::Disabled);
    }

    #[tokio::test]
    async fn the_sysop_a_station_is_set_up_with_can_prove_it_at_the_node() {
        let store = store::Handle::in_memory();
        crate::identity::add_sysop(&store, &who("kz2x"), "hunter2").unwrap();

        let node = Local::new(store.clone()).unwrap();
        assert!(node.is_sysop(&who("KZ2X")).await.unwrap());
        assert_eq!(
            node.verify(&who("KZ2X"), "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert_eq!(node.flags(&who("KZ2X")).await.unwrap(), Flags::HAS_PASSWORD | Flags::HAS_SRP);
        assert!(
            node.srp_challenge(&who("KZ2X")).await.unwrap().is_some(),
            "PASSWORD at the node proves by SRP, so the row needs a verifier (usrv-pvl)"
        );
        assert!(crate::identity::add_sysop(&store, &who("KZ2X"), "").is_err());
    }

    #[tokio::test]
    async fn a_row_one_program_writes_is_the_row_another_reads() {
        let store = store::Handle::in_memory();
        let noded = Local::new(store.clone()).unwrap();
        noded.set_password(&who("N7LEM"), "s3cret").await.unwrap();
        noded.grant(&who("N7LEM"), Role::Sysop).await.unwrap();

        let usrv = Local::new(store.clone()).unwrap();
        assert_eq!(
            usrv.verify(&who("N7LEM"), "s3cret").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert_eq!(usrv.verify(&who("N7LEM"), "wrong").await.unwrap(), Verified::Failed);
        assert!(usrv.srp_challenge(&who("N7LEM")).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn srp_proves_a_user_and_refuses_a_wrong_proof() {
        let local = local();
        local.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let challenge = local.srp_challenge(&who("K1ABC")).await.unwrap().unwrap();
        let client = srp::ClientSession::new(&mut rand::thread_rng(), b"K1ABC", b"hunter2");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, proved) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
        let proven = local.srp_prove(challenge.token, &a_pub, &m1).await.unwrap().unwrap();
        proved.verify_server(&proven.server_proof).unwrap();
        assert_eq!(proved.session_key(), proven.session_key.as_slice());
        assert!(
            local.srp_prove(challenge.token, &a_pub, &m1).await.unwrap().is_none(),
            "a challenge is answered once"
        );

        let challenge = local.srp_challenge(&who("K1ABC")).await.unwrap().unwrap();
        let client = srp::ClientSession::new(&mut rand::thread_rng(), b"K1ABC", b"wrong");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
        assert!(local.srp_prove(challenge.token, &a_pub, &m1).await.unwrap().is_none());
        assert!(local.srp_challenge(&who("W1AW")).await.unwrap().is_none());
    }

    #[test]
    fn an_argon2_hash_verifies_its_password_only() {
        let hash = hash_password("hunter2").unwrap();
        assert!(verify_hash(&hash, "hunter2"));
        assert!(!verify_hash(&hash, "hunter3"));
        assert!(!verify_hash("", "hunter2"));
        assert!(!verify_hash(&hash, ""));
        assert!(hash_password("").is_none());
    }
}
