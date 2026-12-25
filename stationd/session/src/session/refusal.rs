// SPDX-License-Identifier: ISC

use urf::station;
use userd_client::auth::{AuthService, Flags};
use userd_client::{Unanswered, unless_answered};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("{0} is not allowed here.")]
    Barred(station::Id),
    #[error(transparent)]
    Unchecked(#[from] Unanswered),
}

impl Refusal {
    pub async fn of(caller: station::Id, auth: &AuthService) -> Option<Self> {
        match unless_answered(caller, auth.flags(caller.operator())).await {
            Ok(flags) => flags.contains(Flags::DISABLED).then_some(Self::Barred(caller)),
            Err(unanswered) => Some(unanswered.into()),
        }
    }
}
