# `term`: a call over the air for an ordinary program

`term` serves one call over AX.25, NET/ROM or ROSE for a program that
knows nothing of packetd.  stationd starts it for the call and it exits
when the call is over.  In between it holds the call, runs the program on
a pseudo-terminal or a socket, and carries the bytes between the two.

## The problem

A `spawn` service in the station configuration names a program: a weather
server, a dial-through, a script.  Such a program reads its standard
input and writes its standard output, and it has no packetd client.
Something must stand between it and the circuit.

If stationd does that work, the session depends on stationd.  Every byte
crosses it, and every caller of such a service is disconnected when it
restarts.  A call for `ubbnode` does not have this weakness, because
packetd gives the ringing call to `ubbnode`, which then holds it with
nothing of stationd's in the way
([session-manager](../../stationd/design/session-manager.md), 4.1.2).

## The decision

`term` takes the place of the program's missing packetd client.  packetd
gives it the ringing call as it does `ubbnode`, and `term` answers it.
stationd decides who serves the call, starts `term`, keeps the session in
`userd`'s list, and carries none of its data.  If stationd stops, the
caller and the program go on as before.

There is one `term` for each call.  It listens for nothing and keeps
nothing on disk, and all it takes from the station's configuration is the
idle limit.  Its failure ends one session.

A program on `attach "tty"` is not served by `term`.  That attachment
means that the program controls a line discipline itself, so on the air
the program is handed the call directly and does for itself what
`ubbnode` does.

Two alternatives were considered.

- **One long-running process for all such calls** would have been fewer
  processes, but its restart would disconnect every caller, which is the
  weakness being removed.
- **A discipline in `term`**, `urf-term` in place of the kernel's, would
  give a program on a pseudo-terminal carriage returns alone at the ends
  of lines.  Programs that want a terminal set it with `tcsetattr(3)`, and
  only the kernel's pseudo-terminal answers that.

## How it is started

```
term pty [--no-signals] -- program [argument ...]
term socket -- program [argument ...]
```

The first words are the service's `attach` setting.  What follows the
dashes is its `command`, passed on unchanged.

Descriptor 0 is the connection to packetd that carries the call, and
descriptor 3 is the station socket.  `term` does not use the station
socket.  The program inherits it, as it would from stationd.  Standard
output and standard error are stationd's own, and an error that stops
`term` is written there.

The environment describes the caller (session-manager.md 4.6).  `term`
passes it to the program with two changes.  It removes `URF_HANDED`,
because the program's standard input is not a call.  On a pseudo-terminal
it adds `URF_TERMINAL`, which is described below.

The idle limit is `station.idle_limit` in the file that `URF_CONFIG`
names, which `term` reads with stationd's parser (`urf_config`) before it
takes the call, as `ubbnode` does.  If the variable is not set or the file
cannot be read, `term` says so and exits with status 1.

If descriptor 0 carries no call, `term` says so and exits with status 1.
If the program cannot be run, `term` disconnects the caller, says why,
and exits with status 1.  In every other case it exits with status 0,
whatever the program's own status was.

## The two attachments

**On a socket**, the program's standard input, output and error are one
end of a Unix-domain socket pair.  The bytes the caller sends are the
bytes the program reads, and the bytes it writes are the bytes the caller
receives.  This suits a program that speaks a protocol or does its own
line editing.

**On a pseudo-terminal**, they are a terminal, and the program leads a
session of its own that the terminal controls.  It can open `/dev/tty`,
and a program that asks whether it has a terminal is told that it has.
The kernel's line discipline is between the program and the caller, and
`term` sets it for the far end of a radio circuit:

- The carriage return that ends a caller's line reaches the program as a
  newline (`ICRNL`).
- A newline the program writes reaches the caller as a carriage return
  and a newline (`ONLCR`), as from any pseudo-terminal.
- The terminal does not echo.  A caller over the air types at a terminal
  that shows the line before sending it, so an echo would show each line
  twice and spend air time on it.
- An interrupt character from the caller sends the program a signal,
  unless the service says `signals=#false`, which `term` is told as
  `--no-signals`.  The character is then data.

The rest is the kernel's default, and the program may change any of it.
A program that turns the echo on gets an echo.

## Gathering the output

Many programs write a line at a time.  If each line were sent as it came,
each would be a packet of its own, and every packet, however short, costs
the channel a header and an acknowledgment.  `term` therefore gathers
what the program writes, on either attachment.  From the first bytes it
reads, it waits until it holds as many as the circuit's packet length or
until 250 ms have passed, and then sends what it holds.  When it holds
more than one packet's worth, it sends the full packets at once and keeps
the rest as the start of the next, which has 250 ms of its own.

What is held when the program exits or closes its output is sent before
the call is disconnected.  If the packet length is not known, `term`
gathers by time alone, except that it holds no more than 16 KiB, and
`urf::packetd` divides what it sends into packets.

The delay is a constant and not a setting: a quarter of a second is hard
to notice over the air, and it is long enough for a program that is
printing a screen to finish it.  Only `term` gathers.  The other programs
that use `urf::circuit` for a session relay it over the Internet, where a
short packet costs little and a delayed echo is noticed.

## How a session ends

When **the program exits**, `term` sends the caller everything the
program wrote, disconnects the call, and exits when packetd says that the
circuit has closed.  A slow link can take minutes over the last screen of
text, so the output is not cut off after a fixed time.  A program may
also leave a process behind that holds its terminal or socket open.  Once
the program has exited, `term` waits for more output for five seconds at
a time, and disconnects when none comes.

A caller's station can also stop taking what it is sent while its link
stays up.  packetd carries out a disconnect only once that station has
acknowledged everything, so `term` would wait for as long as it stayed
silent.  After the program has exited, `term` therefore goes by the rule of
a session without activity: when no output has moved for the station's idle
limit, which is five minutes unless `station.idle_limit` sets another, it
aborts the circuit.  packetd then discards what the caller has not taken and
closes the circuit at once, and `term` exits.  At a station whose limit is
`#null`, `term` waits until the caller has taken everything or the link
ends.  While the program is running there is no such limit, because how
long to wait for a caller is for the program to say.

When **the caller disconnects or the circuit fails**, `term` closes its
end of the terminal or socket.  On a terminal the kernel sends the program
`SIGHUP`.  On a socket the program reads the end of its input.  A program
still running five seconds later is sent `SIGTERM`, and five seconds after
that it is killed.  `term` exits when the program is gone.  It does the same
when the circuit was reset or lost data, which ends the session because the
program would otherwise read a stream with a gap in it
([session-wiring](../../stationd/design/session-wiring.md)).

## What the program is told

The program learns who is calling from the environment that stationd
sets.  What stationd cannot tell it is how the far end of the terminal
behaves.  The kernel's terminal settings say that there is no echo, but
not that the caller sees their own typing anyway.  A program that wants
to choose a screen format or a packet's worth of text needs to know.

On a pseudo-terminal `term` therefore sets `URF_TERMINAL`, a list of
words separated by spaces, each a name and a value:

| Word | Meaning |
|---|---|
| `input=line` | the caller's input arrives a line at a time |
| `input=character` | it arrives as each character is typed |
| `echo=far` | the caller's own terminal shows what they type |
| `echo=near` | the caller sees only what this end echoes |
| `paclen=N` | the longest packet the circuit sends, in bytes; absent if it is not known |

Over the air the value is `input=line echo=far` with the circuit's packet
length, for example `input=line echo=far paclen=128`.  A reader should
pass over a word it does not know.  The form is `urf_term::far_end`'s.

On a socket there is no terminal, and the variable is not set.

## Where the pieces are

| Piece | Where |
|---|---|
| arguments, and the life of one call | `term/src/` |
| the pseudo-terminal and its settings | `stationd_session::pty` |
| attaching a program to a terminal or socket | `stationd_session::program` |
| carrying bytes between a circuit and a program | `urf::circuit::pump` |
| gathering a program's output into packets | `urf::circuit::Gathering` |
| disconnecting a caller, or aborting the circuit at the limit | `urf::circuit::Sender::hang_up` |
| ending a process that outlasts its caller | `stationd_session::child` |
| answering a call that was handed over | `urf::packetd::handed` |

`telnet`, `ssh` and `webd` use `urf::circuit` and `stationd_session` for
the sessions they relay from the Internet, so a program is attached in
the same way however its caller arrived.
