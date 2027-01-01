# call: a terminal program for packet calls

*Draft for the owner's approval.  Nothing here is built.*

An operator at a keyboard needs a program that places a call and then lets the
two ends type at each other.  On Linux that program is `call` from ax25-apps.
packetd already comes with a program named `call`, but it is a tool for tests:
it sends at most one line, prints what comes back, and gives up after ten
seconds.  It reads nothing from the keyboard.

This document describes a program for the operator.  It divides the screen in
two, with the conversation above and the line being typed below, so that text
arriving from the far end does not break into what the operator is writing.

## What it does

```
call [--from ADDRESS] [--server ADDRESS] DESTINATION
```

The destination is written as it is after `CONNECT` at our node:

| Typed | The call |
|---|---|
| `call KZ2X-7` | A NET/ROM circuit, which packetd routes |
| `call vhf KZ2X-7` | An AX.25 link on the port `vhf` |
| `call vhf KZ2X-7 via N7LEM VK2DOT` | The same through two digipeaters |
| `call 3100617401` | A ROSE call to an X.121 address |
| `call 3100617401 KZ2X-3` | The same, naming the station called |

The code that reads these words is in `ubbnode` today.  The part that turns
words into a destination moves to `urf`, and `ubbnode` and `call` both use it.
An operator then learns one form, and a correction to it reaches both programs.

`--from` is the address the call is placed from, and `--server` is packetd's
client socket.  When they are not given, `call` reads `packetctl.kdl`, as
`packetctl` does.  The file already names the socket.  It does not say which
address an operator calls from, so it gains one line for that.  A call without
an address from either place is refused; `call` does not guess one.

## The screen

```
 N7LEM BBS.  Type ? for help.
 N7LEM>
 > lm
 No new messages.
 N7LEM>

─ N7LEM-3 on vhf ─ connected 4:12 ─ sent 212, received 3,480 ─ 2 resent ─
 read 1182_
```

The upper part is the conversation.  A line the operator sent is shown there,
marked, when it is sent, because nothing echoes it from the far end.  Text from
the far end appears as it arrives, without waiting for the end of a line, since
a prompt usually has none.  Page Up and Page Down move through the last ten
thousand lines.  While the operator is looking at earlier text the view stays
where it is, and the status line says that there is more below.

The status line says whom the call is to, on which port, its state, and how long
it has been up.  It counts the octets sent and received and the frames sent
again, which packetd reports for each circuit.  Those last tell an operator on a
poor path whether to wait or to give up.

The lower part is the line being typed.  It is edited there and nothing is sent
until Enter, which sends the line with a carriage return, as packet stations
expect.  Up and Down recall earlier lines.  The operator may go on typing while
earlier lines wait for the window to open, and the status line then says how
many are waiting.

A reset, or data that was lost on the way, is reported in the conversation at
the place where it happened.  When the call ends, the reason is shown, and the
program stays so that the conversation can be read and the station called again.

`call` does not emulate a terminal.  Packet stations send lines of text, and
what arrives may have been written by anyone.  Control characters other than the
ends of lines and tabs are therefore not passed to the operator's terminal, where
they could move the cursor or change its settings.  Text that is valid UTF-8 is
shown as such, and any other octet is shown as its character in code page 437,
which older stations use for line drawing and accented letters.

## Commands

A line that begins with `~` is for `call` itself.  These are the letters that
ax25-apps' `call` has for the same things, so an operator's habits carry over:

| Command | What it does |
|---|---|
| `~?` | Lists the commands |
| `~.` | Ends the call; typed again, leaves without waiting for the far end |
| `~~` | Sends a line that begins with `~` |
| `~r` | Calls the same station again after the call has ended |
| `~o FILE` | Writes the conversation to a file from here on |
| `~c` | Closes that file |
| `~u FILE` | Sends a file of text, line by line |
| `~z` | Suspends the program |

Control-C clears the line, and ends the call if the line is empty.

The file of `~o` holds the octets received, unchanged, and the lines sent.

There is no command that runs a program, and nothing the far end sends is taken
as a command.  ax25-apps' `call` starts a file transfer when it sees certain text
from the far end.  Ours does not, because that lets a remote station write files
on the operator's computer.

File transfer with YAPP is left out of the first version.  Nothing in our tree
speaks YAPP today.  It can be added later as a library without changing anything
described here.

## Without a screen

When standard input or standard output is not a terminal, or `--plain` is given,
there is no screen.  Lines read from standard input are sent, and what arrives is
written to standard output unchanged.  At the end of the input `call` waits for
the far end to end the call.  `--idle SECONDS` ends it when nothing has passed in
either direction for that long.

```
printf 'lm\nb\n' | call --from KZ2X vhf N7LEM-3 >messages
```

The program exits with 0 when the call was connected and ended normally, 1 when
it was not connected or was lost, and 2 when the arguments were wrong.

This replaces `--send` and `--seconds` of the present program.  The tests that
use them write to standard input in their place.

## What becomes of the present `call`

It has two jobs.  Placing a call goes to the new program, which takes the name.
Sending and printing datagrams, `--msg` and `--recv`, has nothing to do with a
call, and goes to `packetctl`, beside `monitor`, `test` and `query`, which
already use the same socket.  `packetctl send` sends one AX.25 UI frame or ARNGLL
message, and `packetctl recv` prints those that arrive.  `packetd/src/bin/call.rs`
is then deleted.

## Where the code goes

`call` is a crate of its own, `urf-call`, at the top of the workspace.  It is a
client of the packet interface and uses `urf` and `config`.  Left in `packetd`, it
would give the packet daemon's crate a dependency on a terminal library.

The screen is drawn with `ratatui`, over `crossterm`.  Both build on Linux, the
BSDs and macOS.

The program is divided between what happens and what is done about it.  A
`Conversation` holds the lines, the line being typed, the history and the state
of the call.  It takes one event at a time, a key, text from the far end, a
change of the call, or a new count, and returns what is to be done: send these
octets, end the call, open this file, leave.  It does no I/O and reads no clock.
One task owns it, waits for the keyboard, the circuit and a timer that asks for
the counts each second, and carries out what it returns.  Another task sends the
lines, so that a closed window does not stop the keyboard.

`ratatui` can draw to a buffer in memory.  The tests give a `Conversation` events
and compare the whole screen with the text expected.  A test in `interop` calls
our own node through a pseudo-terminal, and another through a pipe.

## Questions for the owner

1. Is YAPP needed in the first version?  This draft leaves it out.
2. Is it right that `call` takes its name from the program that is there, and that
   the datagrams go to `packetctl`?
3. ax25-apps' `call` names a NET/ROM port as it names an AX.25 one.  packetd has
   one NET/ROM node, so here an address alone means NET/ROM.  Is that the right
   default, or should an address alone be looked for among the AX.25 ports'
   recently heard stations first?
