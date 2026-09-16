// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md)

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};

use super::proto::identity_server::{Identity as IdentityRpc, IdentityServer};
use super::proto::{
    Call, Empty, FlagsResponse, IsSysopResponse, Proven, SetFlagsRequest, SetPasswordRequest,
    SetSshKeysRequest, SrpChallenge, SrpChallengeResponse, SrpProveRequest, SrpProveResponse,
    SshKeysResponse, SysopAnswerRequest, SysopAnswerResponse, SysopChallengeResponse, Verdict,
    VerifyRequest, VerifyResponse,
};
use super::{Error, Flags, Identity, Local, Positions, Token, Verified};

struct Service(Arc<Local>);

fn status(e: Error) -> Status {
    Status::internal(e.to_string())
}

#[tonic::async_trait]
impl IdentityRpc for Service {
    async fn verify(
        &self,
        request: Request<VerifyRequest>,
    ) -> Result<Response<VerifyResponse>, Status> {
        let VerifyRequest { call, password } = request.into_inner();
        let verdict = match self.0.verify(&call, &password).await.map_err(status)? {
            Verified::Authenticated { sysop: true } => Verdict::Sysop,
            Verified::Authenticated { sysop: false } => Verdict::User,
            Verified::Failed => Verdict::Failed,
            Verified::Disabled => Verdict::Disabled,
        };
        Ok(Response::new(VerifyResponse { verdict: verdict.into() }))
    }

    async fn is_sysop(&self, request: Request<Call>) -> Result<Response<IsSysopResponse>, Status> {
        let sysop = self.0.is_sysop(&request.into_inner().call).await.map_err(status)?;
        Ok(Response::new(IsSysopResponse { sysop }))
    }

    async fn set_password(
        &self,
        request: Request<SetPasswordRequest>,
    ) -> Result<Response<Empty>, Status> {
        let SetPasswordRequest { call, password } = request.into_inner();
        self.0.set_password(&call, &password).await.map_err(status)?;
        Ok(Response::new(Empty {}))
    }

    async fn srp_challenge(
        &self,
        request: Request<Call>,
    ) -> Result<Response<SrpChallengeResponse>, Status> {
        let challenge = self.0.srp_challenge(&request.into_inner().call).await.map_err(status)?;
        Ok(Response::new(SrpChallengeResponse {
            challenge: challenge.map(|c| SrpChallenge {
                salt: c.salt,
                b_pub: c.b_pub,
                token: c.token.0,
            }),
        }))
    }

    async fn srp_prove(
        &self,
        request: Request<SrpProveRequest>,
    ) -> Result<Response<SrpProveResponse>, Status> {
        let SrpProveRequest { token, a_pub, m1 } = request.into_inner();
        let proven = self.0.srp_prove(Token(token), &a_pub, &m1).await.map_err(status)?;
        Ok(Response::new(SrpProveResponse {
            proven: proven
                .map(|p| Proven { server_proof: p.server_proof, session_key: p.session_key }),
        }))
    }

    async fn ssh_keys(&self, request: Request<Call>) -> Result<Response<SshKeysResponse>, Status> {
        let keys = self.0.ssh_keys(&request.into_inner().call).await.map_err(status)?;
        Ok(Response::new(SshKeysResponse { keys }))
    }

    async fn set_ssh_keys(
        &self,
        request: Request<SetSshKeysRequest>,
    ) -> Result<Response<Empty>, Status> {
        let SetSshKeysRequest { call, keys } = request.into_inner();
        self.0.set_ssh_keys(&call, &keys).await.map_err(status)?;
        Ok(Response::new(Empty {}))
    }

    async fn flags(&self, request: Request<Call>) -> Result<Response<FlagsResponse>, Status> {
        let flags = self.0.flags(&request.into_inner().call).await.map_err(status)?;
        Ok(Response::new(FlagsResponse { flags: flags.bits() }))
    }

    async fn set_flags(
        &self,
        request: Request<SetFlagsRequest>,
    ) -> Result<Response<Empty>, Status> {
        let SetFlagsRequest { call, flags } = request.into_inner();
        self.0.set_flags(&call, Flags::from_bits_truncate(flags)).await.map_err(status)?;
        Ok(Response::new(Empty {}))
    }

    async fn sysop_challenge(
        &self,
        _request: Request<Empty>,
    ) -> Result<Response<SysopChallengeResponse>, Status> {
        let positions = self.0.sysop_challenge().await.map_err(status)?;
        Ok(Response::new(SysopChallengeResponse {
            positions: positions
                .map(|p| p.as_slice().iter().map(|&i| i as u32).collect())
                .unwrap_or_default(),
        }))
    }

    async fn sysop_answer(
        &self,
        request: Request<SysopAnswerRequest>,
    ) -> Result<Response<SysopAnswerResponse>, Status> {
        let SysopAnswerRequest { positions, response } = request.into_inner();
        let accepted = match Positions::new(positions.iter().map(|&p| p as usize).collect()) {
            Some(positions) => self.0.sysop_answer(&positions, &response).await.map_err(status)?,
            None => false,
        };
        Ok(Response::new(SysopAnswerResponse { accepted }))
    }
}

pub struct Listener {
    path: PathBuf,
    listener: tokio::net::UnixListener,
}

impl Listener {
    pub fn bind(path: PathBuf) -> Result<Self, std::io::Error> {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let listener = tokio::net::UnixListener::bind(&path)?;
        Ok(Self { path, listener })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn serve(
        self,
        local: Arc<Local>,
        cancel: CancellationToken,
    ) -> Result<(), std::io::Error> {
        let incoming = tokio_stream::wrappers::UnixListenerStream::new(self.listener);
        let served = tonic::transport::Server::builder()
            .add_service(IdentityServer::new(Service(local)))
            .serve_with_incoming_shutdown(incoming, cancel.cancelled())
            .await
            .map_err(std::io::Error::other);
        let _ = std::fs::remove_file(&self.path);
        served
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{Flags, Identity, Remote, Verified, local::Sysop, store};
    use crate::types::crypto::srp;
    use crate::types::station;

    #[tokio::test]
    async fn a_remote_identity_answers_what_the_local_one_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usrv.sock");
        let sysop = Sysop::new(station::Id::parse("N7LEM").unwrap(), "s3cret");
        let local = Arc::new(Local::new(store::Handle::in_memory(), sysop));
        let cancel = CancellationToken::new();
        let listener = Listener::bind(path.clone()).unwrap();
        let served = tokio::spawn(listener.serve(local, cancel.clone()));
        let remote = Remote::new(&path);

        assert_eq!(
            remote.verify("N7LEM", "s3cret").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert!(remote.is_sysop("N7LEM").await.unwrap());
        remote.set_password("K1ABC", "hunter2").await.unwrap();
        assert_eq!(
            remote.verify("K1ABC", "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(remote.verify("K1ABC", "nope").await.unwrap(), Verified::Failed);
        assert_eq!(remote.flags("K1ABC").await.unwrap(), Flags::HAS_PASSWORD | Flags::HAS_SRP);
        remote.set_flags("K1ABC", Flags::HAS_PASSWORD | Flags::DISABLED).await.unwrap();
        assert_eq!(remote.verify("K1ABC", "hunter2").await.unwrap(), Verified::Disabled);
        remote.set_ssh_keys("K1ABC", "ssh-ed25519 AAAA k1abc").await.unwrap();
        assert_eq!(remote.ssh_keys("K1ABC").await.unwrap(), "ssh-ed25519 AAAA k1abc");
        assert_eq!(remote.ssh_keys("W1AW").await.unwrap(), "");

        let challenge = remote.srp_challenge("N7LEM").await.unwrap().unwrap();
        let mut client = srp::ClientSession::new(b"N7LEM", b"s3cret");
        let m1 = client.process_challenge(&challenge.salt, &challenge.b_pub);
        let proven = remote
            .srp_prove(challenge.token, client.public_ephemeral(), &m1)
            .await
            .unwrap()
            .unwrap();
        client.verify_server(&proven.server_proof).unwrap();
        assert!(remote.srp_challenge("W1AW").await.unwrap().is_none());

        let positions = remote.sysop_challenge().await.unwrap().unwrap();
        let answer: String =
            positions.as_slice().iter().map(|&p| "s3cret".as_bytes()[p - 1] as char).collect();
        assert!(remote.sysop_answer(&positions, &answer).await.unwrap());
        assert!(!remote.sysop_answer(&positions, "zzzzz").await.unwrap());

        cancel.cancel();
        served.await.unwrap().unwrap();
        assert!(matches!(
            remote.is_sysop("N7LEM").await,
            Err(crate::identity::Error::Unavailable(_))
        ));
    }
}
