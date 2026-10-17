// SPDX-License-Identifier: ISC

//! Design: [authentication](/docs/stationd/design/authentication.md),
//! [session-daemon](/docs/stationd/design/session-daemon.md)

use crate::identity::{self, Challenge, Flags, Local, Proven, Role, Token, Verified};
use crate::types::station;

#[derive(Debug, Clone)]
pub struct Config {
    pub node_id: station::Id,
}

impl Config {
    #[cfg(any(test, feature = "test-util"))]
    pub fn for_tests() -> Self {
        Self { node_id: crate::test_util::test_call() }
    }
}

impl From<&crate::config::Config> for Config {
    fn from(sc: &crate::config::Config) -> Self {
        Self { node_id: sc.station.id }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Login {
    pub sysop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    WrongPassword,
    Disabled,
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

    async fn verify_password(&self, operator: &station::Callsign, password: &str) -> Verified {
        self.identity.verify(operator, password).await.unwrap_or_else(|e| {
            log::warn!("verifying {operator}: {e}");
            Verified::Failed
        })
    }

    pub async fn log_in(
        &self,
        service: &str,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Login, Refused> {
        match self.verify_password(operator, password).await {
            Verified::Authenticated { sysop } => {
                log::info!("{service}: auth success for {operator}");
                Ok(Login { sysop })
            }
            Verified::Failed => {
                log::info!("{service}: auth failed for {operator}");
                Err(Refused::WrongPassword)
            }
            Verified::Disabled => {
                log::info!("{service}: {operator} is disabled");
                Err(Refused::Disabled)
            }
        }
    }

    pub fn is_disabled(&self, operator: &station::Callsign) -> bool {
        self.flags(operator).contains(Flags::DISABLED)
    }

    pub fn has_password(&self, operator: &station::Callsign) -> bool {
        self.identity.has_password(operator).unwrap_or_else(|e| {
            log::warn!("asking whether {operator} has a password: {e}");
            false
        })
    }

    pub fn is_sysop(&self, operator: &station::Callsign) -> bool {
        self.identity.is_sysop(operator).unwrap_or_else(|e| {
            log::warn!("asking whether {operator} is sysop: {e}");
            false
        })
    }

    pub fn srp_challenge(&self, operator: &station::Callsign) -> Option<Challenge> {
        self.identity.srp_challenge(operator).unwrap_or_else(|e| {
            log::warn!("SRP challenge for {operator}: {e}");
            None
        })
    }

    pub fn finish_srp(&self, token: Token, a_pub: &[u8], m1: &[u8]) -> Option<Proven> {
        self.identity.srp_prove(token, a_pub, m1)
    }

    pub async fn set_password(
        &self,
        params: &identity::Params,
        operator: &station::Callsign,
        plain: &str,
    ) -> Result<(), identity::Error> {
        self.identity.set_password(params, operator, plain).await
    }

    pub fn ssh_keys(&self, operator: &station::Callsign) -> String {
        self.identity.ssh_keys(operator).unwrap_or_else(|e| {
            log::warn!("SSH keys for {operator}: {e}");
            String::new()
        })
    }

    pub fn set_ssh_keys(
        &self,
        operator: &station::Callsign,
        keys: &str,
    ) -> Result<(), identity::Error> {
        self.identity.set_ssh_keys(operator, keys)
    }

    pub fn flags(&self, operator: &station::Callsign) -> Flags {
        self.identity.flags(operator).unwrap_or_else(|e| {
            log::warn!("flags for {operator}: {e}");
            Flags::empty()
        })
    }

    pub fn set_flags(
        &self,
        operator: &station::Callsign,
        flags: Flags,
    ) -> Result<(), identity::Error> {
        self.identity.set_flags(operator, flags)
    }

    pub fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), identity::Error> {
        self.identity.grant(operator, role)
    }

    pub fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), identity::Error> {
        self.identity.revoke(operator, role)
    }
    pub fn node_id(&self) -> &station::Id {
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
        assert!(auth.is_sysop(&who("N7LEM")));
        auth.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        assert!(auth.srp_challenge(&who("K1ABC")).is_some());
        assert!(auth.srp_challenge(&who("W1AW")).is_none());
    }

    #[tokio::test]
    async fn a_login_answers_whether_the_operator_is_sysop_or_why_it_was_refused() {
        let auth = service().await;
        assert_eq!(auth.log_in("SMTP", &who("n7lem"), "s3cret").await, Ok(Login { sysop: true }));
        auth.set_password(&password_hash(), &who("K1ABC"), "hunter2").await.unwrap();
        assert_eq!(auth.log_in("POP3", &who("K1ABC"), "hunter2").await, Ok(Login { sysop: false }));
        assert_eq!(auth.log_in("POP3", &who("K1ABC"), "nope").await, Err(Refused::WrongPassword));
        assert_eq!(auth.log_in("POP3", &who("W1AW"), "hunter2").await, Err(Refused::WrongPassword));
        auth.set_flags(&who("K1ABC"), Flags::DISABLED).unwrap();
        assert_eq!(auth.log_in("POP3", &who("K1ABC"), "hunter2").await, Err(Refused::Disabled));
    }

    #[tokio::test]
    async fn a_database_with_no_rows_holds_no_sysop() {
        let local = Local::new(store::Handle::in_memory());
        let auth = AuthService::new(Config::for_tests(), local);
        assert_eq!(auth.log_in("TEST", &who("N7LEM"), "s3cret").await, Err(Refused::WrongPassword));
        assert!(!auth.is_sysop(&who("N7LEM")));
        auth.grant(&who("KZ2X"), Role::Sysop).unwrap();
        assert!(auth.is_sysop(&who("kz2x")));
    }

    fn station_named(id: &str) -> crate::config::Config {
        crate::config::Config::new(crate::config::StationConfig::new(
            station::Id::parse(id).unwrap(),
        ))
    }

    #[test]
    fn the_config_takes_its_node_id_from_the_station() {
        let config = Config::from(&station_named("N7LEM"));
        assert_eq!(config.node_id, station::Id::parse("N7LEM").unwrap());
    }
}
