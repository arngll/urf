// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::station;
use urf::store::StoreError;

const USERD_ANSWERS: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The station cannot check who you are right now. Call again later.")]
pub struct Unanswered;

pub async fn unless_answered<T>(
    caller: impl Into<station::Id>,
    answer: impl Future<Output = Result<T, StoreError>>,
) -> Result<T, Unanswered> {
    let why = match tokio::time::timeout(USERD_ANSWERS, answer).await {
        Ok(Ok(answered)) => return Ok(answered),
        Ok(Err(e)) => e.to_string(),
        Err(_) => format!("userd did not answer within {USERD_ANSWERS:?}"),
    };
    log::warn!("{} cannot be checked: {why}", caller.into());
    Err(Unanswered)
}
