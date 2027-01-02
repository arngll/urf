# userd: the station's users

The station knows its users in three ways.  An identity says how a user
proves who they are and what they may do: a password, a TOTP secret, SSH
keys, the roles they hold.  A profile is what a user has told the BBS
about themselves, such as their name, their home BBS and how they want
listings shown.  The White Pages say where the users of other stations
receive their mail, as learned from messages and from other BBSs.
`userd` keeps all three.  Every other program asks it, through the
client library `userd-client`.

This document says what `userd` keeps, what a program can ask of it, and
which secrets leave it.  It also says how the rest of the station uses
the answers: who is sysop, and who may transmit.  The sessions that
`userd` also knows about are described in [sessions](sessions.md).

## Why one program

Several programs log users in or read their profiles: `ubbnode` for the
node and the BBS, `telnet` and `ssh` for their callers, `webd` for the
web pages, and the programs that serve the mail protocols, FTP, the
relay port and finger.  Each of them could open the databases with the
SQLite library, which allows several processes to write one file.  Then
each of those programs would run with access to every user's password
hash and SRP verifier, and most of them read what strangers send.  Each
would also need to know where the files are and what their tables look
like.

With one owner, a program that serves strangers can ask whether a
password is right, but it cannot read the hash.  The cost is a call to
another process for each question.  The calls travel over a Unix-domain
socket, and a login spends far longer in the password hash than in the
call.

## What userd keeps

`userd` keeps two SQLite files in one directory.  The directory is
`userd.storage` in the station's configuration, or `station.storage` if
that is not set ([config](../../stationd/config.md)).  Each file records
the version of its schema.  `userd` does not start if either has another
version, or has tables and no version, and the commands that open
`identity.db` themselves, such as `userd add-sysop`, fail for the same
reason ([session-manager](../../stationd/design/session-manager.md)).

`identity.db` holds the identities, in three tables:

```sql
users (call PRIMARY KEY, password_hash, srp_salt, srp_verifier, ssh_keys, flags)
roles (call, role, PRIMARY KEY (call, role))
totp (call PRIMARY KEY, secret, last_step, wrong_codes, refused_until)
```

`users` holds a callsign's Argon2id hash, SRP-6a salt and verifier, SSH
authorized keys and flags.  A user whose flag says `KEY_ONLY` cannot log
in to the SSH server with a password.  A user who is `DISABLED` cannot
log in at all, and the station turns their calls away.  A row with a
hash has a password, and a row with a salt and verifier can answer SRP.
`roles` says what a callsign may do.  A callsign may hold either role or
both: `sysop` runs the station, and `traffic-handler` handles radiograms
([traffic-queue](../../messagesd/design/traffic-queue.md)).  A sysop
grants and revokes both on the web page about a user.
`totp` holds the secrets from which users' one-time passwords are
computed, described in "One-time passwords" below.  A user with a row
there has a TOTP secret, and `last_step` is absent until a code of the
user's has been accepted.  `wrong_codes` and `refused_until` limit how
fast codes can be guessed.

`profiles_node.db` holds the profiles and the White Pages, and one number
from which the sessions are numbered ([sessions](sessions.md), "When
userd restarts").  The profiles and the White Pages are in one file
because a user's change is written to both in one transaction, and what
is known of a callsign is read from both.  How a White Pages record is
updated and promoted is described in
[white-pages](white-pages.md).

A profile has the user's name, home BBS, location and postal code, which
are the octets the user gave ([octets](../../design/octets.md)), whether
they want terse prompts, how many lines make a page, when they first and
last connected, and how many times they have.  Which messages a user has
seen is not in it.  That is a fact about messages, and `messagesd` keeps
it ([sequences](../../messagesd/design/sequences.md)).

## Passwords

Argon2id is slow on purpose.  Its work factor says how slow: the memory
it fills, the passes it makes over that memory, and the lanes it splits
the memory into.  `userd` hashes a new password at the factor in
`station.password_hash`, which stationd includes in the settings it
gives `userd`, or at Argon2's own default (19456 KiB, 2 passes, 1 lane)
if that is not configured.  The factor is written into the hash, so
checking a password costs as much as hashing it did.  Tests hash at the
least factor Argon2 allows (8 KiB, 1 pass, 1 lane), because on a loaded
machine seconds of hashing could push a test past its deadline.

There is no station sysop password.  A sysop is a user who proves who
they are and holds the role, so the station has no secret of its own and
no password appears in the configuration.  The operator adds the first
sysop with `userd add-sysop CALL [CONFIG]`, usually before the first
start.  It reads the station's configuration to find the file, asks for
the password, and writes the password hash, the SRP salt and verifier,
and the role.  All of them are needed: a user with a password and no
verifier can log in over telnet, SSH and the web, but cannot become
sysop at the node with that password, because `PASSWORD` there checks a
password by SRP.  The command opens the file itself, because no `userd`
need be running yet.  If one is, it sees the new row, because SQLite
lets both write the file.

## One-time passwords

A sysop who calls over the air has to prove who they are where anyone
can listen.  SRP does that without revealing the password, but the
caller has to compute the answer to a challenge of several hundred hex
digits, which takes a program at the caller's end.  A sysop with a plain
terminal and a radio has no such program.  They may have a telephone with
an authenticator app, so the node can also be given a one-time password:
a code of six digits that the app shows, that the caller types, and that
is of no use to a listener once it has been accepted.

The codes are TOTP, as RFC 6238 defines it and authenticator apps
implement it.  The app and the station share a secret of 160 random
bits.  Time is counted in steps of 30 seconds since the start of 1970, and
the code for a step is computed from the secret and the number of the
step with HMAC-SHA-1.

The secret belongs to a user, so it is kept with the user's other
credentials in `identity.db` and not in the station's configuration.
The configuration is one file that every program of the station reads,
and it may be readable by every user of the machine.  Unlike a password,
the secret cannot be kept as a hash, because `userd` needs the secret
itself to compute a code.  Whoever can read `identity.db` can therefore
compute the codes of every user in it, and the file should be readable
by the station's own user alone.

The operator gives a user a secret with `userd set-totp CALL [CONFIG]`,
which finds and opens the file in the way `add-sysop` does.  It makes a
new secret, replaces the one the user had, if any, and prints the new
one: once in base32, to be typed into an authenticator, and once in the
`otpauth://totp/...` URI that authenticators take, usually from a QR code.
The URI names the station and the user, so that an app with several codes
shows which is which.  The secret is not shown again.  A user whose
telephone is lost is given a new secret in the same way, and the codes of
the old one stop working at once.  `userd remove-totp CALL [CONFIG]`
takes the secret away, and the user then proves themselves with the
password, if they have one.  Neither command changes the user's roles: a
secret says who a user is, and `add-sysop` says that they are sysop.

`userd` checks a code by its own clock.  It accepts the code of the
current step and of the step on either side of it, because the
telephone's clock may differ from the station's and the caller needs
time to type.  Clocks that differ by a few seconds do not matter, but a
station whose clock is minutes wrong refuses every code.

A code is accepted once.  `userd` keeps the last step it accepted for a
user beside the secret, and refuses the code of that step and of every
step before it.  A listener who hears an accepted code can therefore not
use it.  A code that the listener hears and the station does not is
still good until the end of the step after the one it belongs to.  A
user who has just proved themselves in one session waits for the app's
next code to do so in another.  The check and the new last step are one
transaction, so two sessions that offer the same code at the same moment
do not both succeed.  A new secret starts with no last step.

Three codes in a million are good at any moment, and over the air anyone
can call with the sysop's callsign, so `userd` makes guessing slow, as
RFC 4226 (section 7.3) asks.  It counts the wrong codes a user has given
since the last one that was accepted.  After the first it refuses every
code of that user for 30 seconds, after the second for a minute, and
after each further one for twice as long as before, up to an hour.  A
code that is used up counts as a wrong one.  A code given while codes are
refused is not looked at: if it is right it is neither accepted nor used
up, and if it is wrong it does not count and does not make the wait
longer.  The caller is answered as for a wrong code, so a guesser does
not learn whether the code was checked, and `userd` logs the attempt with
the time until which codes are refused.  An accepted code sets the count
back to zero, and so does a new secret.  The count and the time are kept
beside the secret and written in the same transaction as the last step,
so they hold for every session and are not lost when `userd` restarts.

The price is that somebody who keeps guessing keeps the sysop out as
well: they can stop the sysop from logging in with a code over the radio
for up to an hour at a time, for as long as they go on.  SSH, and the
password over telnet and the web, are not affected.  Nor is the operator
at the station's machine, who can start the count again with
`userd set-totp`, or go back to the password at the node with
`userd remove-totp`.

The check itself is a function of the secret, the time, the code and what
is kept of the user's codes, which is the last accepted step, the count
and the time until which codes are refused.  It says whether the code is
accepted and for which step, belongs to a step that is used up, is wrong,
or is refused for now.  The store around it reads the row and writes what
is to be kept after that outcome.  A user who is `DISABLED` is refused
whatever the code, and that attempt does not count.

## Failed logins

A connection gets ten tries at a login, as it does from 4.4BSD's
login(1).  The first three failures are answered at once.  The fourth is
answered after five seconds, the fifth after ten, and each one after that
five seconds later than the one before.  The tenth is answered at once,
and then the connection is closed.  A user who mistypes a password once or
twice notices nothing, and a program that guesses is slowed down and then
has to connect again.

The rule is `auth::FailedLogins` in the client library.  It counts the
failures and says what to do about each one, and it has no clock.  The
program that logs the caller in keeps one of these for the connection and
passes it to `userd_client::delay_refusal`, which waits for as long as the
rule says and reports whether to hang up after the refusal is sent.
`userd` has no part in this and keeps nothing about it, so the count is
gone when the connection closes.  A login that succeeds ends the count.

SMTP, POP3, IMAP, NNTP and FTP log a client in the same way, by callsign
and password, and `userd_client::PasswordLogin` does it for all of them.
The program makes one for the connection, and it holds the count.  It asks
`userd` about a callsign and a password and answers with a
`userd_client::Checked`.  The user is logged in, or the login was refused,
or `userd` did not answer.  When the user is logged in, the count starts
again from nothing, which matters to FTP, whose client may log in again on
the same connection.  A refusal has already been delayed when the
program gets it, and says whether to hang up.  It does not say whether the
password was wrong or the user is disabled, because these programs answer
both alike.  A name that is not a callsign never reaches `userd`, so the
program reports it to the same type as one more failure.  What is left to
each program is the reply that its protocol has for each answer.  `telnet`,
`ssh` and the node log callers in by other means as well, and `telnet` says
when a user is disabled, so they count and delay the failures themselves.

A login has failed when the program answers that it has, whether the
password was wrong, the user is disabled, or the name is not a callsign.
A question that `userd` does not answer is not a failed login ("When userd
does not answer", below).  This count is separate from the one that `userd`
keeps of a user's wrong one-time passwords, which holds for every
connection.

`telnet`, `ssh`, the mail protocols, FTP and the node's `PASSWORD` command
follow the rule.  How each of them closes the connection is described in
[handlers](../../stationd/design/handlers.md) and, for the node, under "Who
is sysop" below.  The relay port and ABTP hang up after the first failure,
so they have nothing to count.  `webd` does not limit failed logins.  An
HTTP request carries its own credentials, and a server may not assume that
two requests on one connection come from the same user (RFC 9110, 3.3).

## What a program can ask

`userd` offers its users on the same socket as its sessions, in three
services of the package `user.v1`.

### Accounts

`LogIn` takes a callsign and a password.  The answer is the callsign and
the roles it holds, or a refusal, which is that the password is wrong or
that the user is disabled.  A user who does not exist and a user who has
no password are both answered as a wrong password.  A disabled user is
told so whether or not the password was right.

`Challenge` and `Prove` are the two steps of an SRP-6a login, by which a
user proves a password without sending it.  `Challenge` answers with the
user's salt, the server's public ephemeral value and a token, or with
nothing if the user has no verifier.  `Prove` sends the token back with
the user's public ephemeral value and proof.  Its answer is the
server's own proof and the user's roles, or nothing if the proof was
wrong or the user is disabled.  The reply does not say which.  Between
the two, `userd` keeps the exchange under its token.  A token is used
once, and `userd` forgets it a minute after the challenge.

`CheckCode` takes a callsign and a one-time password.  Its answer is the
roles the user holds, or nothing if the code was not accepted: because
it is wrong or used up, because codes of the user are refused for now,
because the user has no TOTP secret, or because the user is disabled.
The reply does not say which.  No request sets a secret, removes one or
reads one back.  Only the operator does that, with the commands above.

`Describe` says whether a user has a password, whether they have a TOTP
secret, which roles the user holds and which flags are set.
`SetPassword` sets a password, or clears it if the new one is empty.
`SetFlags`, `Grant` and `Revoke` change the flags and the roles.
`SshKeys` and `SetSshKeys` read and replace the user's authorized keys,
one to a line, as OpenSSH writes them.

### Profiles

`Get` answers with a user's profile, if there is one.  `RecordLogin`
notes the time of a connection and counts it.  `List` and `Count` cover
every profile.

`Change` changes one user's profile.  The request gives any of the name,
the home BBS, the hierarchical address, the location, the postal code, the
page length and whether the user wants terse prompts, and `userd` leaves
the fields that are not given as they are.  A field given as empty is
cleared, which is not the same as a field left out.  If the user has no
profile, `userd` makes one.  No program reads a profile, edits it and
writes it back, so two sessions that change different fields at the same
time both keep their change.

`userd` also offers the change to the user's White Pages record as
something the user said, dated by `userd`'s own clock.  The record takes
it by the rules in [white-pages](white-pages.md).
What the user says replaces both copies of a field, a field given as
empty leaves the record's field alone, and a record that is newer than
the change refuses it and only counts the sighting.  The White Pages
have no page length and no terse prompts, so a change that gives nothing
else is not offered to them.  The profile and the record are written in one transaction.  If
the record cannot be read or written, the profile does not change
either, and the request fails.

A profile has a hierarchical address beside the home BBS.  The home BBS is
whatever the user calls it, and an Internet hostname such as
`KZ2X.AMPR.ORG` is a proper answer.  A hostname does not say where the BBS
is, though, and mail is routed by area, so a BBS that does not forward to
KZ2X itself has no route for it.  The user can give both:

```
HOMEBBS KZ2X.AMPR.ORG /HIER=KZ2X.#EMA.MA.USA.NOAM
HOMEBBS /HIER=KZ2X.#EMA.MA.USA.NOAM
```

The second leaves the home BBS as it is.  `HOMEBBS` alone shows both.  The
qualifier takes only a hierarchical address: a BBS's callsign, its areas, and
last a country or a continent that routing knows (`urf_mail::ha`).  Anything
else is refused, and the answer shows an example.  The home BBS is still any
one word.

A user whose home BBS is itself written as a hierarchical address need not
say it twice.  `HOMEBBS KZ2X.#EMA.MA.USA.NOAM` sets the home BBS to that, and
the hierarchical address as well.  `KZ2X.AMPR.ORG` is not taken for one,
because routing knows no area `ORG`.  Some Internet domains have the name of
a continent, so a hostname such as `KZ2X.EU` is taken for a hierarchical
address, which is also how a BBS would write it.  If both are given, the
qualifier is the one that is used.

A home BBS that is not a hierarchical address, given without the qualifier,
leaves the hierarchical address as it was.  A user who moves and says only
the new name therefore still has mail routed to the old address, until they
give the new one.  The answer to every `HOMEBBS` shows both, so that they
see it.  `HOMEBBS /HIER=` with nothing after the sign removes the
hierarchical address.  `HOMEBBS /HIER`, without the sign, changes nothing
and is answered with the command's usage.

Where mail is routed by a user's home, the hierarchical address is used if
the profile has one, and the home BBS if not.  The same address is the one
that a change offers to the user's White Pages record, so it is what a
broadcast says.  The White Pages record does not get a second address,
because the line that BBSs exchange has room for one and does not say which
kind it is.  `PROFILE`, `INFO`, finger and the web pages show both, and a
lookup by home BBS or by area finds a station by either.

The address is a column of its own in `profiles`, `hier`, which is empty if
the profile has none, and the schema's version is 2.  `userd` refuses a
database of another version, and starting with a new one would lose the
station's profiles and its White Pages.  An operator who has a database of
version 1 and wants to keep them stops `urf`, copies `profiles_node.db` as a
precaution, changes it with `sqlite3`, and starts the new programs:

```
ALTER TABLE profiles ADD COLUMN hier TEXT NOT NULL DEFAULT '';
PRAGMA user_version = 2;
```

Passwords are in another database, which needs no change.

`FindKnown` answers what the station knows of one callsign: the name, the
home BBS, the location and the postal code.  Each field comes from the
user's own profile if the profile has it, and otherwise from the White
Pages, and the answer says for each which of the two it was.  A field that
neither has is absent, and a callsign of which neither says anything has
no answer.  The answer also has the hierarchical address, if the profile
has one.  For example, if KZ2X has given a name and no home BBS, and the
White Pages have heard that KZ2X's home BBS is W1AW, the answer is the
name from the profile and W1AW from the White Pages.

`KnownBy` finds the stations whose home BBS or hierarchical address has a
given name or lies in a given area, and those in a given postal code.  It
searches the answers that `FindKnown` would give, so a station whose
profile names one home BBS is not found under another that the White Pages
have for it.  In the store, both requests select from the same query over
the two tables.

### WhitePages

`LookUp` answers with the record of a callsign.  `Update` offers `userd`
something learned about a callsign, with the authority it was learned
on and the time, and the answer says whether it was accepted.  `List`
and `Count` cover every record.  `Promote` makes what has been heard
for a month the record's first answer.  `ClearChanged` takes the records
that a broadcast said, as `List` gave them, and marks each one as
broadcast unless it has changed since it was read.

`userd` does not read or write White Pages messages.  A White Pages
message is mail, so the code that parses one and the code that composes
a broadcast are with the rest of the mail code, and use these requests.

### Requests that are refused

A request with a malformed field, such as a callsign that is not one, is
refused as an invalid argument with a text that names the field.  An
error in a store is an internal error with the store's own text.

`userd` does not decide who may ask.  A client is any program that can
open `userd`'s socket, and the directory of that socket is open to the
station's own user alone.  A program that lets a user change a password
or a role has already established that the user may.

## Which secrets leave

Password hashes, SRP verifiers, TOTP secrets and the server's half of an
SRP exchange never leave the running `userd`.  A TOTP secret is shown
once, to the operator whose command made it.  A password travels to
`userd` when a user logs in with it or sets it, because the hash can
only be checked or made there.  The salt and the public ephemeral value
in a challenge are not secret.  SRP sends them to anyone who asks to log
in.

The one secret that leaves is an SRP session key.  ABTP signs each
forwarding frame with a key that both stations derive from the SRP
exchange, and `ubbnode` is the program that reads and writes those
frames, so it needs the key.  `Prove` includes the key only when the
request asks for it, and only ABTP asks.

SSH public keys leave too, though they are not secret.  The SSH server
compares the key a caller presents with each of the user's keys, using
its SSH library's own parser.  The web page where a sysop edits a user
shows them.

## When userd does not answer

stationd holds the socket on which `userd` listens, so a request made
while `userd` restarts waits until the new one takes it.  The client
waits 30 seconds for a reply.  After that, or if there is nothing at the
socket, the request has failed.  The client reports a failed request as a
`userd_client::Error`.  The error holds either the call that got no reply or
got a status that is not success, or what was malformed in the reply.  Its
text begins with "userd:", so a log entry says which service failed.

A request that writes is different, because a request that got no reply may
still be waiting for `userd` or be in progress there, and the change may be
made after the client has given up.  If `userd` is killed or restarted, the
connection ends before the reply, and `userd` may have made the change
before it stopped.  To say in either case that the request failed could be
false.  It has certainly failed only if `userd` refused it, or if there was
no connection to send it on (`urf::calls::Error::outcome_is_unknown`).  The
client therefore reports what became of a change of a password, SSH keys,
flags, a role or a profile as a `userd_client::WriteError`, which is either
`Unanswered` or a failure that holds the `Error`.  `Unanswered` has the
words for the user: "userd did not answer; the change may still be made.
Check before trying again."  The BBS says so when `PASSWORD` or a command
that changes the profile goes unanswered, and so does the sysop's page about
a user ([webd](../../webd/design/webd.md)).

A program does not wait 30 seconds while a caller waits for it to find out
who they are.  It passes its question to `userd_client::unless_answered`,
which allows five seconds, writes one warning that names the caller and
the reason, and has the words to tell the caller
([session-manager](../../stationd/design/session-manager.md), 4.1.2).
stationd's router, `telnet` and `ssh` do so, and so do the mail protocols,
FTP, the relay port and `webd` when a client logs in.  `webd` also does so
for each request of a webmail session and for the sysop's page about a
user, and `ubbnode` when a session starts, for the node's `PASSWORD`
command and when a partner logs in with ABTP.  Every other request has the
30 seconds.

A login fails if `userd` cannot be asked, and the client library reports
that as an error and not as a refusal (`auth::Refused`), which only
`userd` can give.  Nothing is wrong with the user's password, and a user
who was told otherwise would try others or ask for a new one.  Each
program answers in the way its protocol has.  The sysop's web pages and
webmail answer 503.  The mail protocols and FTP send the reply for a
service that is not available and close the connection
([handlers](../../stationd/design/handlers.md)).  Telnet says that the
station cannot check who the caller is right now and to call again later,
and hangs up.  The node's `PASSWORD` command says the same, whether it was
the challenge or the check of the proof or code that did not come, and
the session goes on with the caller as unproved as before.  The log gives
the reason in every case.

SSH is the exception: it refuses the password, or the key, as it refuses
a wrong one.  SSH answers a proof only with success or failure.  A
disconnect that gives a reason can follow the answer but cannot take its
place, because the SSH library (russh) writes the answer before it sends
anything the server asks it to, and a client such as OpenSSH has shown
"Permission denied" by then.  A refusal that the user can try again a
moment later was judged better than a connection that closes without a
word.

Nobody gets in unproved because `userd` did not say whether they have to
prove anything.  Telnet asks once whether the callsign has a password or
is sysop, before it asks for the password, and turns the caller away if
there is no answer.  `ubbnode` asks whether a caller who has proved their
callsign is sysop, and starts the session without the sysop's rights if
there is no answer.  A program that asked for a user's account, a
profile, the flags, the keys or the White Pages gets the same
`userd_client::Error`.  The flags say who is barred, so a
caller who arrives while `userd` cannot answer is turned away.  The caller
is told that the station cannot check who they are right now, and to call
again later.

Everything but the SRP exchanges is in the files, so a `userd` that
restarts loses nothing else.  A user whose challenge was issued by the
old `userd` finds that their proof is refused, and has to ask to log in
again.  Keeping the exchanges in a file would have written the server's
secret ephemeral value to disk to save a user one retry.

## Who is sysop

A session is the sysop's when its caller has proved a callsign that
holds the `sysop` role.  How the callsign is proved depends on how the
caller arrived.

A telnet caller gives a callsign.  If that callsign is sysop or has a
password, the caller must give the password or an SRP-6a proof.  An SSH
caller authenticates by password or by a registered public key.  The
program that logged the caller in, `telnet` or `ssh`, starts `ubbnode`
for the session with the logged-in callsign as `URF_REMOTE_USER`, and
says in `URF_AUTHENTICATED` whether it was checked
([session-manager](../../stationd/design/session-manager.md), section
4.6).  `ubbnode` makes the session sysop when the caller proved the
callsign and it holds the role.  A caller whose callsign `userd` does
not know is admitted under the name they typed, but has proved nothing
and gains no rights.

Webmail, FTP and the mail protocols (IMAP, POP3, SMTP and NNTP) log a
user in by password, because the standard commands leave no place for
SRP.  The web pages for the sysop use HTTP Basic authentication.  The
user name is the callsign, and an empty one means the station's.  Only a
user who holds the role is shown those pages.

At the node, `PASSWORD` has the caller prove the callsign they connected
as, by SRP-6a or with a one-time password.  Neither tells a listener on
the air the password or the TOTP secret.  The node never asks for the
password itself, because anyone listening would hear it.  Nor can it ask
for characters of the password by position, because only a hash is
stored.

What the node asks for depends on what the user has.  A user who has a
TOTP secret is asked for a code, and the node does not offer them SRP as
well, even if they have a password.  An operator who gives a user a
secret thus decides what that user must have in hand at the node, and a
password that someone has learned or guessed does not get around it.  The
password still logs the user in everywhere else, and a forwarding partner
that logs in with ABTP still proves it by SRP.  A user who has a password
and no secret is given an SRP challenge.  One who has neither is told so.

The node asks for a code with the line `TOTP`, and takes the next line as
the six digits.  It answers `TOTP OK` or `TOTP FAIL`, as it answers an SRP
proof with `SRP OK` or `SRP FAIL`, and then `Ok` to a caller who is sysop:

```
N7LEM > PASSWORD
TOTP
921300
TOTP OK
Ok
```

A line that is not six digits fails like a wrong code, but the node does
not send it to `userd`, so `userd` does not count it as one.  After either,
the caller can give `PASSWORD` again.  The session counts both as failed
logins, and so it counts a wrong proof.  After the tenth the node answers
`TOTP FAIL` or `SRP FAIL`, says goodbye and ends the session, as `BYE`
does.  Once a code or a proof is accepted, it makes no difference which
of the two it was.  The session then has the roles that the callsign
holds.  If `sysop` is one of them, the session becomes the sysop's and
the sysop definitions are pushed onto the command stack.  If the
callsign holds no role, the session has proved its callsign and nothing
more.

The BBS makes no exception.  LinBPQ's BBS takes a callsign flagged as
sysop to be the sysop however it arrived, and over radio a callsign is
whatever the caller's frames say.  Here a session that has proved
nothing is a user's in the BBS, whichever callsign it has.  A sysop who
calls over the air gives `PASSWORD` at the node first and then enters
the BBS.

## Who may transmit

A session that reached the station over the Internet and proved nothing
may not put frames on the air.  If it could, the station would be an
open relay onto the operator's license, under whatever callsign the
caller typed.  `CONNECT` therefore refuses it.

There are three exceptions.  A caller who proved the callsign may
transmit, because that is what the license asks.  A station that arrived
over the air may transmit whether or not it proved anything, because it
is transmitting already and gains nothing from the hop through this
node.  And the telnet listener may be configured to allow it:
`services.telnet.transmit` is `anyone`, `local` or `proved`.  The default
is `local`, which allows it on the loopback listener that an operator runs
for their own machine.  SSH has no such setting, because a caller over SSH
has always logged in.

The relay port places a call for a client that logs in to the PAT gateway
([config](../../stationd/config.md), `services.relay`).  It checks the
password of every caller and has no setting that turns the check off, so
each call it places is for a caller who proved the callsign the call is
made from.

For an interactive session the decision is made once, by the program
that starts the session's program, and is kept with the caller as
`Caller::may_transmit`.  stationd tells `telnet` what the listener allows
a caller who has proved nothing
([handlers](../../stationd/design/handlers.md)).  The session's program is
told in the environment, as `URF_MAY_TRANSMIT`.  `ubbnode`
places the calls its user asks for, so it enforces the decision, in
`ubbnode/src/calls.rs`.  `ubbnode` is also told whether the caller
proved the callsign, and keeps what the session has proved since as
`session::Proven`, which decides sysop rights, who may send mail to the
Internet and who is taken for a forwarding partner, but not transmission.

## Who may send mail to the Internet

Mail to an Internet address leaves through the operator's account with an
Internet mail provider, and the provider holds the operator to account
for it.  If any caller could send it, anybody who can reach the telnet
port could send spam under a callsign they typed.  A caller from the
Internet may therefore send to an Internet address only after proving who
they are in the same session, with a password, an SSH key, a one-time
password or SRP.  A caller over the air may send to one without proving
anything, for the reason given above for transmission.  Mail at the BBS
name that the gateway carries (`isp.remote_email`) goes to the Internet too
([email-address](../../mail/design/email-address.md)), so the same rule
holds for it.  Anybody may send to a station or to a bulletin category at any
other BBS.

`urf_mail::Caller` says which of the three a caller is, and
`Caller::is_believed` says whether the station takes the caller's word for
the callsign.  `messagesd` applies the rule, because only routing knows which
mail goes to the Internet.  Every request that proposes, submits or delivers a
message says who the caller is, and `Routes::admits` refuses it when the
caller is not believed and routing would give the message to the gateway.
The answer can change after the message is stored: its addressee moves to a
BBS that the gateway carries, or the sysop configures a gateway and routes the
mail again.  The store therefore keeps with each message whether its caller
was believed, and routing never gives one whose caller was not to the gateway.
Such a message stays at this station, where its addressee can read it, and its
sender is told if it expires unread.  The log says so.
Routing looks up the addressee's home BBS where the address names none
([mail-routing](../../messagesd/design/mail-routing.md)), so mail to somebody
whose home BBS the gateway carries is held to the rule too, however the caller
sends it.  If `userd` does not answer when the home BBS is needed, a caller
who has proved nothing cannot send the message then: a proposal is deferred,
and a message is refused with that reason.

The BBS asks `messagesd` with `Address` as soon as the address is known,
before it takes the body, and gives the caller the reason if the answer is no.
Nothing is stored.  A file that the caller sends to their own area with `DDU`
is held to the rule as a message is.

In `ubbnode` the answer can change during a session, because a telnet
caller who proves the callsign with `PASSWORD` at the node may send to the
Internet from then on.  SMTP and the web's mail form take messages only
from a caller who has logged in, so every message of theirs is from a caller
who has proved the callsign.  A news article cannot be addressed to the
Internet at all.

A forwarding partner is not held to this rule.  What a partner forwards
was entered at another station, and it is routed whatever its address.  A
user's own program that speaks the FBB protocol is held to it as the user
is.  The program is not offered B2, and the other forms of the protocol
cannot name an Internet address, but a proposal can name the BBS that the
gateway carries, or a user whose home BBS that is.  `messagesd` refuses such a
proposal with `-`, as it does one that a filter refuses.

Because a partner may do more than a user, a caller is taken for one only
if the caller is believed.  Anybody can type a partner's callsign at the
telnet prompt, and if the callsign has no password here they are admitted
under it.  The BBS serves such a caller as it serves anyone who is no
partner: they are offered what any user's program is offered, and the mail
that waits for the partner is neither sent to them nor marked as sent.
The BBS decides this once, when the session enters it.  It asks
`messagesd` for the offer it makes to the caller, and uses it only if
`Caller::is_believed`.  The welcome, the prompt and the forwarding session
all use the answer, so a session that was not greeted as a partner's cannot
be sent the partner's mail.  How the BBS reads a send line depends on it too, so
only a partner can send a message in another station's name.  A caller from the Internet who proves the callsign
with `PASSWORD` at the node must therefore do so before entering the BBS.

The relay port takes a caller for a partner by callsign alone, because
nobody gets past its login without the password.  ABTP is answered only
over the air, and the partner proves its callsign besides, before anything
is transferred.

## The client

`userd_client::Client` holds three handles, one for each service:
`AuthService`, `profile::Handle` and `wp::Handle`.  Their methods take
and return the types the rest of the station uses, and a reply is parsed
before a caller sees it.  The types of a profile are beside its handle in
`userd_client::profile`, and those of a White Pages record beside its
handle in `userd_client::wp`.  The calls themselves are made on the
runtime of the program that uses the client, through `urf::calls`, which
`messagesd-client` uses too.  Both clients read and write times, counts
and callsigns with the functions of `urf::time` and `urf::packet::wire`.

The methods of all three handles are asynchronous.  The programs that
call them serve others at the same time, so a caller that waits for
`userd` must not hold a thread of its runtime.
