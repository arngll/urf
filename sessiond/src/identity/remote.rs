// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md)

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::proto::identity_client::IdentityClient;
use super::proto::{
    Call, Empty, SetFlagsRequest, SetPasswordRequest, SetSshKeysRequest, SrpProveRequest,
    SysopAnswerRequest, Verdict, VerifyRequest,
};
use super::{Challenge, Error, Flags, Identity, Positions, Proven, Token, Verified};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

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
        let socket = path.to_path_buf();
        let channel = tonic::transport::Endpoint::from_static("http://unix.socket")
            .connect_timeout(CONNECT_TIMEOUT)
            .connect_with_connector_lazy(tower::service_fn(move |_: tonic::transport::Uri| {
                let socket = socket.clone();
                async move {
                    tokio::net::UnixStream::connect(socket).await.map(hyper_util::rt::TokioIo::new)
                }
            }));
        Self { path: path.to_path_buf(), channel }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn client(&self) -> IdentityClient<tonic::transport::Channel> {
        IdentityClient::new(self.channel.clone())
    }
}

fn unavailable(status: tonic::Status) -> Error {
    Error::Unavailable(format!("{}: {}", status.code(), status.message()))
}

#[async_trait::async_trait]
impl Identity for Remote {
    async fn verify(&self, call: &str, password: &str) -> Result<Verified, Error> {
        let request = VerifyRequest { call: call.into(), password: password.into() };
        let response = self.client().verify(request).await.map_err(unavailable)?.into_inner();
        Ok(match Verdict::try_from(response.verdict) {
            Ok(Verdict::Sysop) => Verified::Authenticated { sysop: true },
            Ok(Verdict::User) => Verified::Authenticated { sysop: false },
            Ok(Verdict::Disabled) => Verified::Disabled,
            Ok(Verdict::Failed | Verdict::Unspecified) | Err(_) => Verified::Failed,
        })
    }

    async fn is_sysop(&self, call: &str) -> Result<bool, Error> {
        let response = self.client().is_sysop(Call { call: call.into() }).await;
        Ok(response.map_err(unavailable)?.into_inner().sysop)
    }

    async fn set_password(&self, call: &str, password: &str) -> Result<(), Error> {
        let request = SetPasswordRequest { call: call.into(), password: password.into() };
        self.client().set_password(request).await.map_err(unavailable)?;
        Ok(())
    }

    async fn srp_challenge(&self, call: &str) -> Result<Option<Challenge>, Error> {
        let response = self.client().srp_challenge(Call { call: call.into() }).await;
        Ok(response.map_err(unavailable)?.into_inner().challenge.map(|c| Challenge {
            salt: c.salt,
            b_pub: c.b_pub,
            token: Token(c.token),
        }))
    }

    async fn srp_prove(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Proven>, Error> {
        let request = SrpProveRequest { token: token.0, a_pub: a_pub.into(), m1: m1.into() };
        let response = self.client().srp_prove(request).await.map_err(unavailable)?;
        Ok(response
            .into_inner()
            .proven
            .map(|p| Proven { server_proof: p.server_proof, session_key: p.session_key }))
    }

    async fn ssh_keys(&self, call: &str) -> Result<String, Error> {
        let response = self.client().ssh_keys(Call { call: call.into() }).await;
        Ok(response.map_err(unavailable)?.into_inner().keys)
    }

    async fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), Error> {
        let request = SetSshKeysRequest { call: call.into(), keys: keys.into() };
        self.client().set_ssh_keys(request).await.map_err(unavailable)?;
        Ok(())
    }

    async fn flags(&self, call: &str) -> Result<Flags, Error> {
        let response = self.client().flags(Call { call: call.into() }).await;
        Ok(Flags::from_bits_truncate(response.map_err(unavailable)?.into_inner().flags))
    }

    async fn set_flags(&self, call: &str, flags: Flags) -> Result<(), Error> {
        let request = SetFlagsRequest { call: call.into(), flags: flags.bits() };
        self.client().set_flags(request).await.map_err(unavailable)?;
        Ok(())
    }

    async fn sysop_challenge(&self) -> Result<Option<Positions>, Error> {
        let response = self.client().sysop_challenge(Empty {}).await.map_err(unavailable)?;
        Ok(Positions::new(response.into_inner().positions.iter().map(|&p| p as usize).collect()))
    }

    async fn sysop_answer(&self, positions: &Positions, response: &str) -> Result<bool, Error> {
        let request = SysopAnswerRequest {
            positions: positions.as_slice().iter().map(|&p| p as u32).collect(),
            response: response.into(),
        };
        let answer = self.client().sysop_answer(request).await.map_err(unavailable)?;
        Ok(answer.into_inner().accepted)
    }
}
