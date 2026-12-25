// SPDX-License-Identifier: ISC

use std::ops::ControlFlow;

use crate::auth::{Answer, FailedLogins};

pub async fn delay_refusal(failed_logins: &mut FailedLogins) -> ControlFlow<()> {
    match failed_logins.another() {
        Answer::AtOnce => ControlFlow::Continue(()),
        Answer::After(delay) => {
            tokio::time::sleep(delay).await;
            ControlFlow::Continue(())
        }
        Answer::ThenHangUp => ControlFlow::Break(()),
    }
}
