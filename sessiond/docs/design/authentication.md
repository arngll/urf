# Authentication Architecture

This document describes the authentication architecture for usrv,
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

SMTP parses the AUTH LOGIN name into a `station::Callsign` before
requesting credential verification. An invalid callsign or empty password
receives `535 Authentication failed`. A parsed callsign and nonempty password
reach credential verification as `VerifyAuth { operator, password }`.

## The identity database

Credentials are not profile data, and they are not a service either
(owner, 2026-09-16): the authentication data is a database,
`identity.db` beside the other SQLite files under `station.storage`,
and every program that needs it opens it with the SQLite library and
changes it in transactions.  Two tables:

```sql
users (call PRIMARY KEY, password_hash, srp_salt, srp_verifier, ssh_keys, flags)
roles (call, role, PRIMARY KEY (call, role))
```

`users` holds a callsign's Argon2id hash, SRP-6a salt and verifier,
SSH authorized keys and flags (`KEY_ONLY`, `DISABLED`); a row has a
password when its hash is there, and answers SRP when its salt and
verifier are.  `roles` says what a callsign may do; `sysop` is a
role, and the only one so far.  A callsign is granted it by a row,
`("KZ2X", "sysop")`, which the mail admin's checkbox writes.

Argon2id is slow on purpose, and how slow is its work factor: the
memory it fills, the passes it makes over it, and the lanes it splits
it into.  noded hashes a new password — the BBS's `PASSWORD`, the mail
admin's user form, `--add-sysop` — at the factor `station.password_hash`
names, or Argon2's own default (19456 KiB, 2 passes, 1 lane) when it
names none.  The factor is written into the hash, so checking a
password costs what hashing it did, in whichever program checks it;
usrv and ttylinkd only check, and name no factor.  Tests hash at the
least factor Argon2 allows (8 KiB, 1 pass, 1 lane), so a test waits on
the event it names and not on seconds of hashing that a loaded machine
stretches past its deadline (usrv-6so.189.23).

There is no station sysop password.  A sysop is a user who proves
themselves and holds the role; nothing about being one is a secret the
station keeps, and no password appears in the configuration.  The
first sysop is a row an operator adds before the first start, which
`noded --add-sysop <callsign>` does.  It writes the whole row — the
password hash, the SRP salt and verifier, and the role — through the
same code a sysop's own `PASSWORD` uses.  A row with a password and
no verifier logs in over telnet, SSH and the web but cannot prove
itself at the node, because `PASSWORD` there proves by SRP; the
shell script this replaced wrote exactly that row, and a station set
up with it could not reach the sysop commands at all (usrv-pvl).

The application's profile store keeps the BPQ user record and nothing
a login needs.

## The identity interface

`identity::Local` is the one question set, answered over the
database; there is no trait, because nothing else answers it:

```rust
impl Local {
    async fn verify(&self, call, password) -> Verified;  // Authenticated { sysop } | Failed | Disabled
    async fn is_sysop(&self, call) -> bool;               // the sysop role
    async fn has_password(&self, call) -> bool;           // a hash or a verifier is there
    async fn set_password(&self, call, password);          // empty clears
    async fn srp_challenge(&self, call) -> Option<Challenge { salt, b_pub, token }>;
    async fn srp_prove(&self, token, a_pub, m1) -> Option<Proven { server_proof, session_key }>;
    async fn ssh_keys / set_ssh_keys / flags / set_flags;
    async fn roles(&self, call) -> Vec<Role>; async fn grant / revoke(&self, call, Role);
}
```

An SRP exchange is held between challenge and proof for a minute,
named by a token, so a transport never handles the verifier; the
session key comes back to the caller that needs it (ABTP).  A
`Local` is what every unit test runs on, over an in-memory database,
with a seeded RNG and tokio's paused clock where a test needs them.

## Who is sysop

One answer: `is_sysop(call)` is whether the callsign holds the
`sysop` role.  Every transport asks the same question:

- **Telnet and SSH, in usrv:** a telnet caller gives a callsign, and
  a callsign that is sysop or has credentials must give a password
  or an SRP-6a proof; an SSH caller authenticates by password or a
  registered public key.  The logged-in callsign reaches noded as a
  circuit's user, and whether it was checked reaches it as the
  circuit's `authenticated` (see
  [session-interface.md](session-interface.md)); noded makes the
  session sysop when the caller proved the callsign and it holds the
  role.  A callsign the identity database does not know is admitted
  under the name it typed and proved nothing, so it gets nothing.
- **Webmail and mail protocols, in noded:** `verify` says
  `Authenticated { sysop }`.
- **HTTP Basic (webconfig, editor, terminal, mail admin):** the user
  name is the callsign (empty means the station's); the name and
  password go to `verify`, and only `Authenticated { sysop: true }`
  opens the page.
- **Node `PASSWORD`:** the caller proves the callsign they connected
  as by SRP-6a, which sends nothing a listener on the air can use; a
  password is never asked for here, because a hash cannot answer a
  challenge by position and a secret typed over radio is given away.
  A proof makes the session sysop, and pushes the sysop definitions
  onto the command stack, when that callsign holds the role.
- **BBS:** the session's `sysop` (set from the role for a telnet or
  SSH login, or by `PASSWORD`), or `is_sysop` for a callsign holding
  the role reaching the BBS over radio without a password, as
  LinBPQ's BBS sysop flag works.

## Who may transmit

A session that reached the station over the internet and proved
nothing does not get to put frames on the air: it would be an open
relay onto the operator's license, under whatever callsign the caller
typed.  `CONNECT` refuses it.

Three things lift the refusal.  A caller who proved the callsign may
transmit, having done what the license asks.  A station that arrived
over the air may, whatever it proved: it is transmitting already, and
the hop through this node gains it nothing.  And a listener may say
so — `services.telnet.transmit` and `services.ssh.transmit` take
`anyone`, `local` or `proved`, and default to `local`, which is the
loopback listener an operator runs for their own machine.

The decision is made once, when the session is routed, and kept on it
as `session::Proven`; commands read the session rather than working
it out again from the protocol.

`apps::auth::AuthService` is the application's view of this: the
prompts and connect text, the `srp_enable_bbs` policy, and the
identity behind them, with a store error logged and treated as a
refusal.

## Related issues

- **usrv-h6i.5**: the identity split, as first built and as ruled
- **usrv-1dn**: sysop authorization unified
