// SPDX-License-Identifier: MIT

//! Design: [session-daemon](/docs/design/session-daemon.md),
//! [authentication](/docs/design/authentication.md)

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rand::rngs::StdRng;
use rand::{CryptoRng, Rng, RngCore, SeedableRng};
use tokio::time::Instant;

use super::{Challenge, Error, Flags, Proven, Role, Token, Verified, store};
use crate::types::crypto::srp;
use crate::types::station;

pub const CHALLENGE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argon2Hash(pub(crate) String);

impl Argon2Hash {
    pub fn of(rng: &mut (impl CryptoRng + RngCore), plain: &str) -> Result<Self, Error> {
        use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
        let salt = SaltString::generate(rng);
        Argon2::default()
            .hash_password(plain.as_bytes(), &salt)
            .map(|hash| Self(hash.to_string()))
            .map_err(Error::Hashing)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn verifies(&self, plain: &str) -> bool {
        use argon2::{Argon2, PasswordVerifier, password_hash::PasswordHash};
        if plain.is_empty() {
            return false;
        }
        match PasswordHash::new(&self.0) {
            Ok(parsed) => Argon2::default().verify_password(plain.as_bytes(), &parsed).is_ok(),
            Err(_) => false,
        }
    }
}

pub struct Credentials {
    pub hash: Argon2Hash,
    pub srp: srp::Registration,
}

impl Credentials {
    pub fn new(
        rng: &mut (impl CryptoRng + RngCore),
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Self, Error> {
        if password.is_empty() {
            return Err(Error::EmptyPassword);
        }
        Ok(Self {
            hash: Argon2Hash::of(rng, password)?,
            srp: srp::register(rng, operator.as_bytes(), password.as_bytes()),
        })
    }
}

#[derive(Clone)]
pub struct Local {
    store: store::Handle,
    rng: Arc<Mutex<StdRng>>,
    pending: Arc<Mutex<HashMap<Token, (srp::ServerSession, Instant)>>>,
}

impl Local {
    pub fn new(store: store::Handle) -> Self {
        Self::with_rng(store, StdRng::from_entropy())
    }

    pub fn with_rng(store: store::Handle, rng: StdRng) -> Self {
        Self {
            store,
            rng: Arc::new(Mutex::new(rng)),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn rng(&self) -> MutexGuard<'_, StdRng> {
        self.rng.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<Token, (srp::ServerSession, Instant)>> {
        let mut pending = self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.retain(|_, (_, issued)| issued.elapsed() < CHALLENGE_TTL);
        pending
    }

    pub async fn verify(
        &self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Verified, Error> {
        let record = self.store.get(operator)?;
        if record.as_ref().is_some_and(|r| r.flags.contains(Flags::DISABLED)) {
            return Ok(Verified::Disabled);
        }
        let Some(hash) = record.and_then(|r| r.password_hash) else {
            return Ok(Verified::Failed);
        };
        let password = password.to_string();
        let matched = tokio::task::spawn_blocking(move || hash.verifies(&password)).await?;
        Ok(if matched {
            Verified::Authenticated { sysop: self.store.roles(operator)?.contains(&Role::Sysop) }
        } else {
            Verified::Failed
        })
    }

    pub async fn is_sysop(&self, operator: &station::Callsign) -> Result<bool, Error> {
        Ok(self.store.roles(operator)?.contains(&Role::Sysop))
    }

    pub async fn has_password(&self, operator: &station::Callsign) -> Result<bool, Error> {
        Ok(self.store.get(operator)?.is_some_and(|r| r.password_hash.is_some() || r.srp.is_some()))
    }

    pub async fn set_password(
        &self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<(), Error> {
        if password.is_empty() {
            return Ok(self.store.update(operator, |r| r.clear())?);
        }
        let password = password.to_string();
        let username = operator.clone();
        let mut rng = StdRng::from_seed(self.rng().r#gen());
        let credentials =
            tokio::task::spawn_blocking(move || Credentials::new(&mut rng, &username, &password))
                .await??;
        Ok(self.store.update(operator, move |r| r.set(credentials))?)
    }

    pub async fn srp_challenge(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<Challenge>, Error> {
        let Some(registration) = self.store.get(operator)?.and_then(|r| r.srp) else {
            return Ok(None);
        };
        let (session, token) = {
            let mut rng = self.rng();
            (srp::ServerSession::new(&mut *rng, &registration.verifier), Token(rng.r#gen()))
        };
        let b_pub = session.public_ephemeral().to_vec();
        self.pending().insert(token, (session, Instant::now()));
        Ok(Some(Challenge { salt: registration.salt, b_pub, token }))
    }

    pub async fn srp_prove(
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

    pub async fn ssh_keys(&self, operator: &station::Callsign) -> Result<String, Error> {
        Ok(self.store.get(operator)?.map(|r| r.ssh_keys).unwrap_or_default())
    }

    pub async fn set_ssh_keys(
        &self,
        operator: &station::Callsign,
        keys: &str,
    ) -> Result<(), Error> {
        let keys = keys.to_string();
        Ok(self.store.update(operator, move |r| r.ssh_keys = keys)?)
    }

    pub async fn flags(&self, operator: &station::Callsign) -> Result<Flags, Error> {
        Ok(self.store.get(operator)?.map(|r| r.flags).unwrap_or_default())
    }

    pub async fn set_flags(&self, operator: &station::Callsign, flags: Flags) -> Result<(), Error> {
        Ok(self.store.update(operator, move |r| r.flags = flags)?)
    }

    pub async fn roles(&self, operator: &station::Callsign) -> Result<Vec<Role>, Error> {
        Ok(self.store.roles(operator)?)
    }

    pub async fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        Ok(self.store.grant(operator, role)?)
    }

    pub async fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        Ok(self.store.revoke(operator, role)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> Local {
        Local::with_rng(store::Handle::in_memory(), StdRng::seed_from_u64(1))
    }

    fn who(text: &str) -> station::Callsign {
        station::Callsign::of(text).unwrap()
    }

    #[tokio::test]
    async fn a_callsign_the_database_does_not_know_is_nobody() {
        let local = local();
        assert!(!local.is_sysop(&who("N7LEM")).await.unwrap());
        assert!(!local.has_password(&who("N7LEM")).await.unwrap());
        assert_eq!(local.verify(&who("N7LEM"), "anything").await.unwrap(), Verified::Failed);
        assert!(local.srp_challenge(&who("N7LEM")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_set_password_verifies_and_an_empty_one_clears_it() {
        let local = local();
        local.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        assert!(local.has_password(&who("K1ABC")).await.unwrap());
        assert_eq!(
            local.verify(&who("K1ABC"), "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(
            local.verify(&who("k1abc"), "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(local.verify(&who("K1ABC"), "hunter3").await.unwrap(), Verified::Failed);
        assert_eq!(local.verify(&who("K1ABC"), "").await.unwrap(), Verified::Failed);
        assert_eq!(local.flags(&who("K1ABC")).await.unwrap(), Flags::empty());
        local.set_password(&who("K1ABC"), "").await.unwrap();
        assert!(!local.has_password(&who("K1ABC")).await.unwrap());
        assert_eq!(local.verify(&who("K1ABC"), "hunter2").await.unwrap(), Verified::Failed);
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
        local.set_flags(&who("K1ABC"), Flags::DISABLED).await.unwrap();
        assert_eq!(local.verify(&who("K1ABC"), "hunter2").await.unwrap(), Verified::Disabled);
    }

    #[tokio::test]
    async fn the_sysop_a_station_is_set_up_with_can_prove_it_at_the_node() {
        let store = store::Handle::in_memory();
        crate::identity::add_sysop(&store, &who("kz2x"), "hunter2").unwrap();

        let node = Local::new(store.clone());
        assert!(node.is_sysop(&who("KZ2X")).await.unwrap());
        assert_eq!(
            node.verify(&who("KZ2X"), "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert!(node.has_password(&who("KZ2X")).await.unwrap());
        assert!(
            node.srp_challenge(&who("KZ2X")).await.unwrap().is_some(),
            "PASSWORD at the node proves by SRP, so the row needs a verifier (usrv-pvl)"
        );
        assert!(matches!(
            crate::identity::add_sysop(&store, &who("KZ2X"), ""),
            Err(Error::EmptyPassword)
        ));
    }

    #[tokio::test]
    async fn a_row_one_program_writes_is_the_row_another_reads() {
        let store = store::Handle::in_memory();
        let noded = Local::new(store.clone());
        noded.set_password(&who("N7LEM"), "s3cret").await.unwrap();
        noded.grant(&who("N7LEM"), Role::Sysop).await.unwrap();

        let usrv = Local::new(store.clone());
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
        let client = srp::ClientSession::new(&mut StdRng::seed_from_u64(2), b"K1ABC", b"hunter2");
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
        let client = srp::ClientSession::new(&mut StdRng::seed_from_u64(3), b"K1ABC", b"wrong");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
        assert!(local.srp_prove(challenge.token, &a_pub, &m1).await.unwrap().is_none());
        assert!(local.srp_challenge(&who("W1AW")).await.unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_challenge_not_answered_within_its_ttl_is_forgotten() {
        let local = local();
        local.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let challenge = local.srp_challenge(&who("K1ABC")).await.unwrap().unwrap();
        let client = srp::ClientSession::new(&mut StdRng::seed_from_u64(4), b"K1ABC", b"hunter2");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();

        tokio::time::advance(CHALLENGE_TTL).await;
        assert!(local.srp_prove(challenge.token, &a_pub, &m1).await.unwrap().is_none());
    }

    #[test]
    fn an_argon2_hash_verifies_its_password_only() {
        let hash = Argon2Hash::of(&mut StdRng::seed_from_u64(5), "hunter2").unwrap();
        assert!(hash.verifies("hunter2"));
        assert!(!hash.verifies("hunter3"));
        assert!(!hash.verifies(""));
        assert!(!Argon2Hash("".into()).verifies("hunter2"));
    }
}
