// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Shared authentication types and [`AuthService`] facade.
//!
//! Provides user credentials, authentication logic, and a unified
//! auth service used across all interactive server transports.
//!
//! Design: [authentication](/docs/design/authentication.md)

use crate::store::profile::Store as _;

/// Authentication credential for a user account.
///
/// A user authenticates via exactly one mechanism: plaintext password
/// comparison or SRP-6a challenge-response.  These are mutually
/// exclusive — when SRP registration data exists, the plaintext
/// password is not needed.
#[derive(Debug, Clone)]
pub enum Credential {
    /// Plaintext password.
    Password(String),
    /// SRP-6a registration data (salt + verifier).
    Srp(SrpRegistration),
}

/// Error constructing an [`AppUser`].
#[derive(Debug, Clone)]
pub struct EmptySysopCredential;

impl std::fmt::Display for EmptySysopCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sysop user requires non-empty credentials")
    }
}

impl std::error::Error for EmptySysopCredential {}

/// A configured user account.
///
/// Sysop accounts are guaranteed at construction time to have non-empty
/// credentials — a sysop user cannot be created with an empty password.
/// Use [`AppUser::new`] to construct.
#[derive(Debug, Clone)]
pub struct AppUser {
    username: String,
    callsign: String,
    credential: Credential,
    sysop: bool,
}

impl AppUser {
    /// Create a user account with validated credentials.
    ///
    /// Returns [`EmptySysopCredential`] if `sysop` is true and the
    /// credential is an empty password.
    pub fn new(
        username: String,
        callsign: String,
        credential: Credential,
        sysop: bool,
    ) -> Result<Self, EmptySysopCredential> {
        if sysop && matches!(&credential, Credential::Password(pw) if pw.is_empty()) {
            return Err(EmptySysopCredential);
        }
        Ok(Self { username, callsign, credential, sysop })
    }

    /// Username for login.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Callsign associated with this account.
    pub fn callsign(&self) -> &str {
        &self.callsign
    }

    /// Whether this user has system operator access.
    pub fn is_sysop(&self) -> bool {
        self.sysop
    }

    /// Authentication credential for this user.
    pub fn credential(&self) -> &Credential {
        &self.credential
    }
}

/// SRP-6a registration data stored per user.
///
/// Generated from the user's password during registration or password change.
/// The plaintext password is not required once SRP data exists.
#[derive(Debug, Clone)]
pub struct SrpRegistration {
    /// Random salt (32 bytes).
    pub salt: Vec<u8>,
    /// Password verifier `v = g^H(salt, H(username:password)) mod N`.
    pub verifier: Vec<u8>,
}

/// Authentication configuration shared across servers.
#[derive(Debug, Clone)]
pub struct Config {
    /// Configured user accounts.
    pub users: Vec<AppUser>,
    /// Login prompt text.
    pub login_msg: String,
    /// Password prompt text.
    pub password_msg: String,
    /// Welcome text after authentication.
    pub ctext: String,
    /// Node callsign (shown in prompts).
    pub node_id: String,
    /// Enable SRP-6a authentication for BBS logins.
    pub srp_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            users: Vec::new(),
            login_msg: "user: ".into(),
            password_msg: "password: ".into(),
            ctext: String::new(),
            node_id: String::new(),
            srp_enabled: false,
        }
    }
}

/// Look up a user by username and verify a plaintext password.
///
/// Supports both credential types:
/// - `Credential::Password` — direct string comparison.
/// - `Credential::Srp` — recomputes the verifier from the plaintext
///   password and the stored salt, then compares against the stored
///   verifier.  Uses the stored username (not user input) to avoid
///   case-sensitivity issues.
///
/// For interactive SRP challenge-response, use [`begin_srp_auth`] instead.
pub fn authenticate<'a>(config: &'a Config, username: &str, password: &str) -> Option<&'a AppUser> {
    use crate::types::crypto::srp;

    config.users.iter().find(|u| {
        u.username.eq_ignore_ascii_case(username)
            && match &u.credential {
                Credential::Password(pw) => pw == password,
                Credential::Srp(reg) => {
                    let check = srp::register_with_salt(
                        u.username.as_bytes(),
                        password.as_bytes(),
                        &reg.salt,
                    );
                    check.verifier == reg.verifier
                }
            }
    })
}

/// Look up a user by username only (for multi-step login flows).
pub fn find_user<'a>(config: &'a Config, username: &str) -> Option<&'a AppUser> {
    config.users.iter().find(|u| u.username.eq_ignore_ascii_case(username))
}

/// Begin SRP-6a authentication for a user that has SRP registration data.
///
/// Returns the server session and the user's salt + server public ephemeral
/// to send to the client as a challenge. The caller must then collect the
/// client's public ephemeral (A) and proof (M1), and call
/// [`ServerSession::verify`] to complete authentication.
///
/// Returns `None` if the user has no SRP registration data.
pub fn begin_srp_auth(user: &AppUser) -> Option<(crate::types::crypto::srp::ServerSession, &[u8])> {
    let Credential::Srp(ref reg) = user.credential else {
        return None;
    };
    let session = crate::types::crypto::srp::ServerSession::new(&reg.salt, &reg.verifier);
    Some((session, &reg.salt))
}

impl From<&crate::types::config::StationConfig> for Config {
    fn from(sc: &crate::types::config::StationConfig) -> Self {
        use crate::types::crypto::srp;

        let node_id = sc.identity.node_id.as_ref().map_or(String::new(), |id| id.to_string());
        let users = if !node_id.is_empty() && !sc.security.sysop_password.is_empty() {
            // Derive SRP-6a verifier at parse time — the plaintext password
            // is never stored in memory beyond this point.
            let reg = srp::register(node_id.as_bytes(), sc.security.sysop_password.as_bytes());
            // unwrap: SRP credentials are always non-empty.
            vec![
                AppUser::new(
                    node_id.clone(),
                    node_id.clone(),
                    Credential::Srp(SrpRegistration { salt: reg.salt, verifier: reg.verifier }),
                    true,
                )
                .unwrap(),
            ]
        } else {
            Vec::new()
        };
        Self {
            users,
            ctext: sc.beacons.ctext.clone(),
            node_id,
            srp_enabled: sc.security.srp_enable_bbs,
            ..Default::default()
        }
    }
}

/// Write sysop SRP credentials from auth config to the profile store.
///
/// Called once at startup to ensure the sysop's SRP credentials are
/// available in the profile store.  Creates the sysop profile if it
/// doesn't exist, then writes the SRP salt/verifier and sets the
/// `HAS_SRP` auth flag.
pub fn seed_sysop_credentials(
    config: &Config,
    profiles: &dyn crate::store::profile::Store,
    now: jiff::Timestamp,
) -> Result<(), crate::store::error::StoreError> {
    for user in &config.users {
        if !user.sysop {
            continue;
        }
        let Credential::Srp(ref reg) = user.credential else {
            continue;
        };

        // Ensure profile exists.
        profiles.get_or_create(user.callsign(), now)?;

        // Write SRP credentials.
        let creds = crate::store::profile::SrpCredentials {
            salt: reg.salt.clone(),
            verifier: reg.verifier.clone(),
        };
        profiles.set_srp_credentials(user.callsign(), &creds)?;

        // Set HAS_SRP flag (preserving other flags).
        let mut flags = profiles
            .get_auth_flags(user.callsign())?
            .unwrap_or(crate::store::profile::AuthFlags::empty());
        flags.insert(crate::store::profile::AuthFlags::HAS_SRP);
        profiles.set_auth_flags(user.callsign(), flags)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Password hashing (Argon2id)
// ---------------------------------------------------------------------------

/// Hash a plaintext password with Argon2id.
///
/// Returns `None` if hashing fails (should not happen in practice).
/// An empty password returns `None`.
pub fn hash_password(plain: &str) -> Option<String> {
    use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
    if plain.is_empty() {
        return None;
    }
    let salt = SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    let argon2 = Argon2::default();
    argon2.hash_password(plain.as_bytes(), &salt).ok().map(|h| h.to_string())
}

/// Verify a plaintext password against an Argon2 hash string.
///
/// Returns `false` if the hash is empty, malformed, or does not match.
pub fn verify_hash(hash: &str, plain: &str) -> bool {
    use argon2::{Argon2, PasswordVerifier, password_hash::PasswordHash};
    if hash.is_empty() || plain.is_empty() {
        return false;
    }
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default().verify_password(plain.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

/// Look up the password hash from a profile store and verify against it.
///
/// Returns `Ok(false)` if the callsign has no profile or no password set.
pub fn verify_password(
    store: &dyn crate::store::profile::Store,
    call: &str,
    plain: &str,
) -> Result<bool, crate::store::StoreError> {
    match store.get_password_hash(call)? {
        Some(hash) => Ok(verify_hash(&hash, plain)),
        None => Ok(false),
    }
}

/// Hash a plaintext password and store all derived credentials.
///
/// Sets the Argon2id hash for IMAP/POP3/SMTP/webmail login, generates
/// SRP-6a registration data for Telnet SRP login, and updates auth
/// flags accordingly.  An empty password clears all credentials.
pub fn set_password(
    store: &dyn crate::store::profile::Store,
    call: &str,
    plain: &str,
) -> Result<(), crate::store::StoreError> {
    use crate::store::profile;

    if plain.is_empty() {
        store.set_password_hash(call, "")?;
        store.set_srp_credentials(
            call,
            &profile::SrpCredentials { salt: vec![], verifier: vec![] },
        )?;
        let mut flags = store.get_auth_flags(call)?.unwrap_or(profile::AuthFlags::empty());
        flags.remove(profile::AuthFlags::HAS_PASSWORD | profile::AuthFlags::HAS_SRP);
        store.set_auth_flags(call, flags)?;
    } else {
        let hash = hash_password(plain)
            .ok_or_else(|| crate::store::StoreError::logic("password hashing failed"))?;
        store.set_password_hash(call, &hash)?;

        let reg = crate::types::crypto::srp::register(call.as_bytes(), plain.as_bytes());
        store.set_srp_credentials(
            call,
            &profile::SrpCredentials { salt: reg.salt, verifier: reg.verifier },
        )?;

        let mut flags = store.get_auth_flags(call)?.unwrap_or(profile::AuthFlags::empty());
        flags.insert(profile::AuthFlags::HAS_PASSWORD | profile::AuthFlags::HAS_SRP);
        store.set_auth_flags(call, flags)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// AuthService — unified authentication facade
// ---------------------------------------------------------------------------

/// Outcome of a password verification attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthResult {
    /// Credentials matched; `sysop` indicates operator status.
    Authenticated { sysop: bool },
    /// Bad password or unknown callsign.
    Failed,
    /// Account exists but is locked (`AuthFlags::DISABLED`).
    AccountDisabled,
}

/// Unified authentication facade wrapping config-based users and the
/// profile store.
///
/// All transports authenticate through this service.  It checks
/// config-based users first (sysop account), then falls back to
/// store-backed credentials (Argon2id password hashes).
#[derive(Clone)]
pub struct AuthService {
    config: Config,
    profiles: crate::store::profile::Handle,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService").field("config", &self.config).finish_non_exhaustive()
    }
}

impl AuthService {
    /// Create an auth service from the parsed auth config and
    /// a profile store handle.
    pub fn new(config: Config, profiles: crate::store::profile::Handle) -> Self {
        Self { config, profiles }
    }

    /// Verify a plaintext password against config-based and store-backed
    /// credentials.
    ///
    /// Checks config-based users first (sysop via SRP verifier
    /// recomputation), then store-backed Argon2id password hashes.
    pub fn verify_password(&self, call: &str, password: &str) -> AuthResult {
        // Check for disabled account.
        if let Ok(Some(flags)) = self.profiles.get_auth_flags(call)
            && flags.contains(crate::store::profile::AuthFlags::DISABLED)
        {
            return AuthResult::AccountDisabled;
        }

        // Config-based users (sysop).
        if let Some(user) = authenticate(&self.config, call, password) {
            return AuthResult::Authenticated { sysop: user.is_sysop() };
        }

        // Store-backed Argon2id password hash.
        match verify_password(&self.profiles, call, password) {
            Ok(true) => AuthResult::Authenticated { sysop: false },
            _ => AuthResult::Failed,
        }
    }

    /// Begin SRP-6a challenge-response for a callsign.
    ///
    /// Returns the server session and salt to send as a challenge.
    /// Returns `None` if SRP is disabled or the callsign has no SRP
    /// credentials.
    pub fn begin_srp(
        &self,
        call: &str,
    ) -> Option<(crate::types::crypto::srp::ServerSession, Vec<u8>)> {
        if !self.config.srp_enabled {
            return None;
        }

        // Config-based SRP (sysop).
        if let Some(user) = find_user(&self.config, call)
            && let Some((session, salt)) = begin_srp_auth(user)
        {
            return Some((session, salt.to_vec()));
        }

        // Store-backed SRP credentials.
        if let Ok(Some(creds)) = self.profiles.get_srp_credentials(call)
            && !creds.salt.is_empty()
            && !creds.verifier.is_empty()
        {
            let session =
                crate::types::crypto::srp::ServerSession::new(&creds.salt, &creds.verifier);
            return Some((session, creds.salt));
        }

        None
    }

    /// Whether the given callsign has system operator privileges.
    pub fn is_sysop(&self, call: &str) -> bool {
        self.config.users.iter().any(|u| u.callsign().eq_ignore_ascii_case(call) && u.is_sysop())
    }

    /// Hash and store a password for a callsign.
    pub fn set_password(
        &self,
        call: &str,
        plain: &str,
    ) -> Result<(), crate::store::error::StoreError> {
        set_password(&self.profiles, call, plain)
    }

    /// Profile store handle (for non-auth profile lookups).
    pub fn profiles(&self) -> &crate::store::profile::Handle {
        &self.profiles
    }

    /// Login prompt text.
    pub fn login_msg(&self) -> &str {
        &self.config.login_msg
    }

    /// Password prompt text.
    pub fn password_msg(&self) -> &str {
        &self.config.password_msg
    }

    /// Welcome text shown after authentication.
    pub fn ctext(&self) -> &str {
        &self.config.ctext
    }

    /// Node callsign.
    pub fn node_id(&self) -> &str {
        &self.config.node_id
    }

    /// Whether SRP-6a is enabled for BBS logins.
    pub fn srp_enabled(&self) -> bool {
        self.config.srp_enabled
    }

    /// Retrieve SSH authorized keys text for a callsign.
    pub fn get_ssh_keys(&self, call: &str) -> Option<String> {
        self.profiles.get_ssh_keys(call).ok().flatten()
    }

    /// Store SSH authorized keys text for a callsign.
    pub fn set_ssh_keys(
        &self,
        call: &str,
        keys: &str,
    ) -> Result<(), crate::store::error::StoreError> {
        self.profiles.set_ssh_keys(call, keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_config() -> Config {
        Config {
            users: vec![
                AppUser::new(
                    "sysop".into(),
                    "N7LEM".into(),
                    Credential::Password("secret".into()),
                    true,
                )
                .unwrap(),
                AppUser::new(
                    "guest".into(),
                    "GUEST".into(),
                    Credential::Password("guest".into()),
                    false,
                )
                .unwrap(),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn authenticate_valid() {
        let config = make_config();
        let user = authenticate(&config, "sysop", "secret").unwrap();
        assert_eq!(user.callsign(), "N7LEM");
        assert!(user.is_sysop());
    }

    #[test]
    fn authenticate_case_insensitive_username() {
        let config = make_config();
        assert!(authenticate(&config, "SYSOP", "secret").is_some());
        assert!(authenticate(&config, "Sysop", "secret").is_some());
    }

    #[test]
    fn authenticate_wrong_password() {
        let config = make_config();
        assert!(authenticate(&config, "sysop", "wrong").is_none());
    }

    #[test]
    fn authenticate_unknown_user() {
        let config = make_config();
        assert!(authenticate(&config, "nobody", "secret").is_none());
    }

    #[test]
    fn find_user_exists() {
        let config = make_config();
        assert!(find_user(&config, "sysop").is_some());
        assert!(find_user(&config, "GUEST").is_some());
    }

    #[test]
    fn find_user_missing() {
        let config = make_config();
        assert!(find_user(&config, "nobody").is_none());
    }

    #[test]
    fn begin_srp_auth_no_registration() {
        let user =
            AppUser::new("test".into(), "N7LEM".into(), Credential::Password("pass".into()), false)
                .unwrap();
        assert!(begin_srp_auth(&user).is_none());
    }

    #[test]
    fn begin_srp_auth_with_registration() {
        use crate::types::crypto::srp;

        let reg = srp::register_with_salt(b"test", b"pass", &[0xAA; 32]);
        let user = AppUser::new(
            "test".into(),
            "N7LEM".into(),
            Credential::Srp(SrpRegistration {
                salt: reg.salt.clone(),
                verifier: reg.verifier.clone(),
            }),
            false,
        )
        .unwrap();

        let (server_session, salt) = begin_srp_auth(&user).unwrap();
        assert_eq!(salt, &reg.salt);

        // Complete the SRP flow: client processes challenge, server verifies
        let mut client = srp::ClientSession::new(b"test", b"pass");
        let client_proof = client.process_challenge(salt, server_session.public_ephemeral());
        let result = server_session.verify(client.public_ephemeral(), &client_proof);
        assert!(result.is_ok());

        // Session keys match
        let verified = result.unwrap();
        assert_eq!(client.session_key().unwrap(), &verified.session_key);
    }

    #[test]
    fn srp_auth_wrong_password_fails() {
        use crate::types::crypto::srp;

        let reg = srp::register_with_salt(b"test", b"correct", &[0xBB; 32]);
        let user = AppUser::new(
            "test".into(),
            "N7LEM".into(),
            Credential::Srp(SrpRegistration {
                salt: reg.salt.clone(),
                verifier: reg.verifier.clone(),
            }),
            false,
        )
        .unwrap();

        let (server_session, salt) = begin_srp_auth(&user).unwrap();
        let mut client = srp::ClientSession::new(b"test", b"wrong");
        let client_proof = client.process_challenge(salt, server_session.public_ephemeral());
        let result = server_session.verify(client.public_ephemeral(), &client_proof);
        assert!(result.is_err());
    }

    #[test]
    fn config_from_station_config() {
        use crate::types::config::StationConfig;
        use crate::types::station;

        let mut sc = StationConfig::default();
        sc.identity.node_id = Some(station::Id::parse("N7LEM").unwrap());
        sc.security.sysop_password = "s3cret".into();
        sc.security.srp_enable_bbs = true;
        sc.beacons.ctext = "Welcome!\r\n".into();

        let auth = Config::from(&sc);
        assert_eq!(auth.node_id, "N7LEM");
        assert_eq!(auth.ctext, "Welcome!\r\n");
        assert!(auth.srp_enabled);
        assert_eq!(auth.login_msg, "user: ");
        assert_eq!(auth.password_msg, "password: ");
        assert_eq!(auth.users.len(), 1);
        assert_eq!(auth.users[0].username(), "N7LEM");
        assert!(auth.users[0].is_sysop());
        // Config produces SRP credentials — plaintext password never stored.
        assert!(matches!(auth.users[0].credential(), Credential::Srp(_)));
        // Plaintext password can still be verified through SRP recomputation.
        assert!(authenticate(&auth, "N7LEM", "s3cret").is_some());
        assert!(authenticate(&auth, "N7LEM", "wrong").is_none());
    }

    #[test]
    fn config_from_station_config_no_password() {
        use crate::types::config::StationConfig;

        let mut sc = StationConfig::default();
        sc.security.sysop_password = String::new();

        let auth = Config::from(&sc);
        assert!(auth.users.is_empty());
    }

    // --- Credential enum + constructor API tests ---

    #[test]
    fn sysop_with_empty_password_rejected() {
        let result =
            AppUser::new("sysop".into(), "N7LEM".into(), Credential::Password(String::new()), true);
        assert!(result.is_err());
    }

    #[test]
    fn sysop_with_password_accepted() {
        let user = AppUser::new(
            "sysop".into(),
            "N7LEM".into(),
            Credential::Password("secret".into()),
            true,
        )
        .unwrap();
        assert_eq!(user.username(), "sysop");
        assert_eq!(user.callsign(), "N7LEM");
        assert!(user.is_sysop());
        assert!(matches!(user.credential(), Credential::Password(pw) if pw == "secret"));
    }

    #[test]
    fn sysop_with_srp_accepted() {
        use crate::types::crypto::srp;

        let reg = srp::register_with_salt(b"sysop", b"secret", &[0xCC; 32]);
        let user = AppUser::new(
            "sysop".into(),
            "N7LEM".into(),
            Credential::Srp(SrpRegistration {
                salt: reg.salt.clone(),
                verifier: reg.verifier.clone(),
            }),
            true,
        )
        .unwrap();
        assert!(user.is_sysop());
        assert!(matches!(user.credential(), Credential::Srp(_)));
    }

    #[test]
    fn regular_user_with_password() {
        let user = AppUser::new(
            "guest".into(),
            "GUEST".into(),
            Credential::Password("guest".into()),
            false,
        )
        .unwrap();
        assert_eq!(user.username(), "guest");
        assert!(!user.is_sysop());
    }

    #[test]
    fn regular_user_empty_password_allowed() {
        // Non-sysop users can have empty credentials (they just won't
        // authenticate via plaintext — harmless).
        let user =
            AppUser::new("anon".into(), "ANON".into(), Credential::Password(String::new()), false);
        assert!(user.is_ok());
    }

    #[test]
    fn authenticate_srp_credential_valid() {
        use crate::types::crypto::srp;

        let reg = srp::register_with_salt(b"sysop", b"secret", &[0xAA; 32]);
        let config = Config {
            users: vec![
                AppUser::new(
                    "sysop".into(),
                    "N7LEM".into(),
                    Credential::Srp(SrpRegistration { salt: reg.salt, verifier: reg.verifier }),
                    true,
                )
                .unwrap(),
            ],
            ..Default::default()
        };

        let user = authenticate(&config, "sysop", "secret").unwrap();
        assert_eq!(user.callsign(), "N7LEM");
        assert!(user.is_sysop());
    }

    #[test]
    fn authenticate_srp_credential_wrong_password() {
        use crate::types::crypto::srp;

        let reg = srp::register_with_salt(b"sysop", b"correct", &[0xBB; 32]);
        let config = Config {
            users: vec![
                AppUser::new(
                    "sysop".into(),
                    "N7LEM".into(),
                    Credential::Srp(SrpRegistration { salt: reg.salt, verifier: reg.verifier }),
                    true,
                )
                .unwrap(),
            ],
            ..Default::default()
        };

        assert!(authenticate(&config, "sysop", "wrong").is_none());
    }

    #[test]
    fn authenticate_srp_case_insensitive_username() {
        use crate::types::crypto::srp;

        let reg = srp::register_with_salt(b"N7LEM", b"secret", &[0xCC; 32]);
        let config = Config {
            users: vec![
                AppUser::new(
                    "N7LEM".into(),
                    "N7LEM".into(),
                    Credential::Srp(SrpRegistration { salt: reg.salt, verifier: reg.verifier }),
                    true,
                )
                .unwrap(),
            ],
            ..Default::default()
        };

        // Lowercase login still works — stored username used for SRP.
        assert!(authenticate(&config, "n7lem", "secret").is_some());
    }

    #[test]
    fn seed_sysop_credentials_writes_to_store() {
        use crate::store::profile::Store as _;
        use crate::types::config::StationConfig;
        use crate::types::station;

        let mut sc = StationConfig::default();
        sc.identity.node_id = Some(station::Id::parse("N7LEM").unwrap());
        sc.security.sysop_password = "s3cret".into();

        let auth = Config::from(&sc);

        // Seed into an in-memory profile store.
        let store = crate::store::profile::Handle::open(std::path::Path::new(":memory:")).unwrap();
        let now = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        seed_sysop_credentials(&auth, &store, now).unwrap();

        // SRP credentials should be in the store.
        let creds = store.get_srp_credentials("N7LEM").unwrap().unwrap();
        let Credential::Srp(ref reg) = auth.users[0].credential else {
            panic!("expected SRP credential");
        };
        assert_eq!(creds.salt, reg.salt);
        assert_eq!(creds.verifier, reg.verifier);

        // HAS_SRP flag should be set.
        let flags = store.get_auth_flags("N7LEM").unwrap().unwrap();
        assert!(flags.contains(crate::store::profile::AuthFlags::HAS_SRP));
    }

    // --- Password hashing tests (moved from core/src/auth.rs) ---

    #[test]
    fn hash_verify_roundtrip() {
        let hash = hash_password("secret123").unwrap();
        assert!(verify_hash(&hash, "secret123"));
        assert!(!verify_hash(&hash, "wrong"));
    }

    #[test]
    fn empty_password_returns_none() {
        assert!(hash_password("").is_none());
    }

    #[test]
    fn verify_empty_hash_fails() {
        assert!(!verify_hash("", "anything"));
        assert!(!verify_hash("", ""));
    }

    #[test]
    fn verify_empty_plain_fails() {
        let hash = hash_password("test").unwrap();
        assert!(!verify_hash(&hash, ""));
    }

    #[test]
    fn set_password_stores_argon2_and_srp() {
        use crate::store::profile::Store as _;

        let store = crate::store::profile::Handle::open(std::path::Path::new(":memory:")).unwrap();
        let now = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        store.get_or_create("N7LEM", now).unwrap();

        set_password(&store, "N7LEM", "hunter2").unwrap();

        assert!(verify_password(&store, "N7LEM", "hunter2").unwrap());
        assert!(!verify_password(&store, "N7LEM", "wrong").unwrap());

        let creds = store.get_srp_credentials("N7LEM").unwrap().unwrap();
        assert!(!creds.salt.is_empty());
        assert!(!creds.verifier.is_empty());

        let check =
            crate::types::crypto::srp::register_with_salt(b"N7LEM", b"hunter2", &creds.salt);
        assert_eq!(check.verifier, creds.verifier);

        let flags = store.get_auth_flags("N7LEM").unwrap().unwrap();
        assert!(flags.contains(crate::store::profile::AuthFlags::HAS_PASSWORD));
        assert!(flags.contains(crate::store::profile::AuthFlags::HAS_SRP));
    }

    #[test]
    fn set_password_empty_clears_all_credentials() {
        use crate::store::profile::Store as _;

        let store = crate::store::profile::Handle::open(std::path::Path::new(":memory:")).unwrap();
        let now = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        store.get_or_create("N7LEM", now).unwrap();

        set_password(&store, "N7LEM", "hunter2").unwrap();
        assert!(verify_password(&store, "N7LEM", "hunter2").unwrap());

        set_password(&store, "N7LEM", "").unwrap();

        assert!(!verify_password(&store, "N7LEM", "hunter2").unwrap());
        assert!(store.get_srp_credentials("N7LEM").unwrap().is_none());

        let flags = store.get_auth_flags("N7LEM").unwrap().unwrap();
        assert!(!flags.contains(crate::store::profile::AuthFlags::HAS_PASSWORD));
        assert!(!flags.contains(crate::store::profile::AuthFlags::HAS_SRP));
    }
}
