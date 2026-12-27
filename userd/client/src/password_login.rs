// SPDX-License-Identifier: ISC

use std::ops::ControlFlow;

use urf::station;

use crate::auth::{AuthService, FailedLogins, Login, Refused};
use crate::{Unanswered, delay_refusal, unless_answered};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checked {
    LoggedIn(Login),
    Refused(ControlFlow<()>),
    Unanswered,
}

pub struct PasswordLogin {
    auth: AuthService,
    service: &'static str,
    failed_logins: FailedLogins,
}

impl PasswordLogin {
    pub fn new(auth: AuthService, service: &'static str) -> Self {
        Self { auth, service, failed_logins: FailedLogins::default() }
    }

    pub async fn check(&mut self, operator: &station::Callsign, password: &str) -> Checked {
        let login = self.auth.log_in(self.service, operator, password);
        match unless_answered(*operator, login).await {
            Ok(Ok(login)) => {
                self.failed_logins = FailedLogins::default();
                Checked::LoggedIn(login)
            }
            Ok(Err(Refused::WrongPassword | Refused::Disabled)) => {
                Checked::Refused(self.refuse().await)
            }
            Err(Unanswered) => Checked::Unanswered,
        }
    }

    pub async fn refuse(&mut self) -> ControlFlow<()> {
        delay_refusal(&mut self.failed_logins).await
    }
}
