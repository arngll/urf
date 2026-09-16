// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md)

use std::path::{Path, PathBuf};

use super::{Challenge, Error, Flags, Identity, Positions, Proven, Token, Verified};

#[derive(Clone)]
pub struct Remote {
    path: PathBuf,
    channel: tonic::transport::Channel,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote").field("path", &self.path).finish_non_exhaustive()
    }
}

impl Remote {
    pub fn new(path: &Path) -> Self {
        let _ = path;
        todo!("usrv-h6i.5")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[async_trait::async_trait]
impl Identity for Remote {
    async fn verify(&self, call: &str, password: &str) -> Result<Verified, Error> {
        let _ = (call, password, &self.channel);
        todo!("usrv-h6i.5")
    }

    async fn is_sysop(&self, call: &str) -> Result<bool, Error> {
        let _ = call;
        todo!("usrv-h6i.5")
    }

    async fn set_password(&self, call: &str, password: &str) -> Result<(), Error> {
        let _ = (call, password);
        todo!("usrv-h6i.5")
    }

    async fn srp_challenge(&self, call: &str) -> Result<Option<Challenge>, Error> {
        let _ = call;
        todo!("usrv-h6i.5")
    }

    async fn srp_prove(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Proven>, Error> {
        let _ = (token, a_pub, m1);
        todo!("usrv-h6i.5")
    }

    async fn ssh_keys(&self, call: &str) -> Result<String, Error> {
        let _ = call;
        todo!("usrv-h6i.5")
    }

    async fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), Error> {
        let _ = (call, keys);
        todo!("usrv-h6i.5")
    }

    async fn flags(&self, call: &str) -> Result<Flags, Error> {
        let _ = call;
        todo!("usrv-h6i.5")
    }

    async fn set_flags(&self, call: &str, flags: Flags) -> Result<(), Error> {
        let _ = (call, flags);
        todo!("usrv-h6i.5")
    }

    async fn sysop_challenge(&self) -> Result<Option<Positions>, Error> {
        todo!("usrv-h6i.5")
    }

    async fn sysop_answer(&self, positions: &Positions, response: &str) -> Result<bool, Error> {
        let _ = (positions, response);
        todo!("usrv-h6i.5")
    }
}
