# Authentication Architecture

This document describes the authentication architecture for ubpq-rs,
replacing the ad-hoc plaintext password system inherited from LinBPQ.

## Problem

Authentication is fragmented across two independent subsystems:

1. **Config-based** (`apps/src/auth.rs`): A single sysop account with a
   plaintext password from the config file.  Used by Telnet, SSH, FTP,
   and HTTP admin routes.  Credentials live in memory as `auth::Config`.

2. **Store-backed** (`core/src/auth.rs`): Argon2id password hashes in
   the profile store.  Used by IMAP, POP3, SMTP, NNTP, and webmail.
   Any callsign can set a password via BBS `PASSWORD` command.

These systems don't talk to each other.  A callsign authenticated via
the config path has no profile store entry; a callsign with a store
password can't log into SSH.  SRP-6a primitives exist in
`types/src/crypto/srp.rs` and are wired for Telnet, but no other
transport uses them.

## Design principles

Two independent, composable axes:

1. **Credential types** — what proves identity
   - SRP-6a verifier (salt + verifier, never plaintext stored at rest)
   - SSH public key (Ed25519, ECDSA)
   - Future: certificates, HMAC challenge-response for radio

2. **Transports** — how the auth exchange is carried
   - SSH: native pubkey auth + password-channel SRP
   - Telnet: SRP challenge-response (already implemented)
   - HTTP/WebSocket: session cookie backed by SRP or password login
   - IMAP/POP3/SMTP/NNTP: password-based (SRP not applicable — standard
     protocol commands)
   - BBS (radio): SRP challenge-response over the link
   - FTP: password-based (protocol limitation)

Each transport consults the **credential store** for whatever credential
types it supports.  The store is the single source of truth.

## Credential store

Credentials belong in the profile store — the profile already represents
"a known user identified by callsign."  Auth credentials are attributes
of that identity.

### Schema additions to `profiles` table

```sql
ALTER TABLE profiles ADD COLUMN srp_salt       BLOB    NOT NULL DEFAULT x'';
ALTER TABLE profiles ADD COLUMN srp_verifier   BLOB    NOT NULL DEFAULT x'';
ALTER TABLE profiles ADD COLUMN ssh_keys       TEXT    NOT NULL DEFAULT '';
ALTER TABLE profiles ADD COLUMN auth_flags     INTEGER NOT NULL DEFAULT 0;
```

- `srp_salt` — 32-byte random salt for SRP-6a
- `srp_verifier` — SRP-6a password verifier `v = g^H(s, H(I:P)) mod N`
- `ssh_keys` — authorized public keys (OpenSSH format, one per line)
- `auth_flags` — per-user policy bitfield:
  - Bit 0: `HAS_PASSWORD` — password hash is set
  - Bit 1: `HAS_SRP` — SRP credentials are set
  - Bit 2: `KEY_ONLY` — reject password auth, require SSH key
  - Bit 3: `DISABLED` — account locked

The existing `password_hash` column remains for Argon2id hashes used
by protocols that cannot do SRP (IMAP, POP3, SMTP).

### Store trait additions

```rust
trait Store {
    // Existing:
    fn get_password_hash(&self, call: &str) -> Result<Option<String>, StoreError>;
    fn set_password_hash(&self, call: &str, hash: &str) -> Result<(), StoreError>;

    // New:
    fn get_srp_credentials(&self, call: &str) -> Result<Option<SrpCredentials>, StoreError>;
    fn set_srp_credentials(&self, call: &str, creds: &SrpCredentials) -> Result<(), StoreError>;
    fn get_ssh_keys(&self, call: &str) -> Result<Option<String>, StoreError>;
    fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), StoreError>;
    fn get_auth_flags(&self, call: &str) -> Result<Option<u32>, StoreError>;
    fn set_auth_flags(&self, call: &str, flags: u32) -> Result<(), StoreError>;
}
```

### SrpCredentials type

```rust
pub struct SrpCredentials {
    pub salt: Vec<u8>,
    pub verifier: Vec<u8>,
}
```

## Config-time SRP registration

The config file stores a plaintext password for human convenience.
At config parse time, the parser immediately derives the SRP verifier
and discards the plaintext:

```
security {
    sysop-password "s3cret"     // human writes this
    srp-enable-bbs true
}
```

Parse flow:
1. Read `sysop-password` as String
2. Call `srp::register(node_id.as_bytes(), password.as_bytes())`
3. Store `SrpRegistration { salt, verifier }` in the auth config
4. The plaintext is dropped after parsing

The `From<&station::Config> for auth::Config` impl changes to produce
`Credential::Srp(...)` instead of `Credential::Password(...)`.  On
first startup, the sysop's SRP credentials are also written to the
profile store.

## Unified auth flow

All transports consult a single `AuthService` that wraps the profile
store and auth config:

```rust
pub struct AuthService {
    profiles: Arc<dyn profile::Store>,
    sysop_id: Option<station::Id>,
}

impl AuthService {
    /// Verify password (Argon2id hash in store, or SRP if available).
    pub fn verify_password(&self, call: &str, plain: &str) -> Result<AuthResult>;

    /// Begin SRP challenge for a callsign.
    pub fn begin_srp(&self, call: &str) -> Result<Option<(ServerSession, Vec<u8>)>>;

    /// Check SSH public key against stored authorized keys.
    pub fn check_ssh_key(&self, call: &str, key: &PublicKey) -> Result<bool>;

    /// Is this callsign the sysop?
    pub fn is_sysop(&self, call: &str) -> bool;

    /// Register or update password for a callsign.
    pub fn set_password(&self, call: &str, plain: &str) -> Result<()>;
}
```

`AuthResult` encodes the outcome:

```rust
pub enum AuthResult {
    Authenticated { sysop: bool },
    Failed,
    AccountDisabled,
    NoCredentials,
}
```

## Transport integration

### SSH
- `auth_publickey`: check `AuthService::check_ssh_key()`
- `auth_password`: call `AuthService::verify_password()`
- Future: SRP-over-password-channel

### Telnet
- Already implements SRP flow — switch from in-memory `auth::Config`
  to `AuthService::begin_srp()`
- Plaintext fallback: `AuthService::verify_password()`

### HTTP/WebSocket
- Login endpoint calls `AuthService::verify_password()`
- Session cookie management unchanged (webmail `SessionStore`)

### IMAP/POP3/SMTP/NNTP/FTP
- Replace direct `core::auth::verify_password()` calls with
  `AuthService::verify_password()`
- No SRP (protocol-level limitation)

### BBS (radio sessions)
- SRP challenge-response over the L4 link (future, when session
  drivers are wired — ubpq-8xg)

## Implementation phases

### Phase 1: Credential store schema
- Add columns to profiles table (migration)
- Add store trait methods
- Add `SrpCredentials` type
- Tests: round-trip SRP credentials through store

### Phase 2: Config-time SRP registration
- `From<&station::Config>` produces `Credential::Srp` instead of
  `Credential::Password`
- On startup, write sysop SRP credentials to profile store
- `authenticate()` function handles SRP verification
- Tests: config parse produces SRP credentials, round-trip

### Phase 3: AuthService
- Unified auth service wrapping profile store
- Replace direct `core::auth::verify_password()` calls
- Replace `apps::auth::authenticate()` calls
- Inject into transports via dependency injection

### Phase 4: SSH public key auth
- Add `AuthorizedKeys` parser (OpenSSH format)
- Wire `auth_publickey` in SSH server
- CLI command to manage authorized keys

### Phase 5: BBS password command
- `PASSWORD` command in BBS mode sets Argon2id hash + SRP verifier
- Regular users can set their own password
- Sysop can set any user's password

## Related issues

- **ubpq-u03**: Authentication architecture (this design)
- **ubpq-8xg**: Session-oriented drivers (blocks radio SRP)
- **ubpq-g9t.1**: Config isomorphism (per-service config types)
