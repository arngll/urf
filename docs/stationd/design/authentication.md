# Authentication Architecture

This document describes how urf establishes who a caller is, and what
that allows the caller to do.

## History

Authentication was once split across two subsystems that did not
talk to each other.  A single sysop account with a plaintext password
from the config file served Telnet, SSH, FTP and the HTTP admin
routes; Argon2id hashes in the profile store served IMAP, POP3, SMTP,
NNTP and webmail.  A callsign authenticated by the config had no
profile entry, a callsign with a stored password could not log into
SSH, and SRP-6a reached Telnet alone.  The identity database below
replaced both (usrv-h6i.5, usrv-1dn).

## Design principles

Authentication has two independent, composable axes:

1. **Credential types**: what proves identity
   - SRP-6a verifier (salt + verifier, never plaintext stored at rest)
   - SSH public key (Ed25519, ECDSA)
   - Future: certificates, HMAC challenge-response for radio

2. **Transports**: how the auth exchange travels
   - SSH: native pubkey auth + password-channel SRP
   - Telnet: SRP challenge-response
   - HTTP/WebSocket: session cookie backed by SRP or password login
   - IMAP/POP3/SMTP/NNTP: password-based (the standard protocol commands
     leave no place for SRP)
   - BBS (radio): SRP challenge-response over the link
   - FTP: password-based (protocol limitation)

Each transport consults the **credential store** for the credential
types it supports.  The store is the single source of truth.

SMTP parses the AUTH LOGIN name into a `station::Callsign` before it
asks for the credentials to be verified.  If the callsign is invalid or
the password is empty, the client receives `535 Authentication failed`.
Otherwise the two are verified as `VerifyAuth { operator, password }`.

## The identity database

Credentials are not profile data, and they are not a service either.
They are in a database of their own, `identity.db`, beside the other
SQLite files under `station.storage`.  Every program that needs it opens
it with the SQLite library and changes it in transactions.  It has two
tables:

```sql
users (call PRIMARY KEY, password_hash, srp_salt, srp_verifier, ssh_keys, flags)
roles (call, role, PRIMARY KEY (call, role))
```

`users` holds a callsign's Argon2id hash, SRP-6a salt and verifier, SSH
authorized keys and flags (`KEY_ONLY`, `DISABLED`).  A row with a hash
has a password, and a row with a salt and verifier can answer SRP.
`roles` says what a callsign may do.  The only role so far is `sysop`.
A row such as `("KZ2X", "sysop")`, which the mail admin's checkbox
writes, grants it to a callsign.

Argon2id is slow on purpose.  How slow is set by its work factor: the
memory it fills, the passes it makes over that memory, and the lanes it
splits it into.  A new password can be set by the BBS's `PASSWORD` and
`ubbnode --add-sysop` in ubbnode, or by the mail admin's user form in
stationd.  It is hashed at the factor that `station.password_hash`
names, or at Argon2's own default (19456 KiB, 2 passes, 1 lane) if it
names none.  The factor is written into the hash, so checking a password
costs the same as hashing it did, in whichever program checks it.  Tests
hash at the least factor Argon2 allows (8 KiB, 1 pass, 1 lane), because
on a loaded machine seconds of hashing could push a test past its
deadline.

There is no station sysop password.  A sysop is a user who proves who
they are and holds the role, so the station has no secret to keep and no
password appears in the configuration.  The operator adds the first
sysop before the first start with `ubbnode --add-sysop <callsign>`.  It
writes the password hash, the SRP salt and verifier, and the role
through the same code that a sysop's own `PASSWORD` uses.  All of them
are needed: a user with a password and no verifier can log in over
telnet, SSH and the web, but cannot become sysop at the node, because
`PASSWORD` there proves by SRP.

The application's profile store keeps the BPQ user record and nothing
that a login needs.

## The identity interface

`identity::Local` is the one interface to the database.  It is not a
trait, because there is no other implementation:

```rust
impl Local {
    async fn verify(&self, operator, password) -> Result<Verified, Error>;  // Authenticated { sysop } | Failed | Disabled
    fn is_sysop(&self, operator) -> Result<bool, Error>;                   // the sysop role
    fn has_password(&self, operator) -> Result<bool, Error>;               // a hash or a verifier is there
    async fn set_password(&self, params, operator, password) -> Result<(), Error>;  // empty clears
    fn srp_challenge(&self, operator) -> Result<Option<Challenge { salt, b_pub, token }>, Error>;
    fn srp_prove(&self, token, a_pub, m1) -> Option<Proven { server_proof, session_key }>;
    fn ssh_keys / set_ssh_keys / flags / set_flags;
    fn grant / revoke(&self, operator, Role) -> Result<(), Error>;
}
```

Between challenge and proof, `Local` holds the SRP exchange for a minute
under a token, so a transport never handles the verifier.  The session
key is returned to the caller, because ABTP needs it.  Every unit test
runs on a `Local` over an in-memory database, with a seeded RNG and
tokio's paused clock where it needs them.

## Who is sysop

`is_sysop(call)` says whether the callsign holds the `sysop` role, and
every transport uses it:

- **Telnet and SSH, in stationd:** a telnet caller gives a callsign.  If
  that callsign is sysop or has credentials, the caller must give a
  password or an SRP-6a proof.  An SSH caller authenticates by password
  or a registered public key.  stationd spawns ubbnode for the session
  with the logged-in callsign as `URF_REMOTE_USER` and whether it was
  checked as `URF_AUTHENTICATED`
  ([session-manager.md](session-manager.md) 4.6).  ubbnode makes the
  session sysop when the caller proved the callsign and it holds the
  role.  A caller whose callsign is not in the identity database is
  admitted under the name they typed, but has proved nothing and gains
  no rights.
- **Webmail and mail protocols, in stationd:** `verify` returns
  `Authenticated { sysop }`.
- **HTTP Basic (webconfig, editor, terminal, mail admin):** the user
  name is the callsign (empty means the station's).  The name and
  password go to `verify`, and only `Authenticated { sysop: true }`
  opens the page.
- **Node `PASSWORD`:** the caller proves the callsign they connected as
  by SRP-6a, which sends nothing that a listener on the air can use.
  The node never asks for the password itself, because a hash cannot
  answer a challenge by position, and a secret typed over radio is given
  away.  If the callsign holds the role, the proof makes the session
  sysop and pushes the sysop definitions onto the command stack.
- **BBS:** a session is the sysop's if its `sysop` is set, from the role
  for a telnet or SSH login or by `PASSWORD`.  It is also the sysop's if
  `is_sysop` holds for a callsign that reaches the BBS over radio
  without a password, which is how LinBPQ's BBS sysop flag works.

## Who may transmit

A session that reached the station over the Internet and proved nothing
may not put frames on the air.  If it could, the station would be an
open relay onto the operator's license, under whatever callsign the
caller typed.  `CONNECT` therefore refuses it.

There are three exceptions.  A caller who proved the callsign may
transmit, having done what the license asks.  A station that arrived
over the air may transmit whatever it proved, because it is transmitting
already and gains nothing from the hop through this node.  And a
listener may be configured to allow it: `services.telnet.transmit` and
`services.ssh.transmit` take `anyone`, `local` or `proved`.  The default
is `local`, which allows it on the loopback listener that an operator
runs for their own machine.

The decision is made once, when the session is routed, and kept on it as
`session::Proven`.  Commands read it from the session and do not work it
out again from the protocol.

`urf::auth::AuthService` is the application's view of this: the prompts
and connect text, the `services.bbs.srp` policy, and the identity behind
them.  It logs a store error and treats it as a refusal.
