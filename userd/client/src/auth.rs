// SPDX-License-Identifier: ISC

//! Design: [users](/docs/userd/design/users.md)

use tonic::Status;
use tonic::transport::Channel;
use urf::calls::Calls;
use urf::store::StoreError;
use urf::types::station;
use user_api::v1;
use user_api::v1::accounts_client::AccountsClient;

use crate::wire;

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Flags: u32 {
        const KEY_ONLY     = 1 << 2;
        const DISABLED     = 1 << 3;
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumString, strum::IntoStaticStr,
)]
#[strum(serialize_all = "lowercase")]
pub enum Role {
    Sysop,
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
pub struct Login {
    pub sysop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    WrongPassword,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proven {
    pub server_proof: Vec<u8>,
    pub sysop: bool,
}

pub struct Keyed {
    pub server_proof: Vec<u8>,
    pub session_key: Vec<u8>,
}

struct Account {
    has_password: bool,
    roles: Vec<Role>,
    flags: Flags,
}

#[derive(Clone)]
pub struct AuthService {
    calls: Calls,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService").finish_non_exhaustive()
    }
}

impl AuthService {
    pub(crate) fn new(calls: Calls) -> Self {
        Self { calls }
    }

    fn accounts<T, F>(
        &self,
        call: impl FnOnce(AccountsClient<Channel>) -> F,
    ) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<tonic::Response<T>, Status>> + Send + 'static,
    {
        let client =
            AccountsClient::new(self.calls.channel()).max_decoding_message_size(usize::MAX);
        self.calls
            .run(call(client))
            .map_err(|error| wire::failed(&error))
            .map(tonic::Response::into_inner)
    }

    async fn aside<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&Self) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let auth = self.clone();
        tokio::task::spawn_blocking(move || ask(&auth))
            .await
            .unwrap_or_else(|e| Err(StoreError::Userd(e.to_string())))
    }

    pub async fn log_in(
        &self,
        service: &str,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<Login, Refused> {
        let request =
            v1::LogInRequest { callsign: operator.to_string(), password: password.to_owned() };
        let answered = self
            .aside(|auth| {
                let reply =
                    auth.accounts(|mut client| async move { client.log_in(request).await })?;
                wire::read_login(reply).map_err(|malformed| wire::unreadable(&malformed))
            })
            .await;
        match answered {
            Ok(Ok(login)) => {
                log::info!("{service}: auth success for {operator}");
                Ok(login)
            }
            Ok(Err(Refused::WrongPassword)) => {
                log::info!("{service}: auth failed for {operator}");
                Err(Refused::WrongPassword)
            }
            Ok(Err(Refused::Disabled)) => {
                log::info!("{service}: {operator} is disabled");
                Err(Refused::Disabled)
            }
            Err(e) => {
                log::warn!("{service}: verifying {operator}: {e}");
                Err(Refused::WrongPassword)
            }
        }
    }

    fn describe(&self, operator: &station::Callsign) -> Result<Account, StoreError> {
        let request = v1::DescribeRequest { callsign: operator.to_string() };
        let reply = self.accounts(|mut client| async move { client.describe(request).await })?;
        Ok(Account {
            has_password: reply.has_password,
            roles: wire::read_roles(&reply.roles)
                .map_err(|malformed| wire::unreadable(&malformed))?,
            flags: wire::read_flags(&reply.flags)
                .map_err(|malformed| wire::unreadable(&malformed))?,
        })
    }

    pub fn is_disabled(&self, operator: &station::Callsign) -> bool {
        self.flags(operator).map_or_else(
            |e| {
                log::warn!("asking whether {operator} is disabled: {e}");
                true
            },
            |flags| flags.contains(Flags::DISABLED),
        )
    }

    pub fn has_password(&self, operator: &station::Callsign) -> bool {
        self.describe(operator).map_or_else(
            |e| {
                log::warn!("asking whether {operator} has a password: {e}");
                true
            },
            |account| account.has_password,
        )
    }

    pub fn is_sysop(&self, operator: &station::Callsign) -> bool {
        self.describe(operator).map_or_else(
            |e| {
                log::warn!("asking whether {operator} is sysop: {e}");
                false
            },
            |account| account.roles.contains(&Role::Sysop),
        )
    }

    pub fn srp_challenge(&self, operator: &station::Callsign) -> Option<Challenge> {
        self.challenge(operator).unwrap_or_else(|e| {
            log::warn!("SRP challenge for {operator}: {e}");
            None
        })
    }

    pub fn challenge(&self, operator: &station::Callsign) -> Result<Option<Challenge>, StoreError> {
        let request = v1::ChallengeRequest { callsign: operator.to_string() };
        let reply = self.accounts(|mut client| async move { client.challenge(request).await })?;
        Ok(reply.challenge.map(wire::read_challenge))
    }

    fn prove(&self, request: v1::ProveRequest) -> Result<Option<v1::Proven>, StoreError> {
        let reply = self.accounts(|mut client| async move { client.prove(request).await })?;
        Ok(reply.proven)
    }

    pub fn finish_srp(&self, token: Token, a_pub: &[u8], m1: &[u8]) -> Option<Proven> {
        let proven = self.prove(wire::proof(token, a_pub, m1)).and_then(|proven| {
            proven
                .map(wire::read_proven)
                .transpose()
                .map_err(|malformed| wire::unreadable(&malformed))
        });
        proven.unwrap_or_else(|e| {
            log::warn!("checking an SRP proof: {e}");
            None
        })
    }

    pub fn finish_srp_keyed(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Keyed>, StoreError> {
        let request = v1::ProveRequest { session_key: true, ..wire::proof(token, a_pub, m1) };
        let proven = self.prove(request)?;
        proven.map(wire::read_keyed).transpose().map_err(|malformed| wire::unreadable(&malformed))
    }

    pub async fn set_password(
        &self,
        operator: &station::Callsign,
        plain: &str,
    ) -> Result<(), StoreError> {
        let request =
            v1::SetPasswordRequest { callsign: operator.to_string(), password: plain.to_owned() };
        self.aside(|auth| {
            auth.accounts(|mut client| async move { client.set_password(request).await }).map(drop)
        })
        .await
    }

    pub fn ssh_keys(&self, operator: &station::Callsign) -> Result<String, StoreError> {
        let request = v1::SshKeysRequest { callsign: operator.to_string() };
        let reply = self.accounts(|mut client| async move { client.ssh_keys(request).await })?;
        Ok(reply.keys)
    }

    pub fn set_ssh_keys(&self, operator: &station::Callsign, keys: &str) -> Result<(), StoreError> {
        let request =
            v1::SetSshKeysRequest { callsign: operator.to_string(), keys: keys.to_owned() };
        self.accounts(|mut client| async move { client.set_ssh_keys(request).await }).map(drop)
    }

    pub fn flags(&self, operator: &station::Callsign) -> Result<Flags, StoreError> {
        self.describe(operator).map(|account| account.flags)
    }

    pub fn set_flags(&self, operator: &station::Callsign, flags: Flags) -> Result<(), StoreError> {
        let request =
            v1::SetFlagsRequest { callsign: operator.to_string(), flags: wire::flags(flags) };
        self.accounts(|mut client| async move { client.set_flags(request).await }).map(drop)
    }

    pub fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), StoreError> {
        let request =
            v1::GrantRequest { callsign: operator.to_string(), role: wire::role(role).into() };
        self.accounts(|mut client| async move { client.grant(request).await }).map(drop)
    }

    pub fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), StoreError> {
        let request =
            v1::RevokeRequest { callsign: operator.to_string(), role: wire::role(role).into() };
        self.accounts(|mut client| async move { client.revoke(request).await }).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_is_named_in_lower_case_and_read_back() {
        assert_eq!(Role::Sysop.to_string(), "sysop");
        assert_eq!(<&'static str>::from(Role::Sysop), "sysop");
        assert_eq!("sysop".parse::<Role>().ok(), Some(Role::Sysop));
        assert_eq!("SYSOP".parse::<Role>().ok(), None);
        assert_eq!("operator".parse::<Role>().ok(), None);
    }
}
