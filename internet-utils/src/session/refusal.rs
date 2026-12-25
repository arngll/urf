// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::station;
use urf::store::StoreError;
use userd_client::auth::{AuthService, Flags};

const USERD_ANSWERS: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("{0} is not allowed here.")]
    Barred(station::Id),
    #[error("The station cannot check who you are right now. Call again later.")]
    Unchecked,
}

impl Refusal {
    pub async fn of(caller: station::Id, auth: &AuthService) -> Option<Self> {
        match Self::unless_answered(caller, auth.flags(caller.operator())).await {
            Ok(flags) => flags.contains(Flags::DISABLED).then_some(Self::Barred(caller)),
            Err(refusal) => Some(refusal),
        }
    }

    pub async fn unless_answered<T>(
        caller: station::Id,
        answer: impl Future<Output = Result<T, StoreError>>,
    ) -> Result<T, Self> {
        let why = match tokio::time::timeout(USERD_ANSWERS, answer).await {
            Ok(Ok(answered)) => return Ok(answered),
            Ok(Err(e)) => e.to_string(),
            Err(_) => format!("userd did not answer within {USERD_ANSWERS:?}"),
        };
        log::warn!("{caller} is turned away: {why}");
        Err(Self::Unchecked)
    }
}
