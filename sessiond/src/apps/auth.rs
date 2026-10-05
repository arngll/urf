// SPDX-License-Identifier: ISC

//! Design: [authentication](/docs/design/authentication.md),
//! [session-daemon](/docs/design/session-daemon.md)

use crate::identity::{self, Challenge, Flags, Local, Proven, Role, Token, Verified};
use crate::types::station;

#[derive(Debug, Clone)]
pub struct Config {
    pub node_id: station::Id,
}

impl Config {
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self { node_id: crate::test_util::test_call() }
    }
}

impl From<&crate::types::station::Config> for Config {
    fn from(sc: &crate::types::station::Config) -> Self {
        Self { node_id: sc.station.id.clone() }
    }
}

#[derive(Clone)]
pub struct AuthService {
    config: Config,
    identity: Local,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService").field("config", &self.config).finish_non_exhaustive()
    }
}

impl AuthService {
    pub fn new(config: Config, identity: Local) -> Self {
        Self { config, identity }
    }

    pub fn identity(&self) -> &Local {
        &self.identity
    }

    pub(crate) async fn verify_password(
        &self,
        operator: &station::Callsign,
        password: &str,
    ) -> Verified {
        self.identity.verify(operator, password).await.unwrap_or_else(|e| {
            log::warn!("verifying {operator}: {e}");
            Verified::Failed
        })
    }

    pub(crate) fn is_disabled(&self, operator: &station::Callsign) -> bool {
        self.flags(operator).contains(Flags::DISABLED)
    }

    pub(crate) fn has_password(&self, operator: &station::Callsign) -> bool {
        self.identity.has_password(operator).unwrap_or_else(|e| {
            log::warn!("asking whether {operator} has a password: {e}");
            false
        })
    }

    pub(crate) fn is_sysop(&self, operator: &station::Callsign) -> bool {
        self.identity.is_sysop(operator).unwrap_or_else(|e| {
            log::warn!("asking whether {operator} is sysop: {e}");
            false
        })
    }

    pub(crate) fn srp_challenge(&self, operator: &station::Callsign) -> Option<Challenge> {
        self.identity.srp_challenge(operator).unwrap_or_else(|e| {
            log::warn!("SRP challenge for {operator}: {e}");
            None
        })
    }

    pub(crate) fn finish_srp(&self, token: Token, a_pub: &[u8], m1: &[u8]) -> Option<Proven> {
        self.identity.srp_prove(token, a_pub, m1)
    }

    pub(crate) async fn set_password(
        &self,
        params: &identity::Params,
        operator: &station::Callsign,
        plain: &str,
    ) -> Result<(), identity::Error> {
        self.identity.set_password(params, operator, plain).await
    }

    pub(crate) fn ssh_keys(&self, operator: &station::Callsign) -> String {
        self.identity.ssh_keys(operator).unwrap_or_else(|e| {
            log::warn!("SSH keys for {operator}: {e}");
            String::new()
        })
    }

    pub(crate) fn set_ssh_keys(
        &self,
        operator: &station::Callsign,
        keys: &str,
    ) -> Result<(), identity::Error> {
        self.identity.set_ssh_keys(operator, keys)
    }

    pub(crate) fn flags(&self, operator: &station::Callsign) -> Flags {
        self.identity.flags(operator).unwrap_or_else(|e| {
            log::warn!("flags for {operator}: {e}");
            Flags::empty()
        })
    }

    pub(crate) fn set_flags(
        &self,
        operator: &station::Callsign,
        flags: Flags,
    ) -> Result<(), identity::Error> {
        self.identity.set_flags(operator, flags)
    }

    pub(crate) fn grant(
        &self,
        operator: &station::Callsign,
        role: Role,
    ) -> Result<(), identity::Error> {
        self.identity.grant(operator, role)
    }

    pub(crate) fn revoke(
        &self,
        operator: &station::Callsign,
        role: Role,
    ) -> Result<(), identity::Error> {
        self.identity.revoke(operator, role)
    }
    pub(crate) fn node_id(&self) -> &station::Id {
        &self.config.node_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{Local, store};
    use crate::test_util::password_hash;
    use crate::types::station;

    fn who(text: &str) -> station::Callsign {
        station::Callsign::of(text).unwrap()
    }

    async fn service() -> AuthService {
        let local = Local::new(store::Handle::in_memory());
        let auth = AuthService::new(Config::from(&station_named("N7LEM")), local);
        auth.set_password(&password_hash(), &who("N7LEM"), "s3cret").await.unwrap();
        auth.grant(&who("N7LEM"), Role::Sysop).unwrap();
        auth
    }

    #[tokio::test]
    async fn the_service_answers_from_its_identity() {
        let auth = service().await;
        assert_eq!(
            auth.verify_password(&who("n7lem"), "s3cret").await,
            Verified::Authenticated { sysop: true }
        );
        assert_eq!(auth.verify_password(&who("N7LEM"), "nope").await, Verified::Failed);
        assert!(auth.is_sysop(&who("N7LEM")));
        auth.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        assert_eq!(
            auth.verify_password(&who("K1ABC"), "hunter2").await,
            Verified::Authenticated { sysop: false }
        );
        assert!(auth.srp_challenge(&who("K1ABC")).is_some());
        assert!(auth.srp_challenge(&who("W1AW")).is_none());
    }

    #[tokio::test]
    async fn a_database_with_no_rows_holds_no_sysop() {
        let local = Local::new(store::Handle::in_memory());
        let auth = AuthService::new(Config::for_tests(), local);
        assert_eq!(auth.verify_password(&who("N7LEM"), "s3cret").await, Verified::Failed);
        assert!(!auth.is_sysop(&who("N7LEM")));
        auth.grant(&who("KZ2X"), Role::Sysop).unwrap();
        assert!(auth.is_sysop(&who("kz2x")));
    }

    fn station_named(id: &str) -> crate::types::station::Config {
        crate::types::station::Config::new(crate::types::config::StationConfig::new(
            station::Id::parse(id).unwrap(),
        ))
    }

    #[test]
    fn the_config_takes_its_node_id_from_the_station() {
        let config = Config::from(&station_named("N7LEM"));
        assert_eq!(config.node_id, station::Id::parse("N7LEM").unwrap());
    }
}
