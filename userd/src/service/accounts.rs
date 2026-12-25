// SPDX-License-Identifier: ISC

use tonic::{Request, Response, Status};
use urf::service::well_formed;
use urf::station;
use urf::time::Clock;
use user_api::v1;
use user_api::v1::log_in_reply::Answer;
use userd_client::wire;

use super::callsign;
use crate::identity::{self, Local, Params, Proven, Role, Token, Verified};

pub(super) struct Accounts {
    pub(super) identity: Local,
    pub(super) password_hash: Params,
    pub(super) clock: Clock,
}

fn failed(error: &identity::Error) -> Status {
    log::warn!("{error}");
    Status::internal(error.to_string())
}

fn roles(sysop: bool) -> Vec<i32> {
    wire::roles(sysop.then_some(Role::Sysop))
}

impl Accounts {
    async fn asked<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&Local) -> Result<T, identity::Error> + Send + 'static,
    ) -> Result<T, Status> {
        let identity = self.identity.clone();
        match tokio::task::spawn_blocking(move || ask(&identity)).await {
            Ok(answered) => answered.map_err(|e| failed(&e)),
            Err(e) => Err(failed(&e.into())),
        }
    }
}

fn proven_by(
    identity: &Local,
    token: Token,
    a_pub: &[u8],
    m1: &[u8],
) -> Result<Option<(Proven, bool)>, identity::Error> {
    let Some(proven) = identity.srp_prove(token, a_pub, m1) else { return Ok(None) };
    let sysop = identity.is_sysop(&proven.operator)?;
    Ok(Some((proven, sysop)))
}

fn logged_in(operator: &station::Callsign, sysop: bool) -> Answer {
    Answer::LoggedIn(v1::LoggedIn { callsign: operator.to_string(), roles: roles(sysop) })
}

#[tonic::async_trait]
impl v1::accounts_server::Accounts for Accounts {
    async fn log_in(
        &self,
        request: Request<v1::LogInRequest>,
    ) -> Result<Response<v1::LogInReply>, Status> {
        let v1::LogInRequest { callsign: operator, password } = request.into_inner();
        let operator = callsign(&operator)?;
        let verified = self.identity.verify(&operator, &password).await.map_err(|e| failed(&e))?;
        let answer = match verified {
            Verified::Authenticated { sysop } => logged_in(&operator, sysop),
            Verified::Failed => Answer::Refused(v1::LogInRefusal::WrongPassword.into()),
            Verified::Disabled => Answer::Refused(v1::LogInRefusal::Disabled.into()),
        };
        Ok(Response::new(v1::LogInReply { answer: Some(answer) }))
    }

    async fn challenge(
        &self,
        request: Request<v1::ChallengeRequest>,
    ) -> Result<Response<v1::ChallengeReply>, Status> {
        let operator = callsign(&request.into_inner().callsign)?;
        let challenge = self.asked(move |identity| identity.srp_challenge(&operator)).await?;
        Ok(Response::new(v1::ChallengeReply { challenge: challenge.map(wire::challenge) }))
    }

    async fn prove(
        &self,
        request: Request<v1::ProveRequest>,
    ) -> Result<Response<v1::ProveReply>, Status> {
        let v1::ProveRequest { token, public_ephemeral, proof, session_key } = request.into_inner();
        let proven = self
            .asked(move |identity| proven_by(identity, Token(token), &public_ephemeral, &proof))
            .await?;
        let proven = proven.map(|(proven, sysop)| v1::Proven {
            server_proof: proven.server_proof,
            roles: roles(sysop),
            session_key: session_key.then_some(proven.session_key),
        });
        Ok(Response::new(v1::ProveReply { proven }))
    }

    async fn check_code(
        &self,
        request: Request<v1::CheckCodeRequest>,
    ) -> Result<Response<v1::CheckCodeReply>, Status> {
        let v1::CheckCodeRequest { callsign: operator, code } = request.into_inner();
        let operator = callsign(&operator)?;
        let code = well_formed(wire::read_code(&code))?;
        let now = self.clock.now();
        let verified =
            self.asked(move |identity| identity.check_code(&operator, code, now)).await?;
        let accepted = match verified {
            Verified::Authenticated { sysop } => Some(v1::Accepted { roles: roles(sysop) }),
            Verified::Failed | Verified::Disabled => None,
        };
        Ok(Response::new(v1::CheckCodeReply { accepted }))
    }

    async fn describe(
        &self,
        request: Request<v1::DescribeRequest>,
    ) -> Result<Response<v1::DescribeReply>, Status> {
        let operator = callsign(&request.into_inner().callsign)?;
        let reply = self
            .asked(move |identity| {
                Ok(v1::DescribeReply {
                    has_password: identity.has_password(&operator)?,
                    has_totp: identity.has_totp(&operator)?,
                    roles: roles(identity.is_sysop(&operator)?),
                    flags: wire::flags(identity.flags(&operator)?),
                })
            })
            .await?;
        Ok(Response::new(reply))
    }

    async fn set_password(
        &self,
        request: Request<v1::SetPasswordRequest>,
    ) -> Result<Response<v1::SetPasswordReply>, Status> {
        let v1::SetPasswordRequest { callsign: operator, password } = request.into_inner();
        let operator = callsign(&operator)?;
        let set = self.identity.set_password(&self.password_hash, &operator, &password).await;
        set.map_err(|e| failed(&e))?;
        Ok(Response::new(v1::SetPasswordReply {}))
    }

    async fn set_flags(
        &self,
        request: Request<v1::SetFlagsRequest>,
    ) -> Result<Response<v1::SetFlagsReply>, Status> {
        let v1::SetFlagsRequest { callsign: operator, flags } = request.into_inner();
        let operator = callsign(&operator)?;
        let flags = well_formed(wire::read_flags(&flags))?;
        self.asked(move |identity| identity.set_flags(&operator, flags)).await?;
        Ok(Response::new(v1::SetFlagsReply {}))
    }

    async fn grant(
        &self,
        request: Request<v1::GrantRequest>,
    ) -> Result<Response<v1::GrantReply>, Status> {
        let request = request.into_inner();
        let operator = callsign(&request.callsign)?;
        let role = well_formed(wire::read_role(request.role()))?;
        self.asked(move |identity| identity.grant(&operator, role)).await?;
        Ok(Response::new(v1::GrantReply {}))
    }

    async fn revoke(
        &self,
        request: Request<v1::RevokeRequest>,
    ) -> Result<Response<v1::RevokeReply>, Status> {
        let request = request.into_inner();
        let operator = callsign(&request.callsign)?;
        let role = well_formed(wire::read_role(request.role()))?;
        self.asked(move |identity| identity.revoke(&operator, role)).await?;
        Ok(Response::new(v1::RevokeReply {}))
    }

    async fn ssh_keys(
        &self,
        request: Request<v1::SshKeysRequest>,
    ) -> Result<Response<v1::SshKeysReply>, Status> {
        let operator = callsign(&request.into_inner().callsign)?;
        let keys = self.asked(move |identity| identity.ssh_keys(&operator)).await?;
        Ok(Response::new(v1::SshKeysReply { keys }))
    }

    async fn set_ssh_keys(
        &self,
        request: Request<v1::SetSshKeysRequest>,
    ) -> Result<Response<v1::SetSshKeysReply>, Status> {
        let v1::SetSshKeysRequest { callsign: operator, keys } = request.into_inner();
        let operator = callsign(&operator)?;
        self.asked(move |identity| identity.set_ssh_keys(&operator, &keys)).await?;
        Ok(Response::new(v1::SetSshKeysReply {}))
    }
}
