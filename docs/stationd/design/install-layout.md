# Where an installed station's files go

Status: a draft for the owner to edit.  Nothing in it is built yet
except where it says "today".  It follows two decisions of 28 December,
made while the first station was being installed: the programs are split
among `sbin`, `bin` and `libexec`, and the station's state is in
systemd's state directory.  On 29 December the owner gave the split
again, as the table below has it, and put a `spawn` service's own
program with the helpers.

## The problem

Until now a station ran from a build tree or from a trial directory in
which everything was in one place and everything was writable.  The
first real installation showed what that had hidden.  Every program is
found in the directory of the program that starts it, so all 23 had to
be copied into one directory, and since that directory holds servers
named `ssh`, `telnet` and `ftp` it cannot be in `PATH`, which leaves
`stationd`, `packetctl` and `call` out of `PATH` too.  And some programs
wrote beside the configuration file, which the daemon's user cannot do
when root owns `/etc`.

An installed station has four kinds of file, and each has a place that
Unix and systemd already give it.  This document says which file goes
where, and how a program finds another program once they are no longer
in one directory.

## The four places

The **configuration** is read and never written.  It is the station's
file and the file of each program that has one (`packetd.kdl`,
`axinetd.kdl`, `timberwolf.kdl`, `aprsd.kdl`), with whatever else the
operator keeps beside them, such as the `HTML` directory webd serves.
stationd is given the path of the
station's file, and that file names the others.  Root owns the
directory and the daemon's user needs only to read it.

The **state** is what the station keeps between runs: the users, the
mail, the forwarding history and the logs.  station.kdl's `storage` key
names its directory.  Under systemd the unit says `StateDirectory=`,
and systemd makes the directory, gives it to the unit's user at each
start, and leaves it alone when the station stops and when the machine
restarts.  `storage` then names the same directory, `/var/lib/NAME`.

The **runtime** files are the sockets, and the lock that keeps a second
stationd from starting.  station.kdl's `sockets` key names the directory
of the station's own sockets and is required; each of the other programs
is told its socket in its own file.  Under systemd the unit says
`RuntimeDirectory=`, and systemd makes the directories at each start
and removes them at each stop, so that a socket never outlives the
program that answered on it.

The **programs** are the subject of the rest of this document.

Nothing is written anywhere else.  In particular nothing is written
beside the configuration file (urf-knn.68.566).

## Which program goes where

A program that keeps running, and that the operator or stationd starts
once, is a daemon and goes in `sbin`.  A program a person runs at a
shell goes in `bin`.  A program that another program starts for one
connection, one session or one call is of no use to a person at a
shell, and several of them have the names of well-known commands; these
go in `libexec/urf`, which is never in `PATH`.

| Directory | Programs |
|---|---|
| `sbin` | `stationd`, `packetd`, `timberwolf`, `axinetd`, `userd`, `messagesd`, `chatd`, `webd`, and where a station runs them `aprsd`, `ipgated`, `lsockemud`, `kissemud`, `ether` |
| `bin` | `call`, `packetctl` |
| `libexec/urf` | `telnet`, `ssh`, `sftp`, `finger`, `smtp`, `pop3`, `imap`, `nntp`, `ftp`, `relay`, `term`, `ubbnode`, `rfmsgsfwd`, and the program of a `spawn` service |

`userd` is in `sbin` although the operator also runs it by hand
(`userd add-sysop`), because it is the daemon and the command is
administration.  `ether` is a modem with no radio in it, for trying a
station without hardware, and goes where a modem goes.

A `spawn` service runs a program of the operator's own for each call,
as KZ2X's `pad` script starts the PAD.  It is started for a call like
the others in `libexec/urf` and is installed there with them.  The
service's `command` line gives its path, so nothing has to find it.

## How a program is found today

`stationd_session::programs::directory()` returns the directory of the
program that is running, and every program that starts another joins a
name to it:

- stationd starts `userd`, `messagesd`, `chatd`, `webd` and `lsockemud`;
  the modem, `axinetd` and packetd, whose command lines are in
  station.kdl's `programs` section and may give a path of their own;
  the program of each Internet listener, named for its protocol;
  and `ubbnode` and `term` for calls over the air.
- webd starts `ubbnode` for the terminal in a browser.
- messagesd starts `rfmsgsfwd` for each call to a forwarding partner.
- `telnet` and `ssh` start `ubbnode`, and `ssh` starts `sftp`.

Linux gives a program its real path even when it was started through a
symbolic link, so a link in `sbin` to a `stationd` in `libexec/urf`
already works: stationd finds the others beside the real file.  That
was tested.  It is a way to put `stationd` in `PATH` without changing
anything, but it is not the split that was asked for, since the daemons
would still be in `libexec`.

## How a program is found after the split

Two rules cover every case in the list above.

A daemon is found beside the daemon that starts it.  stationd is in
`sbin` and so are the services it starts and the three programs of the
`programs` section, so this is today's rule and nothing changes.  A
`programs` line may still give an absolute path, which is how a station
runs a modem or a packetd that is installed elsewhere.

A program that is started for a connection, a session or a call is
found in the station's helper directory.  station.kdl names it, in its
`station` block:

```kdl
libexec "/usr/local/libexec/urf"
```

When the key is absent the helper directory is the directory of the
program that is running, as it is today.  A build tree, a test and a
station whose programs are all in one directory therefore need no key,
and an installed station needs one line.

Three programs in `sbin` start a helper, and each learns the directory
the way it learns everything else.  stationd reads station.kdl.  webd
reads it too, since stationd gives it the file's path.  messagesd does
not read station.kdl; stationd gives it a stanza, and the stanza gains
the directory.  `telnet` and `ssh` are themselves in the helper
directory, and they also read station.kdl, so they use the key as well
and there is one rule, not one for programs in `sbin` and another for
programs in `libexec`.

`stationd --check` prints the path of every program the station would
start and refuses the station when one is missing or cannot be
executed.  Today it prints the command lines of the `programs` section
and checks nothing, so a station with a program in the wrong place
passes its check and fails when the first caller arrives.

### What was considered and not chosen

A path fixed when the programs are compiled, as `--libexecdir` is for a
C package, needs no key, but a build would then work in only one
place, and every test would need a way around it.

A rule by the directory's name, by which a program that finds itself in
a directory called `sbin` looks in `../libexec/urf`, also needs no key.
It is a special case that nothing in the configuration shows, and the
first installation that names its directories otherwise breaks it.

An environment variable in the unit is configuration that
`stationd --check` cannot see.

## What changes

`programs::directory()` stays as the answer for daemons and as the
default for helpers.  The configuration gains the key and a single
function that answers "where are the station's helpers" from the key or
the default, and stationd's listeners, its `ubbnode` and `term`, webd's
`ubbnode`, messagesd's `rfmsgsfwd` and the session library's `ubbnode`
and `sftp` ask it.  messagesd's stanza gains the directory.
`stationd --check` gains the paths and the refusal.

The documents that say a program "must be beside stationd's own"
(`docs/stationd/config.md`, `handlers.md`, `supervision.md`,
`session-manager.md`) say instead which of the two rules finds it.  The
repository's README installs into the three directories, and the
example station's unit runs `/usr/local/sbin/stationd`.

The tests: a station whose helpers are in another directory answers a
Telnet connection, a call over the air and a forwarding call; a station
with no key finds them beside its own program, as every existing test
already shows; `--check` refuses a station whose helper is missing and
names the path it looked at.

## For the owner to settle

1. The key's name and place.  `libexec` in the `station` block is the
   proposal.  `programs` is taken by the section of command lines.
2. Whether the key is required, as `sockets` now is.  The proposal is
   that it is not: its absence writes nothing and breaks nothing, and a
   required key would have every test station say where its own build
   directory is.
3. `call` in `bin` has the name of ax25-apps' `call`.  A machine that
   has both in `PATH` runs whichever comes first.  The proposal is to
   leave the name, since a station that runs urf does not need the
   other.
4. The `HTML` directory webd serves is read from beside station.kdl.
   It is configuration in the sense that the operator writes it, but a
   package would install its files under `share`.  The proposal is to
   leave it where it is until something is packaged.
