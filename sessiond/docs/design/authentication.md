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

2. **Transports** — how the auth exchange travels
   - SSH: native pubkey auth + password-channel SRP
   - Telnet: SRP challenge-response (already implemented)
   - HTTP/WebSocket: session cookie backed by SRP or password login
   - IMAP/POP3/SMTP/NNTP: password-based (SRP not applicable — standard
     protocol commands)
   - BBS (radio): SRP challenge-response over the link
   - FTP: password-based (protocol limitation)

Each transport consults the **credential store** for whatever credential
types it supports.  The store is the single source of truth.

## Identity lives in the session daemon

Credentials are not profile data.  The daemon (`usrv`) owns an
identity store of its own, `identity.db` beside its other storage,
one record per callsign: an Argon2id password hash, an SRP-6a salt
and verifier, SSH authorized keys, and flags.  The application's
profile store keeps the BPQ user record and nothing a login needs.
The sysop password is the daemon's configuration (`usrv.kdl`,
`station.sysop_password` or `sysop_password_file`); `noded` refuses
it.  The daemon keeps the sysop plaintext in memory because the
node's `PASSWORD` challenge asks for characters at positions; users'
passwords exist only as hashes and verifiers, and only in the daemon
(DECIDED 2026-09-16: `password_hash` is daemon-side only; every mail
protocol login is a daemon call).

```rust
pub struct Record {
    pub password_hash: String,
    pub srp_salt: Vec<u8>,
    pub srp_verifier: Vec<u8>,
    pub ssh_keys: String,
    pub flags: Flags,   // HAS_PASSWORD, HAS_SRP, KEY_ONLY, DISABLED, SYSOP
}
```

## The identity interface

`identity::Identity` is the one question set, served by the daemon
over a Unix domain socket (`daemon { address unix "…" }` in both
configs) as the `usrv.identity.v1` gRPC service, `proto/identity.proto`:

```rust
trait Identity {
    async fn verify(&self, call, password) -> Verified;  // Authenticated { sysop } | Failed | Disabled
    async fn is_sysop(&self, call) -> bool;
    async fn set_password(&self, call, password);          // empty clears
    async fn srp_challenge(&self, call) -> Option<Challenge { salt, b_pub, token }>;
    async fn srp_prove(&self, token, a_pub, m1) -> Option<Proven { server_proof, session_key }>;
    async fn ssh_keys / set_ssh_keys / flags / set_flags;
    async fn sysop_challenge(&self) -> Option<Positions>;
    async fn sysop_answer(&self, positions, response) -> bool;
}
```

Three implementations: `Local` answers from the store and the
configured sysop password (the daemon's own, and every unit test's);
`Remote` is the client `noded` runs on; `Absent` is what a node with
no `daemon` section runs on, and nobody authenticates there.  An SRP
exchange is held in the daemon between challenge and proof for a
minute, named by a token; the verifier never leaves the daemon, and
the session key comes back to the caller that needs it (ABTP).

## Who is sysop

One answer: `is_sysop(call)` is true for the station callsign when a
sysop password is configured, and for any callsign whose identity
record has the `SYSOP` flag (the mail admin's checkbox sets it).
Every transport asks the same question:

- **Telnet, SSH, webmail, mail protocols:** `verify` says
  `Authenticated { sysop }`; a known user (sysop, or one with
  credentials) is asked for a password, anyone else is admitted as
  themselves.
- **HTTP Basic (webconfig, editor, terminal, mail admin):** the user
  name is the callsign (empty means the station's); the
  name and password go to `verify`, and only
  `Authenticated { sysop: true }` opens the page.
- **Node `PASSWORD`:** the daemon names five positions of the sysop
  password; the answer's checksum is checked by the daemon; success
  sets the session's `sysop` and pushes the sysop definitions onto
  the command stack.
- **BBS:** the session's `sysop` (set at login or by `PASSWORD`),
  or `is_sysop` for a flagged callsign reaching the BBS over radio
  without a password, as LinBPQ's BBS sysop flag works.

`apps::auth::AuthService` is the application's view of this: the
prompts and connect text, the `srp_enable_bbs` policy, and the
identity behind them, with a daemon that does not answer logged and
treated as a refusal.

## Related issues

- **usrv-h6i.5**: the identity split (phase 3 of the session daemon)
- **usrv-1dn**: sysop authorization unified
