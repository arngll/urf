// SPDX-License-Identifier: MIT

//! Design: [authentication](/docs/design/authentication.md),
//! [session-daemon](/docs/design/session-daemon.md)

use std::sync::Arc;

use crate::identity::{self, Challenge, Flags, Identity, Proven, Role, Token, Verified};
use crate::types::station;

#[derive(Debug, Clone)]
pub struct Config {
    pub login_msg: String,
    pub password_msg: String,
    pub node_id: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            login_msg: "user: ".into(),
            password_msg: "password: ".into(),
            node_id: String::new(),
        }
    }
}

impl From<&crate::types::station::Config> for Config {
    fn from(sc: &crate::types::station::Config) -> Self {
        Self {
            node_id: sc.station.callsign.as_ref().map_or(String::new(), |id| id.to_string()),
            ..Default::default()
        }
    }
}

#[derive(Clone)]
pub struct AuthService {
    config: Config,
    identity: Arc<dyn Identity>,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService").field("config", &self.config).finish_non_exhaustive()
    }
}

impl AuthService {
    pub fn new(config: Config, identity: Arc<dyn Identity>) -> Self {
        Self { config, identity }
    }

    pub fn identity(&self) -> &Arc<dyn Identity> {
        &self.identity
    }

    pub async fn verify_password(&self, operator: &station::Callsign, password: &str) -> Verified {
        self.identity.verify(operator, password).await.unwrap_or_else(|e| {
            log::warn!("verifying {operator}: {e}");
            Verified::Failed
        })
    }

    pub async fn is_disabled(&self, operator: &station::Callsign) -> bool {
        self.flags(operator).await.contains(Flags::DISABLED)
    }

    pub async fn is_sysop(&self, operator: &station::Callsign) -> bool {
        self.identity.is_sysop(operator).await.unwrap_or_else(|e| {
            log::warn!("asking whether {operator} is sysop: {e}");
            false
        })
    }

    pub async fn srp_challenge(&self, operator: &station::Callsign) -> Option<Challenge> {
        self.identity.srp_challenge(operator).await.unwrap_or_else(|e| {
            log::warn!("SRP challenge for {operator}: {e}");
            None
        })
    }

    pub async fn finish_srp(&self, token: Token, a_pub: &[u8], m1: &[u8]) -> Option<Proven> {
        self.identity.srp_prove(token, a_pub, m1).await.unwrap_or_else(|e| {
            log::warn!("SRP proof: {e}");
            None
        })
    }

    pub async fn set_password(
        &self,
        operator: &station::Callsign,
        plain: &str,
    ) -> Result<(), identity::Error> {
        self.identity.set_password(operator, plain).await
    }

    pub async fn ssh_keys(&self, operator: &station::Callsign) -> String {
        self.identity.ssh_keys(operator).await.unwrap_or_else(|e| {
            log::warn!("SSH keys for {operator}: {e}");
            String::new()
        })
    }

    pub async fn set_ssh_keys(
        &self,
        operator: &station::Callsign,
        keys: &str,
    ) -> Result<(), identity::Error> {
        self.identity.set_ssh_keys(operator, keys).await
    }

    pub async fn flags(&self, operator: &station::Callsign) -> Flags {
        self.identity.flags(operator).await.unwrap_or_else(|e| {
            log::warn!("flags for {operator}: {e}");
            Flags::empty()
        })
    }

    pub async fn set_flags(
        &self,
        operator: &station::Callsign,
        flags: Flags,
    ) -> Result<(), identity::Error> {
        self.identity.set_flags(operator, flags).await
    }

    pub async fn grant(
        &self,
        operator: &station::Callsign,
        role: Role,
    ) -> Result<(), identity::Error> {
        self.identity.grant(operator, role).await
    }

    pub async fn revoke(
        &self,
        operator: &station::Callsign,
        role: Role,
    ) -> Result<(), identity::Error> {
        self.identity.revoke(operator, role).await
    }
    pub fn login_msg(&self) -> &str {
        &self.config.login_msg
    }

    pub fn password_msg(&self) -> &str {
        &self.config.password_msg
    }

    pub fn node_id(&self) -> &str {
        &self.config.node_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{Local, store};
    use crate::types::station;

    fn who(text: &str) -> station::Callsign {
        station::Callsign::of(text).unwrap()
    }

    async fn service() -> AuthService {
        let local = Arc::new(Local::new(store::Handle::in_memory()).unwrap());
        let auth =
            AuthService::new(Config { node_id: "N7LEM".into(), ..Default::default() }, local);
        auth.set_password(&who("N7LEM"), "s3cret").await.unwrap();
        auth.grant(&who("N7LEM"), Role::Sysop).await.unwrap();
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
        assert!(auth.is_sysop(&who("N7LEM")).await);
        auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        assert_eq!(
            auth.verify_password(&who("K1ABC"), "hunter2").await,
            Verified::Authenticated { sysop: false }
        );
        assert!(auth.srp_challenge(&who("K1ABC")).await.is_some());
        assert!(auth.srp_challenge(&who("W1AW")).await.is_none());
    }

    #[tokio::test]
    async fn a_database_with_no_rows_holds_no_sysop() {
        let local = Local::new(store::Handle::in_memory()).unwrap();
        let auth = AuthService::new(Config::default(), Arc::new(local));
        assert_eq!(auth.verify_password(&who("N7LEM"), "s3cret").await, Verified::Failed);
        assert!(!auth.is_sysop(&who("N7LEM")).await);
        auth.grant(&who("KZ2X"), Role::Sysop).await.unwrap();
        assert!(auth.is_sysop(&who("kz2x")).await);
    }

    #[test]
    fn the_config_takes_its_texts_from_the_station() {
        let mut sc = crate::types::station::Config::default();
        sc.station.callsign = Some(station::Id::parse(&who("N7LEM")).unwrap());
        let config = Config::from(&sc);
        assert_eq!(config.node_id, "N7LEM");
        assert_eq!(config.login_msg, "user: ");
        assert_eq!(config.password_msg, "password: ");
    }
}
