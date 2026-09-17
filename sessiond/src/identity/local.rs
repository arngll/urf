// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md),
//! [authentication](/docs/design/authentication.md)

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{Challenge, Error, Flags, Identity, Positions, Proven, Role, Token, Verified, store};
use crate::types::crypto::srp;
use crate::types::station;
use subtle::ConstantTimeEq as _;

pub const CHALLENGE_TTL: Duration = Duration::from_secs(60);
pub const CHALLENGE_POSITIONS: usize = 5;

pub struct Sysop {
    call: station::Id,
    password: String,
    registration: srp::Registration,
}

impl Sysop {
    pub fn new(call: station::Id, password: &str) -> Option<Self> {
        if password.is_empty() {
            return None;
        }
        let registration = srp::register(call.to_string().as_bytes(), password.as_bytes());
        Some(Self { call, password: password.to_string(), registration })
    }
}

pub struct Local {
    store: store::Handle,
    sysop: Option<Sysop>,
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

pub fn challenge_checksum(password: &str, positions: &[usize]) -> u16 {
    let bytes = password.as_bytes();
    positions
        .iter()
        .filter(|&&p| p >= 1 && p <= bytes.len())
        .fold(0u16, |sum, &p| sum.wrapping_add(u16::from(bytes[p - 1])))
}

pub fn challenge_answered(password: &str, positions: &[usize], response: &str) -> bool {
    let answer =
        response.as_bytes().iter().take(5).fold(0u16, |sum, &b| sum.wrapping_add(u16::from(b)));
    challenge_checksum(password, positions) == answer
}

pub fn challenge_positions(length: usize, count: usize) -> Vec<usize> {
    if length == 0 {
        return Vec::new();
    }
    let mut rng = rand::thread_rng();
    rand::seq::index::sample(&mut rng, length, count.min(length))
        .into_iter()
        .map(|i| i + 1)
        .collect()
}

impl Local {
    pub fn new(store: store::Handle, sysop: Option<Sysop>) -> Result<Self, Error> {
        if let Some(sysop) = &sysop {
            let call = sysop.call.to_string();
            store.grant(&call, Role::Sysop)?;
            let current = store.get(&call)?.map(|r| r.password_hash).unwrap_or_default();
            if !verify_hash(&current, &sysop.password) {
                let hash = hash_password(&sysop.password)
                    .ok_or_else(|| Error::Hashing("password hashing failed".into()))?;
                let registration = sysop.registration.clone();
                store.update(&call, move |r| {
                    r.password_hash = hash;
                    r.srp_salt = registration.salt;
                    r.srp_verifier = registration.verifier;
                    r.flags.insert(Flags::HAS_PASSWORD | Flags::HAS_SRP);
                })?;
            }
        }
        Ok(Self { store, sysop, pending: Mutex::new(HashMap::new()) })
    }

    fn sysop_named(&self, call: &str) -> Option<&Sysop> {
        self.sysop.as_ref().filter(|s| s.call.to_string().eq_ignore_ascii_case(call))
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<Token, (srp::ServerSession, Instant)>> {
        let mut pending = self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.retain(|_, (_, issued)| issued.elapsed() < CHALLENGE_TTL);
        pending
    }
}

#[async_trait::async_trait]
impl Identity for Local {
    async fn verify(&self, call: &str, password: &str) -> Result<Verified, Error> {
        let call = call.to_ascii_uppercase();
        let record = self.store.get(&call)?;
        if record.as_ref().is_some_and(|r| r.flags.contains(Flags::DISABLED)) {
            return Ok(Verified::Disabled);
        }
        if let Some(sysop) = self.sysop_named(&call)
            && bool::from(sysop.password.as_bytes().ct_eq(password.as_bytes()))
        {
            return Ok(Verified::Authenticated { sysop: true });
        }
        let Some(record) = record else { return Ok(Verified::Failed) };
        let password = password.to_string();
        let hash = record.password_hash.clone();
        let matched = tokio::task::spawn_blocking(move || verify_hash(&hash, &password))
            .await
            .map_err(|e| Error::Hashing(format!("password check: {e}")))?;
        Ok(if matched {
            Verified::Authenticated { sysop: self.store.roles(&call)?.contains(&Role::Sysop) }
        } else {
            Verified::Failed
        })
    }

    async fn is_sysop(&self, call: &str) -> Result<bool, Error> {
        Ok(self.store.roles(call)?.contains(&Role::Sysop))
    }

    async fn set_password(&self, call: &str, password: &str) -> Result<(), Error> {
        let call = call.to_ascii_uppercase();
        if password.is_empty() {
            return Ok(self.store.update(&call, |r| {
                r.password_hash.clear();
                r.srp_salt.clear();
                r.srp_verifier.clear();
                r.flags.remove(Flags::HAS_PASSWORD | Flags::HAS_SRP);
            })?);
        }
        let password = password.to_string();
        let username = call.clone();
        let (hash, registration) = tokio::task::spawn_blocking(move || {
            (hash_password(&password), srp::register(username.as_bytes(), password.as_bytes()))
        })
        .await
        .map_err(|e| Error::Hashing(format!("password hashing: {e}")))?;
        let hash = hash.ok_or_else(|| Error::Hashing("password hashing failed".into()))?;
        Ok(self.store.update(&call, move |r| {
            r.password_hash = hash;
            r.srp_salt = registration.salt;
            r.srp_verifier = registration.verifier;
            r.flags.insert(Flags::HAS_PASSWORD | Flags::HAS_SRP);
        })?)
    }

    async fn srp_challenge(&self, call: &str) -> Result<Option<Challenge>, Error> {
        let call = call.to_ascii_uppercase();
        let (salt, verifier) = match self.sysop_named(&call) {
            Some(sysop) => (sysop.registration.salt.clone(), sysop.registration.verifier.clone()),
            None => match self.store.get(&call)? {
                Some(record) if record.has_srp() => (record.srp_salt, record.srp_verifier),
                _ => return Ok(None),
            },
        };
        let session = srp::ServerSession::new(&salt, &verifier);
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

    async fn ssh_keys(&self, call: &str) -> Result<String, Error> {
        Ok(self.store.get(call)?.map(|r| r.ssh_keys).unwrap_or_default())
    }

    async fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), Error> {
        let keys = keys.to_string();
        Ok(self.store.update(call, move |r| r.ssh_keys = keys)?)
    }

    async fn flags(&self, call: &str) -> Result<Flags, Error> {
        Ok(self.store.get(call)?.map(|r| r.flags).unwrap_or_default())
    }

    async fn set_flags(&self, call: &str, flags: Flags) -> Result<(), Error> {
        Ok(self.store.update(call, move |r| r.flags = flags)?)
    }

    async fn roles(&self, call: &str) -> Result<Vec<Role>, Error> {
        Ok(self.store.roles(call)?)
    }

    async fn grant(&self, call: &str, role: Role) -> Result<(), Error> {
        Ok(self.store.grant(call, role)?)
    }

    async fn revoke(&self, call: &str, role: Role) -> Result<(), Error> {
        Ok(self.store.revoke(call, role)?)
    }

    async fn sysop_challenge(&self) -> Result<Option<Positions>, Error> {
        Ok(self.sysop.as_ref().and_then(|s| {
            Positions::new(challenge_positions(s.password.len(), CHALLENGE_POSITIONS))
        }))
    }

    async fn sysop_answer(&self, positions: &Positions, response: &str) -> Result<bool, Error> {
        Ok(self
            .sysop
            .as_ref()
            .is_some_and(|s| challenge_answered(&s.password, positions.as_slice(), response)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn n7lem() -> station::Id {
        station::Id::parse("N7LEM").unwrap()
    }

    fn local_with_sysop() -> Local {
        Local::new(store::Handle::in_memory(), Sysop::new(n7lem(), "s3cret")).unwrap()
    }

    #[tokio::test]
    async fn the_configured_sysop_password_authenticates_the_station_callsign_as_sysop() {
        let local = local_with_sysop();
        assert_eq!(
            local.verify("N7LEM", "s3cret").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert_eq!(
            local.verify("n7lem", "s3cret").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert_eq!(local.verify("N7LEM", "wrong").await.unwrap(), Verified::Failed);
        assert_eq!(local.verify("K1ABC", "s3cret").await.unwrap(), Verified::Failed);
        assert!(local.is_sysop("n7lem").await.unwrap());
        assert!(!local.is_sysop("K1ABC").await.unwrap());
    }

    #[tokio::test]
    async fn without_a_sysop_password_nobody_is_sysop_by_configuration() {
        let local = Local::new(store::Handle::in_memory(), None).unwrap();
        assert!(!local.is_sysop("N7LEM").await.unwrap());
        assert_eq!(local.verify("N7LEM", "anything").await.unwrap(), Verified::Failed);
        assert!(local.sysop_challenge().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_set_password_verifies_and_an_empty_one_clears_it() {
        let local = local_with_sysop();
        local.set_password("K1ABC", "hunter2").await.unwrap();
        assert_eq!(
            local.verify("K1ABC", "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(
            local.verify("k1abc", "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(local.verify("K1ABC", "hunter3").await.unwrap(), Verified::Failed);
        assert_eq!(local.flags("K1ABC").await.unwrap(), Flags::HAS_PASSWORD | Flags::HAS_SRP);
        local.set_password("K1ABC", "").await.unwrap();
        assert_eq!(local.verify("K1ABC", "hunter2").await.unwrap(), Verified::Failed);
        assert_eq!(local.flags("K1ABC").await.unwrap(), Flags::empty());
        assert!(local.srp_challenge("K1ABC").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_callsign_with_the_sysop_role_is_one_and_a_disabled_account_is_told_so() {
        let local = local_with_sysop();
        local.set_password("K1ABC", "hunter2").await.unwrap();
        assert_eq!(local.roles("K1ABC").await.unwrap(), vec![]);
        local.grant("K1ABC", Role::Sysop).await.unwrap();
        assert_eq!(local.roles("k1abc").await.unwrap(), vec![Role::Sysop]);
        assert!(local.is_sysop("K1ABC").await.unwrap());
        assert_eq!(
            local.verify("K1ABC", "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        local.revoke("K1ABC", Role::Sysop).await.unwrap();
        assert!(!local.is_sysop("K1ABC").await.unwrap());
        local.set_flags("K1ABC", Flags::HAS_PASSWORD | Flags::DISABLED).await.unwrap();
        assert_eq!(local.verify("K1ABC", "hunter2").await.unwrap(), Verified::Disabled);
    }

    #[tokio::test]
    async fn the_configured_sysop_password_is_written_where_another_program_verifies_it() {
        let store = store::Handle::in_memory();
        let _noded = Local::new(store.clone(), Sysop::new(n7lem(), "s3cret")).unwrap();
        let usrv = Local::new(store.clone(), None).unwrap();
        assert_eq!(
            usrv.verify("N7LEM", "s3cret").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert_eq!(usrv.verify("N7LEM", "wrong").await.unwrap(), Verified::Failed);
        assert!(usrv.srp_challenge("N7LEM").await.unwrap().is_some());
        let hash = store.get("N7LEM").unwrap().unwrap().password_hash;
        let _again = Local::new(store.clone(), Sysop::new(n7lem(), "s3cret")).unwrap();
        assert_eq!(
            store.get("N7LEM").unwrap().unwrap().password_hash,
            hash,
            "an unchanged password is not rewritten"
        );
        let _changed = Local::new(store.clone(), Sysop::new(n7lem(), "n3w")).unwrap();
        assert_eq!(
            usrv.verify("N7LEM", "n3w").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
    }

    #[tokio::test]
    async fn the_configured_sysop_holds_the_role_in_the_database() {
        let store = store::Handle::in_memory();
        let local = Local::new(store.clone(), Sysop::new(n7lem(), "s3cret")).unwrap();
        assert_eq!(store.roles("N7LEM").unwrap(), vec![Role::Sysop]);
        assert!(local.is_sysop("n7lem").await.unwrap());
    }

    #[tokio::test]
    async fn srp_proves_a_user_and_the_sysop_and_refuses_a_wrong_proof() {
        let local = local_with_sysop();
        local.set_password("K1ABC", "hunter2").await.unwrap();
        for (call, password) in [("K1ABC", "hunter2"), ("N7LEM", "s3cret")] {
            let challenge = local.srp_challenge(call).await.unwrap().unwrap();
            let mut client = srp::ClientSession::new(call.as_bytes(), password.as_bytes());
            let m1 = client.process_challenge(&challenge.salt, &challenge.b_pub);
            let proven = local
                .srp_prove(challenge.token, client.public_ephemeral(), &m1)
                .await
                .unwrap()
                .unwrap();
            client.verify_server(&proven.server_proof).unwrap();
            assert_eq!(client.session_key().unwrap(), proven.session_key.as_slice());
            assert!(
                local
                    .srp_prove(challenge.token, client.public_ephemeral(), &m1)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let challenge = local.srp_challenge("K1ABC").await.unwrap().unwrap();
        let mut client = srp::ClientSession::new(b"K1ABC", b"wrong");
        let m1 = client.process_challenge(&challenge.salt, &challenge.b_pub);
        assert!(
            local
                .srp_prove(challenge.token, client.public_ephemeral(), &m1)
                .await
                .unwrap()
                .is_none()
        );
        assert!(local.srp_challenge("W1AW").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_sysop_challenge_names_five_positions_and_takes_their_characters() {
        let local = local_with_sysop();
        let positions = local.sysop_challenge().await.unwrap().unwrap();
        assert_eq!(positions.as_slice().len(), 5);
        let answer: String =
            positions.as_slice().iter().map(|&p| "s3cret".as_bytes()[p - 1] as char).collect();
        assert!(local.sysop_answer(&positions, &answer).await.unwrap());
        assert!(!local.sysop_answer(&positions, "zzzzz").await.unwrap());
    }

    #[test]
    fn a_challenge_checksum_sums_the_named_characters() {
        assert_eq!(challenge_checksum("ABCDEFGHIJ", &[1, 2, 3, 4, 5]), 65 + 66 + 67 + 68 + 69);
        assert_eq!(challenge_checksum("ABCDEFGHIJ", &[1, 3, 5, 7, 9]), 65 + 67 + 69 + 71 + 73);
        assert_eq!(challenge_checksum("ABC", &[0, 4, 99]), 0);
        assert!(challenge_answered("ABCDEFGHIJ", &[1, 2, 3, 4, 5], "ABCDE"));
        assert!(challenge_answered("ABCDEFGHIJ", &[1, 2, 3, 4, 5], "EDCBA"));
        assert!(!challenge_answered("ABCDEFGHIJ", &[1, 2, 3, 4, 5], "ABCDF"));
        assert!(!challenge_answered("ABCDEFGHIJ", &[1, 2, 3, 4, 5], ""));
    }

    #[test]
    fn challenge_positions_are_distinct_one_based_and_no_more_than_the_password_has() {
        let positions = challenge_positions(10, 5);
        assert_eq!(positions.len(), 5);
        let mut sorted = positions.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 5);
        assert!(positions.iter().all(|p| (1..=10).contains(p)));
        assert_eq!(challenge_positions(3, 5).len(), 3);
        assert!(challenge_positions(0, 5).is_empty());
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
