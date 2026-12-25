// SPDX-License-Identifier: ISC

//! Design: [users](/docs/userd/design/users.md)

use std::time::Duration;

use strum::IntoEnumIterator;
use tonic::transport::Channel;
use urf::calls::{Calls, Service};
use urf::station;
use user_api::v1;
use user_api::v1::accounts_client::AccountsClient;

use crate::{Error, wire};

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Flags: u32 {
        const KEY_ONLY     = 1 << 2;
        const DISABLED     = 1 << 3;
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    strum::Display,
    strum::EnumIter,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[strum(serialize_all = "kebab-case")]
pub enum Role {
    Sysop,
    TrafficHandler,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Roles(u8);

impl Roles {
    pub fn contains(self, role: Role) -> bool {
        self.0 & Self::from(role).0 != 0
    }

    pub fn iter(self) -> impl Iterator<Item = Role> {
        Role::iter().filter(move |&role| self.contains(role))
    }
}

impl From<Role> for Roles {
    fn from(role: Role) -> Self {
        Self(1 << role as u8)
    }
}

impl FromIterator<Role> for Roles {
    fn from_iter<T: IntoIterator<Item = Role>>(held: T) -> Self {
        Self(held.into_iter().fold(0, |roles, role| roles | Self::from(role).0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub salt: Vec<u8>,
    pub b_pub: Vec<u8>,
    pub token: Token,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Code(u32);

impl Code {
    const DIGITS: usize = 6;

    pub fn of(number: u32) -> Self {
        Self(number % 1_000_000)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a one-time password is six digits")]
pub struct NotACode;

impl std::str::FromStr for Code {
    type Err = NotACode;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() != Self::DIGITS || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(NotACode);
        }
        text.parse().map(Self).map_err(|_| NotACode)
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:0width$}", self.0, width = Self::DIGITS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Login {
    pub roles: Roles,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    WrongPassword,
    Disabled,
}

const ANSWERED_AT_ONCE: u32 = 3;
const FURTHER_DELAY: Duration = Duration::from_secs(5);
const MOST_FAILED_LOGINS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    AtOnce,
    After(Duration),
    ThenHangUp,
}

#[derive(Debug, Default)]
pub struct FailedLogins(u32);

impl FailedLogins {
    pub fn another(&mut self) -> Answer {
        self.0 = self.0.saturating_add(1);
        match self.0 {
            ..=ANSWERED_AT_ONCE => Answer::AtOnce,
            MOST_FAILED_LOGINS.. => Answer::ThenHangUp,
            failed => Answer::After(FURTHER_DELAY * (failed - ANSWERED_AT_ONCE)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proven {
    pub server_proof: Vec<u8>,
    pub roles: Roles,
}

pub struct Keyed {
    pub server_proof: Vec<u8>,
    pub session_key: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub has_password: bool,
    pub has_totp: bool,
    pub roles: Roles,
    pub flags: Flags,
}

impl Account {
    pub fn is_sysop(&self) -> bool {
        self.roles.contains(Role::Sysop)
    }
}

#[derive(Clone)]
pub struct AuthService {
    accounts: Service<AccountsClient<Channel>, Error>,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService").finish_non_exhaustive()
    }
}

impl AuthService {
    pub(crate) fn new(calls: Calls) -> Self {
        let client = AccountsClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self { accounts: Service::new(calls, client, Error::Call) }
    }

    pub async fn log_in(
        &self,
        service: &str,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Result<Login, Refused>, Error> {
        let request =
            v1::LogInRequest { callsign: operator.to_string(), password: password.to_owned() };
        let reply =
            self.accounts.ask(|mut client| async move { client.log_in(request).await }).await?;
        let answered = wire::read_login(reply).map_err(Error::Malformed)?;
        match answered {
            Ok(_) => log::info!("{service}: auth success for {operator}"),
            Err(Refused::WrongPassword) => log::info!("{service}: auth failed for {operator}"),
            Err(Refused::Disabled) => log::info!("{service}: {operator} is disabled"),
        }
        Ok(answered)
    }

    pub async fn describe(&self, operator: &station::Callsign) -> Result<Account, Error> {
        let request = v1::DescribeRequest { callsign: operator.to_string() };
        let reply =
            self.accounts.ask(|mut client| async move { client.describe(request).await }).await?;
        Ok(Account {
            has_password: reply.has_password,
            has_totp: reply.has_totp,
            roles: wire::read_roles(&reply.roles).map_err(Error::Malformed)?,
            flags: wire::read_flags(&reply.flags).map_err(Error::Malformed)?,
        })
    }

    pub async fn challenge(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<Challenge>, Error> {
        let request = v1::ChallengeRequest { callsign: operator.to_string() };
        let reply =
            self.accounts.ask(|mut client| async move { client.challenge(request).await }).await?;
        Ok(reply.challenge.map(wire::read_challenge))
    }

    async fn prove(&self, request: v1::ProveRequest) -> Result<Option<v1::Proven>, Error> {
        let reply =
            self.accounts.ask(|mut client| async move { client.prove(request).await }).await?;
        Ok(reply.proven)
    }

    pub async fn check_proof(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Proven>, Error> {
        let proven = self.prove(wire::proof(token, a_pub, m1)).await?;
        proven.map(wire::read_proven).transpose().map_err(Error::Malformed)
    }

    pub async fn finish_srp_keyed(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Keyed>, Error> {
        let request = v1::ProveRequest { session_key: true, ..wire::proof(token, a_pub, m1) };
        let proven = self.prove(request).await?;
        proven.map(wire::read_keyed).transpose().map_err(Error::Malformed)
    }

    pub async fn check_code(
        &self,
        operator: &station::Callsign,
        code: Code,
    ) -> Result<Option<Login>, Error> {
        let request =
            v1::CheckCodeRequest { callsign: operator.to_string(), code: code.to_string() };
        let reply =
            self.accounts.ask(|mut client| async move { client.check_code(request).await }).await?;
        reply.accepted.as_ref().map(wire::read_accepted).transpose().map_err(Error::Malformed)
    }

    pub async fn set_password(
        &self,
        operator: &station::Callsign,
        plain: &str,
    ) -> Result<(), Error> {
        let request =
            v1::SetPasswordRequest { callsign: operator.to_string(), password: plain.to_owned() };
        self.accounts
            .ask(|mut client| async move { client.set_password(request).await })
            .await
            .map(drop)
    }

    pub async fn ssh_keys(&self, operator: &station::Callsign) -> Result<String, Error> {
        let request = v1::SshKeysRequest { callsign: operator.to_string() };
        let reply =
            self.accounts.ask(|mut client| async move { client.ssh_keys(request).await }).await?;
        Ok(reply.keys)
    }

    pub async fn set_ssh_keys(
        &self,
        operator: &station::Callsign,
        keys: &str,
    ) -> Result<(), Error> {
        let request =
            v1::SetSshKeysRequest { callsign: operator.to_string(), keys: keys.to_owned() };
        self.accounts
            .ask(|mut client| async move { client.set_ssh_keys(request).await })
            .await
            .map(drop)
    }

    pub async fn flags(&self, operator: &station::Callsign) -> Result<Flags, Error> {
        self.describe(operator).await.map(|account| account.flags)
    }

    pub async fn set_flags(&self, operator: &station::Callsign, flags: Flags) -> Result<(), Error> {
        let request =
            v1::SetFlagsRequest { callsign: operator.to_string(), flags: wire::flags(flags) };
        self.accounts
            .ask(|mut client| async move { client.set_flags(request).await })
            .await
            .map(drop)
    }

    pub async fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        let request =
            v1::GrantRequest { callsign: operator.to_string(), role: wire::role(role).into() };
        self.accounts.ask(|mut client| async move { client.grant(request).await }).await.map(drop)
    }

    pub async fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), Error> {
        let request =
            v1::RevokeRequest { callsign: operator.to_string(), role: wire::role(role).into() };
        self.accounts.ask(|mut client| async move { client.revoke(request).await }).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_is_named_in_lower_case_and_read_back() {
        for (role, name) in [(Role::Sysop, "sysop"), (Role::TrafficHandler, "traffic-handler")] {
            assert_eq!(role.to_string(), name);
            assert_eq!(<&'static str>::from(role), name);
            assert_eq!(name.parse::<Role>().ok(), Some(role));
        }
        assert_eq!("SYSOP".parse::<Role>().ok(), None);
        assert_eq!("operator".parse::<Role>().ok(), None);
    }

    #[test]
    fn a_user_holds_the_roles_they_were_given_and_no_other() {
        let none = Roles::default();
        assert!(!none.contains(Role::Sysop));
        assert!(!none.contains(Role::TrafficHandler));
        assert_eq!(none.iter().collect::<Vec<_>>(), []);

        let handler = Roles::from(Role::TrafficHandler);
        assert!(!handler.contains(Role::Sysop));
        assert!(handler.contains(Role::TrafficHandler));

        let both: Roles = [Role::TrafficHandler, Role::Sysop, Role::Sysop].into_iter().collect();
        assert_eq!(both.iter().collect::<Vec<_>>(), [Role::Sysop, Role::TrafficHandler]);
    }

    #[test]
    fn three_failed_logins_are_answered_at_once_and_the_tenth_ends_the_connection() {
        let mut failed = FailedLogins::default();
        let answers: Vec<Answer> = (0..10).map(|_| failed.another()).collect();
        assert_eq!(
            answers,
            [
                Answer::AtOnce,
                Answer::AtOnce,
                Answer::AtOnce,
                Answer::After(Duration::from_secs(5)),
                Answer::After(Duration::from_secs(10)),
                Answer::After(Duration::from_secs(15)),
                Answer::After(Duration::from_secs(20)),
                Answer::After(Duration::from_secs(25)),
                Answer::After(Duration::from_secs(30)),
                Answer::ThenHangUp,
            ]
        );
    }

    #[test]
    fn a_failed_login_after_the_tenth_ends_the_connection_too() {
        let mut failed = FailedLogins::default();
        for _ in 0..10 {
            failed.another();
        }
        assert_eq!(failed.another(), Answer::ThenHangUp);
    }

    #[test]
    fn a_code_is_six_digits_and_keeps_its_leading_zeros() {
        assert_eq!("081804".parse::<Code>().unwrap().to_string(), "081804");
        assert_eq!("000000".parse::<Code>().unwrap().to_string(), "000000");
        assert_eq!(Code::of(1_094_081_804).to_string(), "081804");
        assert_eq!("81804".parse::<Code>(), Err(NotACode));
        assert_eq!("0081804".parse::<Code>(), Err(NotACode));
        assert_eq!("081 804".parse::<Code>(), Err(NotACode));
        assert_eq!("+81804".parse::<Code>(), Err(NotACode));
        assert_eq!("08180x".parse::<Code>(), Err(NotACode));
        assert_eq!("".parse::<Code>(), Err(NotACode));
    }
}
