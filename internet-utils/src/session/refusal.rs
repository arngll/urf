// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::station;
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
        let answer = auth.flags(caller.operator());
        let why = match tokio::time::timeout(USERD_ANSWERS, answer).await {
            Ok(Ok(flags)) => {
                return flags.contains(Flags::DISABLED).then_some(Self::Barred(caller));
            }
            Ok(Err(e)) => e.to_string(),
            Err(_) => format!("userd did not answer within {USERD_ANSWERS:?}"),
        };
        log::warn!("{caller} is turned away: {why}");
        Some(Self::Unchecked)
    }
}
