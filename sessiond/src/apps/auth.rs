// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Design: [authentication](/docs/design/authentication.md),
//! [session-daemon](/docs/design/session-daemon.md)

use std::sync::Arc;

use crate::identity::{self, Challenge, Flags, Identity, Positions, Proven, Role, Token, Verified};

#[derive(Debug, Clone)]
pub struct Config {
    pub login_msg: String,
    pub password_msg: String,
    pub ctext: String,
    pub node_id: String,
    pub srp_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            login_msg: "user: ".into(),
            password_msg: "password: ".into(),
            ctext: String::new(),
            node_id: String::new(),
            srp_enabled: false,
        }
    }
}

impl From<&crate::types::station::Config> for Config {
    fn from(sc: &crate::types::station::Config) -> Self {
        Self {
            ctext: sc.station.ctext.clone(),
            node_id: sc.station.callsign.as_ref().map_or(String::new(), |id| id.to_string()),
            srp_enabled: sc.station.srp_enable_bbs,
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

    pub async fn verify_password(&self, call: &str, password: &str) -> Verified {
        self.identity.verify(call, password).await.unwrap_or_else(|e| {
            log::warn!("verifying {call}: {e}");
            Verified::Failed
        })
    }

    pub async fn is_sysop(&self, call: &str) -> bool {
        self.identity.is_sysop(call).await.unwrap_or_else(|e| {
            log::warn!("asking whether {call} is sysop: {e}");
            false
        })
    }

    pub async fn begin_srp(&self, call: &str) -> Option<Challenge> {
        if !self.config.srp_enabled {
            return None;
        }
        self.srp_challenge(call).await
    }

    pub async fn srp_challenge(&self, call: &str) -> Option<Challenge> {
        self.identity.srp_challenge(call).await.unwrap_or_else(|e| {
            log::warn!("SRP challenge for {call}: {e}");
            None
        })
    }

    pub async fn finish_srp(&self, token: Token, a_pub: &[u8], m1: &[u8]) -> Option<Proven> {
        self.identity.srp_prove(token, a_pub, m1).await.unwrap_or_else(|e| {
            log::warn!("SRP proof: {e}");
            None
        })
    }

    pub async fn set_password(&self, call: &str, plain: &str) -> Result<(), identity::Error> {
        self.identity.set_password(call, plain).await
    }

    pub async fn ssh_keys(&self, call: &str) -> String {
        self.identity.ssh_keys(call).await.unwrap_or_else(|e| {
            log::warn!("SSH keys for {call}: {e}");
            String::new()
        })
    }

    pub async fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), identity::Error> {
        self.identity.set_ssh_keys(call, keys).await
    }

    pub async fn flags(&self, call: &str) -> Flags {
        self.identity.flags(call).await.unwrap_or_else(|e| {
            log::warn!("flags for {call}: {e}");
            Flags::empty()
        })
    }

    pub async fn set_flags(&self, call: &str, flags: Flags) -> Result<(), identity::Error> {
        self.identity.set_flags(call, flags).await
    }

    pub async fn grant(&self, call: &str, role: Role) -> Result<(), identity::Error> {
        self.identity.grant(call, role).await
    }

    pub async fn revoke(&self, call: &str, role: Role) -> Result<(), identity::Error> {
        self.identity.revoke(call, role).await
    }

    pub async fn sysop_challenge(&self) -> Option<Positions> {
        self.identity.sysop_challenge().await.unwrap_or_else(|e| {
            log::warn!("sysop challenge: {e}");
            None
        })
    }

    pub async fn sysop_answer(&self, positions: &Positions, response: &str) -> bool {
        self.identity.sysop_answer(positions, response).await.unwrap_or_else(|e| {
            log::warn!("sysop answer: {e}");
            false
        })
    }

    pub fn login_msg(&self) -> &str {
        &self.config.login_msg
    }

    pub fn password_msg(&self) -> &str {
        &self.config.password_msg
    }

    pub fn ctext(&self) -> &str {
        &self.config.ctext
    }

    pub fn node_id(&self) -> &str {
        &self.config.node_id
    }

    pub fn srp_enabled(&self) -> bool {
        self.config.srp_enabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::local::Sysop;
    use crate::identity::{Local, store};
    use crate::types::station;

    fn service(srp_enabled: bool) -> AuthService {
        let sysop = Sysop::new(station::Id::parse("N7LEM").unwrap(), "s3cret");
        let local = Arc::new(Local::new(store::Handle::in_memory(), sysop).unwrap());
        AuthService::new(
            Config { node_id: "N7LEM".into(), srp_enabled, ..Default::default() },
            local,
        )
    }

    #[tokio::test]
    async fn the_service_answers_from_its_identity() {
        let auth = service(true);
        assert_eq!(
            auth.verify_password("n7lem", "s3cret").await,
            Verified::Authenticated { sysop: true }
        );
        assert_eq!(auth.verify_password("N7LEM", "nope").await, Verified::Failed);
        assert!(auth.is_sysop("N7LEM").await);
        auth.set_password("K1ABC", "hunter2").await.unwrap();
        assert_eq!(
            auth.verify_password("K1ABC", "hunter2").await,
            Verified::Authenticated { sysop: false }
        );
        assert!(auth.begin_srp("K1ABC").await.is_some());
        assert!(auth.begin_srp("W1AW").await.is_none());
        let positions = auth.sysop_challenge().await.unwrap();
        assert_eq!(positions.as_slice().len(), 5);
    }

    #[tokio::test]
    async fn srp_is_offered_only_when_enabled() {
        let auth = service(false);
        assert!(!auth.srp_enabled());
        assert!(auth.begin_srp("N7LEM").await.is_none());
        assert!(service(true).begin_srp("N7LEM").await.is_some());
    }

    #[tokio::test]
    async fn without_a_sysop_password_nobody_is_sysop_by_configuration() {
        let local = Local::new(store::Handle::in_memory(), None).unwrap();
        let auth = AuthService::new(Config::default(), Arc::new(local));
        assert_eq!(auth.verify_password("N7LEM", "s3cret").await, Verified::Failed);
        assert!(!auth.is_sysop("N7LEM").await);
        assert!(auth.sysop_challenge().await.is_none());
        auth.grant("KZ2X", Role::Sysop).await.unwrap();
        assert!(auth.is_sysop("kz2x").await);
    }

    #[test]
    fn the_config_takes_its_texts_from_the_station() {
        let mut sc = crate::types::station::Config::default();
        sc.station.callsign = Some(station::Id::parse("N7LEM").unwrap());
        sc.station.ctext = "Welcome\n".into();
        sc.station.srp_enable_bbs = true;
        let config = Config::from(&sc);
        assert_eq!(config.node_id, "N7LEM");
        assert_eq!(config.ctext, "Welcome\n");
        assert!(config.srp_enabled);
        assert_eq!(config.login_msg, "user: ");
        assert_eq!(config.password_msg, "password: ");
    }
}
