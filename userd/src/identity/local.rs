// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/Archive/session-daemon.md),
//! [users](/docs/userd/design/users.md)

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use rand::rngs::StdRng;
use rand::{CryptoRng, RngExt, SeedableRng};
use tokio::time::Instant;

use super::totp::Outcome;
use super::{Challenge, Error, Flags, Params, Proven, Role, Roles, Token, Verified, store};
use crate::sync::{Mutex, MutexGuard};
use urf::station;
use userd_client::auth::Code;
use userd_client::srp;

pub const CHALLENGE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argon2Hash(pub(crate) String);

impl Argon2Hash {
    pub(crate) fn of(
        rng: &mut impl CryptoRng,
        params: &Params,
        plain: &str,
    ) -> Result<Self, Error> {
        use argon2::{Argon2, PasswordHasher};
        Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params.clone())
            .hash_password_with_rng(rng, plain.as_bytes())
            .map(|hash| Self(hash.to_string()))
            .map_err(Error::Hashing)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn verifies(&self, plain: &str) -> bool {
        use argon2::{Argon2, PasswordVerifier};
        if plain.is_empty() {
            return false;
        }
        Argon2::default().verify_password(plain.as_bytes(), self.as_str()).is_ok()
    }
}

pub struct Credentials {
    pub hash: Argon2Hash,
    pub srp: srp::Registration,
}

impl Credentials {
    pub fn new(
        rng: &mut impl CryptoRng,
        params: &Params,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Self, Error> {
        if password.is_empty() {
            return Err(Error::EmptyPassword);
        }
        Ok(Self {
            hash: Argon2Hash::of(rng, params, password)?,
            srp: srp::register(rng, operator, password.as_bytes()),
        })
    }
}

#[derive(Clone)]
pub struct Local {
    store: store::Handle,
    rng: Arc<Mutex<StdRng>>,
    pending: Arc<Mutex<HashMap<Token, Pending>>>,
}

struct Pending {
    operator: station::Callsign,
    session: srp::ServerSession,
    issued: Instant,
}

impl Local {
    pub fn new(store: store::Handle) -> Self {
        Self::with_rng(store, rand::make_rng::<StdRng>())
    }

    pub(crate) fn with_rng(store: store::Handle, rng: StdRng) -> Self {
        Self {
            store,
            rng: Arc::new(Mutex::new(rng)),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn rng(&self) -> MutexGuard<'_, StdRng> {
        self.rng.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<Token, Pending>> {
        let mut pending = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.retain(|_, challenge| challenge.issued.elapsed() < CHALLENGE_TTL);
        pending
    }

    pub async fn verify(
        &self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Verified, Error> {
        if self.is_disabled(operator)? {
            return Ok(Verified::Disabled);
        }
        let Some(hash) = self.store.get(operator)?.and_then(|r| r.password_hash) else {
            return Ok(Verified::Failed);
        };
        let password = password.to_string();
        let matched = tokio::task::spawn_blocking(move || hash.verifies(&password)).await?;
        Ok(if matched {
            Verified::Authenticated { roles: self.roles(operator)? }
        } else {
            Verified::Failed
        })
    }

    pub(crate) fn roles(&self, operator: &station::Callsign) -> Result<Roles, Error> {
        Ok(self.store.roles(operator)?)
    }

    pub(crate) fn has_password(&self, operator: &station::Callsign) -> Result<bool, Error> {
        Ok(self.store.get(operator)?.is_some_and(|r| r.password_hash.is_some() || r.srp.is_some()))
    }

    pub async fn set_password(
        &self,
        params: &Params,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<(), Error> {
        if password.is_empty() {
            return Ok(self.store.update(operator, super::store::Record::clear)?);
        }
        let password = password.to_string();
        let username = *operator;
        let params = params.clone();
        let mut rng = StdRng::from_seed(self.rng().random());
        let credentials = tokio::task::spawn_blocking(move || {
            Credentials::new(&mut rng, &params, &username, &password)
        })
        .await??;
        Ok(self.store.update(operator, move |r| r.set(credentials))?)
    }

    pub fn srp_challenge(&self, operator: &station::Callsign) -> Result<Option<Challenge>, Error> {
        let Some(registration) = self.store.get(operator)?.and_then(|r| r.srp) else {
            return Ok(None);
        };
        let (session, token) = {
            let mut rng = self.rng();
            (srp::ServerSession::new(&mut *rng, &registration.verifier), Token(rng.random()))
        };
        let b_pub = session.public_ephemeral().to_vec();
        self.pending()
            .insert(token, Pending { operator: *operator, session, issued: Instant::now() });
        Ok(Some(Challenge { salt: registration.salt, b_pub, token }))
    }

    pub fn srp_prove(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Proven>, Error> {
        let Some(Pending { operator, session, .. }) = self.pending().remove(&token) else {
            return Ok(None);
        };
        if self.is_disabled(&operator)? {
            return Ok(None);
        }
        Ok(session.verify(a_pub, m1).ok().map(|verified| Proven {
            operator,
            server_proof: verified.server_proof,
            session_key: verified.session_key,
        }))
    }

    pub(crate) fn has_totp(&self, operator: &station::Callsign) -> Result<bool, Error> {
        Ok(self.store.has_totp(operator)?)
    }

    pub(crate) fn check_code(
        &self,
        operator: &station::Callsign,
        code: Code,
        now: Timestamp,
    ) -> Result<Verified, Error> {
        if self.is_disabled(operator)? {
            return Ok(Verified::Disabled);
        }
        match self.store.check_code(operator, code, now)? {
            Some(Outcome::Accepted(_)) => {
                Ok(Verified::Authenticated { roles: self.roles(operator)? })
            }
            Some(Outcome::UsedUp) => {
                log::info!("{operator} gave a one-time password that is used up");
                Ok(Verified::Failed)
            }
            Some(Outcome::Refused(until)) => {
                log::info!("{operator} gave a one-time password but is refused until {until}");
                Ok(Verified::Failed)
            }
            Some(Outcome::Wrong) | None => Ok(Verified::Failed),
        }
    }

    pub(crate) fn ssh_keys(&self, operator: &station::Callsign) -> Result<String, Error> {
        Ok(self.store.get(operator)?.map(|r| r.ssh_keys).unwrap_or_default())
    }

    pub fn set_ssh_keys(&self, operator: &station::Callsign, keys: &str) -> Result<(), Error> {
        let keys = keys.to_string();
        Ok(self.store.update(operator, move |r| r.ssh_keys = keys)?)
    }

    pub(crate) fn flags(&self, operator: &station::Callsign) -> Result<Flags, Error> {
        Ok(self.store.get(operator)?.map(|r| r.flags).unwrap_or_default())
    }

    fn is_disabled(&self, operator: &station::Callsign) -> Result<bool, Error> {
        Ok(self.flags(operator)?.contains(Flags::DISABLED))
    }

    pub(crate) fn set_flags(
        &self,
        operator: &station::Callsign,
        flags: Flags,
    ) -> Result<(), Error> {
        Ok(self.store.update(operator, move |r| r.flags = flags)?)
    }

    pub(crate) fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        Ok(self.store.grant(operator, role)?)
    }

    pub(crate) fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        Ok(self.store.revoke(operator, role)?)
    }
}

#[cfg(all(test, userd_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::add_sysop;
    use crate::identity::totp::Secret;
    use crate::test_util::password_hash;

    fn local() -> Local {
        Local::with_rng(store::Handle::in_memory(), StdRng::seed_from_u64(1))
    }

    fn who(text: &str) -> station::Callsign {
        station::Callsign::of(text).unwrap()
    }

    #[tokio::test]
    async fn a_callsign_the_database_does_not_know_is_nobody() {
        let local = local();
        assert_eq!(local.roles(&who("N7LEM")).unwrap(), Roles::default());
        assert!(!local.has_password(&who("N7LEM")).unwrap());
        assert_eq!(local.verify(&who("N7LEM"), "anything").await.unwrap(), Verified::Failed);
        assert!(local.srp_challenge(&who("N7LEM")).unwrap().is_none());
    }

    #[tokio::test]
    async fn a_set_password_verifies_and_an_empty_one_clears_it() {
        let local = local();
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        assert!(local.has_password(&who("K1ABC")).unwrap());
        assert_eq!(
            local.verify(&who("K1ABC"), "hunter2").await.unwrap(),
            Verified::Authenticated { roles: Roles::default() }
        );
        assert_eq!(
            local.verify(&who("k1abc"), "hunter2").await.unwrap(),
            Verified::Authenticated { roles: Roles::default() }
        );
        assert_eq!(local.verify(&who("K1ABC"), "hunter3").await.unwrap(), Verified::Failed);
        assert_eq!(local.verify(&who("K1ABC"), "").await.unwrap(), Verified::Failed);
        assert_eq!(local.flags(&who("K1ABC")).unwrap(), Flags::empty());
        local.set_password(&password_hash(), &who("K1ABC"), "").await.unwrap();
        assert!(!local.has_password(&who("K1ABC")).unwrap());
        assert_eq!(local.verify(&who("K1ABC"), "hunter2").await.unwrap(), Verified::Failed);
        assert!(local.srp_challenge(&who("K1ABC")).unwrap().is_none());
    }

    #[tokio::test]
    async fn a_callsign_with_the_sysop_role_is_one_and_a_disabled_account_is_told_so() {
        let local = local();
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        assert_eq!(local.roles(&who("K1ABC")).unwrap(), Roles::default());
        local.grant(&who("K1ABC"), Role::Sysop).unwrap();
        assert_eq!(local.roles(&who("K1ABC")).unwrap(), Role::Sysop.into());
        assert_eq!(
            local.verify(&who("K1ABC"), "hunter2").await.unwrap(),
            Verified::Authenticated { roles: Role::Sysop.into() }
        );
        local.revoke(&who("K1ABC"), Role::Sysop).unwrap();
        assert_eq!(local.roles(&who("K1ABC")).unwrap(), Roles::default());
        local.set_flags(&who("K1ABC"), Flags::DISABLED).unwrap();
        assert_eq!(local.verify(&who("K1ABC"), "hunter2").await.unwrap(), Verified::Disabled);
    }

    #[tokio::test]
    async fn the_sysop_a_station_is_set_up_with_can_prove_it_at_the_node() {
        let store = store::Handle::in_memory();
        add_sysop(&store, &mut StdRng::seed_from_u64(5), &password_hash(), &who("kz2x"), "hunter2")
            .unwrap();

        let node = Local::new(store.clone());
        assert_eq!(node.roles(&who("KZ2X")).unwrap(), Role::Sysop.into());
        assert_eq!(
            node.verify(&who("KZ2X"), "hunter2").await.unwrap(),
            Verified::Authenticated { roles: Role::Sysop.into() }
        );
        assert!(node.has_password(&who("KZ2X")).unwrap());
        assert_eq!(
            node.srp_challenge(&who("KZ2X")).unwrap().map(|challenge| challenge.salt),
            Some(vec![
                217, 224, 236, 133, 97, 13, 92, 116, 168, 135, 209, 212, 251, 141, 40, 167, 58, 71,
                95, 64, 25, 38, 134, 191, 235, 87, 24, 134, 18, 188, 146, 93
            ]),
            "PASSWORD at the node proves by SRP, so the row needs a verifier"
        );
        assert!(matches!(
            add_sysop(&store, &mut StdRng::seed_from_u64(5), &password_hash(), &who("KZ2X"), ""),
            Err(Error::EmptyPassword)
        ));
    }

    #[tokio::test]
    async fn a_row_one_program_writes_is_the_row_another_reads() {
        let store = store::Handle::in_memory();
        let ubbnode = Local::new(store.clone());
        ubbnode.set_password(&password_hash(), &who("N7LEM"), "s3cret").await.unwrap();
        ubbnode.grant(&who("N7LEM"), Role::Sysop).unwrap();

        let stationd = Local::new(store.clone());
        assert_eq!(
            stationd.verify(&who("N7LEM"), "s3cret").await.unwrap(),
            Verified::Authenticated { roles: Role::Sysop.into() }
        );
        assert_eq!(stationd.verify(&who("N7LEM"), "wrong").await.unwrap(), Verified::Failed);
        assert!(stationd.srp_challenge(&who("N7LEM")).unwrap().is_some());
    }

    #[tokio::test]
    async fn srp_proves_a_user_and_refuses_a_wrong_proof() {
        let local = local();
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        let challenge = local.srp_challenge(&who("K1ABC")).unwrap().unwrap();
        let client =
            srp::ClientSession::new(&mut StdRng::seed_from_u64(2), &who("K1ABC"), b"hunter2");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, proved) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
        let proven = local.srp_prove(challenge.token, &a_pub, &m1).unwrap().unwrap();
        proved.verify_server(&proven.server_proof).unwrap();
        assert_eq!(proved.session_key(), proven.session_key.as_slice());
        assert!(
            local.srp_prove(challenge.token, &a_pub, &m1).unwrap().is_none(),
            "a challenge is answered once"
        );

        let challenge = local.srp_challenge(&who("K1ABC")).unwrap().unwrap();
        let client =
            srp::ClientSession::new(&mut StdRng::seed_from_u64(3), &who("K1ABC"), b"wrong");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
        assert!(local.srp_prove(challenge.token, &a_pub, &m1).unwrap().is_none());
        assert!(local.srp_challenge(&who("W1AW")).unwrap().is_none());
    }

    #[tokio::test]
    async fn a_disabled_users_right_proof_is_refused() {
        let local = local();
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        local.set_flags(&who("K1ABC"), Flags::DISABLED).unwrap();
        let challenge = local.srp_challenge(&who("K1ABC")).unwrap().unwrap();
        let client =
            srp::ClientSession::new(&mut StdRng::seed_from_u64(5), &who("K1ABC"), b"hunter2");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
        assert!(local.srp_prove(challenge.token, &a_pub, &m1).unwrap().is_none());
    }

    #[tokio::test]
    async fn a_user_disabled_after_the_challenge_is_refused() {
        let local = local();
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        let challenge = local.srp_challenge(&who("K1ABC")).unwrap().unwrap();
        let client =
            srp::ClientSession::new(&mut StdRng::seed_from_u64(6), &who("K1ABC"), b"hunter2");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();
        local.set_flags(&who("K1ABC"), Flags::DISABLED).unwrap();
        assert!(local.srp_prove(challenge.token, &a_pub, &m1).unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_challenge_not_answered_within_its_ttl_is_forgotten() {
        let local = local();
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        let challenge = local.srp_challenge(&who("K1ABC")).unwrap().unwrap();
        let client =
            srp::ClientSession::new(&mut StdRng::seed_from_u64(4), &who("K1ABC"), b"hunter2");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).unwrap();

        tokio::time::advance(CHALLENGE_TTL).await;
        assert!(local.srp_prove(challenge.token, &a_pub, &m1).unwrap().is_none());
    }

    const NOW: Timestamp = Timestamp::constant(1_111_111_111, 0);
    const THIS_STEP: &str = "050471";
    const NEXT_STEP: &str = "266759";

    fn rfc_secret() -> Secret {
        Secret::from(*b"12345678901234567890")
    }

    fn checked(local: &Local, call: &str, code: &str) -> Verified {
        checked_after(local, 0, call, code)
    }

    fn checked_after(local: &Local, seconds: i64, call: &str, code: &str) -> Verified {
        let now = NOW + jiff::SignedDuration::from_secs(seconds);
        local.check_code(&who(call), code.parse().unwrap(), now).unwrap()
    }

    #[test]
    fn a_code_proves_the_user_whose_secret_it_is_from_and_only_once() {
        let local = local();
        assert!(!local.has_totp(&who("K1ABC")).unwrap());
        assert_eq!(checked(&local, "K1ABC", THIS_STEP), Verified::Failed, "K1ABC has no secret");

        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert!(local.has_totp(&who("k1abc")).unwrap());
        assert_eq!(checked(&local, "W1AW", THIS_STEP), Verified::Failed);
        assert_eq!(
            checked(&local, "K1ABC", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() }
        );
        assert_eq!(checked(&local, "K1ABC", THIS_STEP), Verified::Failed);

        local.grant(&who("K1ABC"), Role::Sysop).unwrap();
        assert_eq!(
            checked_after(&local, 30, "K1ABC", NEXT_STEP),
            Verified::Authenticated { roles: Role::Sysop.into() }
        );
        assert_eq!(checked_after(&local, 30, "K1ABC", NEXT_STEP), Verified::Failed);
    }

    #[test]
    fn a_wrong_code_refuses_the_users_codes_in_every_program_and_uses_none_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.db");
        let one = Local::new(store::Handle::open(&path).unwrap());
        one.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        one.store.set_totp(&who("W1AW"), &rfc_secret()).unwrap();
        assert_eq!(checked(&one, "K1ABC", "000000"), Verified::Failed);

        let two = Local::new(store::Handle::open(&path).unwrap());
        assert_eq!(checked_after(&two, 29, "K1ABC", THIS_STEP), Verified::Failed);
        assert_eq!(
            checked_after(&two, 29, "W1AW", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() },
            "another user is not refused"
        );
        assert_eq!(
            checked_after(&two, 30, "K1ABC", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() }
        );
    }

    #[test]
    fn a_new_secret_starts_with_no_wrong_codes() {
        let local = local();
        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert_eq!(checked(&local, "K1ABC", "000000"), Verified::Failed);
        assert_eq!(checked(&local, "K1ABC", THIS_STEP), Verified::Failed);
        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert_eq!(
            checked(&local, "K1ABC", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() }
        );
    }

    #[tokio::test]
    async fn a_wrong_code_does_not_refuse_the_password() {
        let local = local();
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert_eq!(checked(&local, "K1ABC", "000000"), Verified::Failed);
        assert_eq!(
            local.verify(&who("K1ABC"), "hunter2").await.unwrap(),
            Verified::Authenticated { roles: Roles::default() }
        );
    }

    #[test]
    fn a_disabled_user_is_refused_and_their_code_is_not_used_up() {
        let local = local();
        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        local.set_flags(&who("K1ABC"), Flags::DISABLED).unwrap();
        assert_eq!(checked(&local, "K1ABC", THIS_STEP), Verified::Disabled);
        local.set_flags(&who("K1ABC"), Flags::empty()).unwrap();
        assert_eq!(
            checked(&local, "K1ABC", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() }
        );
    }

    #[test]
    fn a_new_secret_replaces_the_old_one_and_a_removed_one_proves_nothing() {
        let local = local();
        let replaced = Secret::random(&mut StdRng::seed_from_u64(5));
        local.store.set_totp(&who("K1ABC"), &replaced).unwrap();
        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert_eq!(
            checked(&local, "K1ABC", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() }
        );
        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert_eq!(
            checked(&local, "K1ABC", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() },
            "no code of a new secret has been used"
        );
        local.store.remove_totp(&who("K1ABC")).unwrap();
        assert!(!local.has_totp(&who("K1ABC")).unwrap());
        assert_eq!(checked(&local, "K1ABC", NEXT_STEP), Verified::Failed);
    }

    #[tokio::test]
    async fn a_password_and_a_secret_are_set_and_cleared_apart() {
        let local = local();
        local.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert!(!local.has_password(&who("K1ABC")).unwrap());
        local.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        local.set_password(&password_hash(), &who("K1ABC"), "").await.unwrap();
        assert!(local.has_totp(&who("K1ABC")).unwrap());
    }

    #[test]
    fn a_code_accepted_by_one_program_is_used_up_for_every_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.db");
        let one = Local::new(store::Handle::open(&path).unwrap());
        one.store.set_totp(&who("K1ABC"), &rfc_secret()).unwrap();
        assert_eq!(
            checked(&one, "K1ABC", THIS_STEP),
            Verified::Authenticated { roles: Roles::default() }
        );
        let two = Local::new(store::Handle::open(&path).unwrap());
        assert_eq!(checked(&two, "K1ABC", THIS_STEP), Verified::Failed);
        assert_eq!(
            checked_after(&two, 30, "K1ABC", NEXT_STEP),
            Verified::Authenticated { roles: Roles::default() }
        );
        assert_eq!(checked_after(&one, 30, "K1ABC", NEXT_STEP), Verified::Failed);
    }

    #[tokio::test]
    async fn a_password_is_hashed_at_the_work_factor_it_is_given() {
        let least = Params::new(8, 1, 1, None).unwrap();
        let store = store::Handle::in_memory();
        add_sysop(&store, &mut StdRng::seed_from_u64(5), &least, &who("KZ2X"), "s3cret").unwrap();
        let local = Local::with_rng(store.clone(), StdRng::seed_from_u64(1));
        local.set_password(&least, &who("K1ABC"), "hunter2").await.unwrap();

        let factor = |call: &str| {
            let hash = store.get(&who(call)).unwrap().unwrap().password_hash.unwrap();
            hash.as_str().split('$').take(4).map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(factor("KZ2X"), ["", "argon2id", "v=19", "m=8,t=1,p=1"]);
        assert_eq!(factor("K1ABC"), ["", "argon2id", "v=19", "m=8,t=1,p=1"]);
        assert_eq!(
            local.verify(&who("K1ABC"), "hunter2").await.unwrap(),
            Verified::Authenticated { roles: Roles::default() }
        );
        assert_eq!(
            local.verify(&who("KZ2X"), "s3cret").await.unwrap(),
            Verified::Authenticated { roles: Role::Sysop.into() }
        );
    }

    #[test]
    fn an_argon2_hash_verifies_its_password_only() {
        let hash =
            Argon2Hash::of(&mut StdRng::seed_from_u64(5), &password_hash(), "hunter2").unwrap();
        assert!(hash.verifies("hunter2"));
        assert!(!hash.verifies("hunter3"));
        assert!(!hash.verifies(""));
        assert!(!Argon2Hash(String::new()).verifies("hunter2"));
    }
}
