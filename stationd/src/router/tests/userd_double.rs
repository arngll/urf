// SPDX-License-Identifier: ISC

use std::sync::Arc;

use tokio::sync::{Notify, watch};
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use user_api::v1;
use user_api::v1::accounts_server::{Accounts, AccountsServer};

pub(super) struct Userd {
    pub(super) client: userd_client::Client,
    asked: Arc<Notify>,
    answering: watch::Sender<bool>,
}

impl Userd {
    pub(super) fn withholding(callsign: &'static str) -> Self {
        let asked = Arc::new(Notify::new());
        let (answering, answers) = watch::channel(false);
        let withheld = Withheld { callsign, asked: asked.clone(), answers };
        let socket = urf::stationd::testing::serving::over_a_pair("userd", move || {
            Server::builder().add_service(AccountsServer::new(withheld))
        });
        let client = userd_client::Client::over(socket).unwrap();
        Self { client, asked, answering }
    }

    pub(super) async fn is_asked(&self) {
        self.asked.notified().await;
    }

    pub(super) fn answers(&self) {
        self.answering.send_replace(true);
    }
}

struct Withheld {
    callsign: &'static str,
    asked: Arc<Notify>,
    answers: watch::Receiver<bool>,
}

fn not_expected<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("the router asks only for a description"))
}

#[tonic::async_trait]
impl Accounts for Withheld {
    async fn describe(
        &self,
        request: Request<v1::DescribeRequest>,
    ) -> Result<Response<v1::DescribeReply>, Status> {
        if request.into_inner().callsign == self.callsign {
            self.asked.notify_one();
            let _ = self.answers.clone().wait_for(|answers| *answers).await;
        }
        Ok(Response::new(v1::DescribeReply::default()))
    }

    async fn log_in(
        &self,
        _: Request<v1::LogInRequest>,
    ) -> Result<Response<v1::LogInReply>, Status> {
        not_expected()
    }

    async fn challenge(
        &self,
        _: Request<v1::ChallengeRequest>,
    ) -> Result<Response<v1::ChallengeReply>, Status> {
        not_expected()
    }

    async fn prove(
        &self,
        _: Request<v1::ProveRequest>,
    ) -> Result<Response<v1::ProveReply>, Status> {
        not_expected()
    }

    async fn set_password(
        &self,
        _: Request<v1::SetPasswordRequest>,
    ) -> Result<Response<v1::SetPasswordReply>, Status> {
        not_expected()
    }

    async fn set_flags(
        &self,
        _: Request<v1::SetFlagsRequest>,
    ) -> Result<Response<v1::SetFlagsReply>, Status> {
        not_expected()
    }

    async fn grant(
        &self,
        _: Request<v1::GrantRequest>,
    ) -> Result<Response<v1::GrantReply>, Status> {
        not_expected()
    }

    async fn revoke(
        &self,
        _: Request<v1::RevokeRequest>,
    ) -> Result<Response<v1::RevokeReply>, Status> {
        not_expected()
    }

    async fn ssh_keys(
        &self,
        _: Request<v1::SshKeysRequest>,
    ) -> Result<Response<v1::SshKeysReply>, Status> {
        not_expected()
    }

    async fn set_ssh_keys(
        &self,
        _: Request<v1::SetSshKeysRequest>,
    ) -> Result<Response<v1::SetSshKeysReply>, Status> {
        not_expected()
    }
}
