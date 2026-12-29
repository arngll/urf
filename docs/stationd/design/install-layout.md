# Where an installed station's files go

Status: approved by the owner and built (urf-knn.68.568).

## The problem

If every program is found in the directory of the program that starts
it, all of them have to be installed in one directory.  Since that
directory holds servers named `ssh`, `telnet` and `ftp`, it cannot be in
`PATH`, and that leaves `stationd`, `packetctl` and `call` out of `PATH`
too.  And a program that writes beside its configuration file fails when
root owns `/etc`, because the daemon's user cannot write there.

An installed station has four kinds of file, and each has a place that
Unix and systemd already give it.  This document says which file goes
where, and how one program finds another when they are in different
directories.

## The four places

The **configuration** is read and never written.  It is the station's
file and the file of each program that has one (`packetd.kdl`,
`ipmodemd.kdl`, `timberwolf.kdl`, `aprsd.kdl`), with whatever else the
operator keeps beside them, such as the `HTML` directory webd serves.
The operator writes that directory, so it belongs with the
configuration, and not under `share` with files that a package installs.
stationd is given the path of the station's file, and that file names the
others.  Root owns the
directory and the daemon's user needs only to read it.

The **state** is what the station keeps between runs: the users, the
mail, the forwarding history and the logs.  station.kdl's `storage` key
names its directory and is required, so that where a station's mail is
kept never depends on the directory stationd was started in.  Under
systemd the unit says `StateDirectory=`, and systemd makes the
directory, gives it to the unit's user at each start, and leaves it
alone when the station stops and when the machine restarts.  `storage`
then names the same directory, `/var/lib/NAME`.

The **runtime** files are the sockets, and the lock that keeps a second
stationd from starting.  station.kdl's `sockets` key names the directory
of the station's own sockets and is required; each of the other programs
is told its socket in its own file.  Under systemd the unit says
`RuntimeDirectory=`, and systemd makes the directories at each start
and removes them at each stop, so that a socket never outlives the
program that answered on it.

The **programs** are the subject of the rest of this document.

Nothing is written anywhere else.  In particular nothing is written
beside the configuration file.

## Which program goes where

A program that keeps running, and that the operator or stationd starts
once, is a daemon and goes in `sbin`.  A program a person runs at a
shell goes in `bin`.  A program that another program starts for one
connection, one session or one call is of no use to a person at a
shell, and several of them have the names of well-known commands; these
go in `libexec/urf`, which is never in `PATH`.

| Directory | Programs |
|---|---|
| `sbin` | `stationd`, `packetd`, `timberwolf`, `ipmodemd`, `userd`, `messagesd`, `chatd`, `webd`, and where a station runs them `aprsd`, `ipgated`, `lsockemud`, `kissemud`, `ether` |
| `bin` | `call`, `packetctl` |
| `libexec/urf` | `telnet`, `ssh`, `sftp`, `finger`, `smtp`, `pop3`, `imap`, `nntp`, `ftp`, `relay`, `term`, `ubbnode`, `rfmsgsfwd`, and the program of a `spawn` service |

`userd` is in `sbin` although the operator also runs it by hand
(`userd add-sysop`), because it is the daemon and the command is
administration.  `ether` is a modem with no radio in it, for trying a
station without hardware, and goes where a modem goes.  `call` has the
name of a program of ax25-apps.  A machine that has both in `PATH` runs
whichever comes first, and a station that runs urf does not need the
other.

A `spawn` service runs a program of the operator's own for each call,
as KZ2X's `pad` script starts the PAD.  It is started for a call like
the others in `libexec/urf` and is installed there with them.  The
service's `command` line gives its path, so nothing has to find it.

## How a program is found

Two rules cover every program that another program starts.

A daemon is found beside the daemon that starts it.  stationd is in
`sbin` and so are the services it starts and the three programs of the
`programs` section.  A `programs` line may still give an absolute path, which is how a station
runs a modem or a packetd that is installed elsewhere.

A program that is started for a connection, a session or a call is
found in the station's helper directory.  station.kdl names it, in its
`station` block:

```kdl
libexec "/usr/local/libexec/urf"
```

When the key is absent the helper directory is the directory of the
program that is running.  A build tree, a test and a station whose
programs are all in one directory therefore need no key, and an
installed station needs one line.  The key is not required, as `sockets`
is, because leaving it out writes nothing in an unexpected place, and
because `stationd --check` finds the mistake if the helpers are
elsewhere.

`Config::helpers` in the `urf-config` crate answers where the helpers
are.  It takes the directory of the running program, which
`stationd_session::programs::directory()` gives, and returns the
directory that the key names or, without the key, the one it was given.
Every program that reads station.kdl and starts a helper asks it.

Five programs start a helper.  stationd starts the program of each
Internet listener, named for its protocol, and `ubbnode` and `term` for
calls over the air.  webd starts `ubbnode` for the terminal in a browser.
`telnet` and `ssh` start `ubbnode`, and `ssh` starts `sftp`.  These four
read station.kdl.  `telnet` and `ssh` are themselves in the helper
directory, but they use the key as the others do, so that there is one
rule and not a second one for programs in `libexec`.  The fifth is
messagesd, which starts `rfmsgsfwd` for each call to a forwarding
partner.  It does not read station.kdl but a stanza that stationd gives
it, and the stanza always has the directory, as `libexec`.

Linux gives a program its real path even when it was started through a
symbolic link.  A link to `stationd` in some other directory therefore
does not change where stationd looks for the daemons.

`stationd --check` prints the path of every program the station would
start, and refuses the station when one is missing or cannot be
executed, naming the path and the reason.  Without this a station with a
program in the wrong place would pass its check and fail when the first
caller arrived.  The program of a `spawn` service is among those checked,
although its path does not come from either directory.  A helper that no
part of the configuration would start is not, so a station that forwards
no mail over the air does not need `rfmsgsfwd` installed.

The command of a `spawn` service may be only a name, and the station then
finds the program through the `PATH` that stationd runs with.  A check
run by hand has the `PATH` of a shell, and the unit has the one that
systemd gives it, so a check could find a program that the station does
not.  The check therefore prints the `PATH` it searched when any program
is only a name, and names it again when it refuses such a program.
`programs::path` in stationd reads the variable once, and the search and
both messages use the value it returned.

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
