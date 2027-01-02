# call: a terminal program for packet calls

*Approved by the owner on 2 January 2027, and built.*

An operator at a keyboard needs a program that places a call and then lets the
two ends type at each other.  On Linux that program is `call` from ax25-apps.

Ours has the same name and is a client of packetd.  It divides the screen in
two, with the conversation above and the line being typed below, so that text
arriving from the far end does not break into what the operator is writing.

## What it does

```
call [--from ADDRESS] [--server ADDRESS] [--config FILE]
     [--plain] [--idle SECONDS] DESTINATION
```

The destination is written as it is after `CONNECT` at our node:

| Typed | The call |
|---|---|
| `call KZ2X-7` | A NET/ROM circuit, which packetd routes |
| `call vhf KZ2X-7` | An AX.25 link on the port `vhf` |
| `call vhf KZ2X-7 via N7LEM VK2DOT` | The same through two digipeaters |
| `call 3100617401` | A ROSE call to an X.121 address |
| `call 3100617401 KZ2X-3` | The same, naming the station called |

The code that turns these words into a destination is
`urf::transport::target`, and `ubbnode` and `call` both use it.  An operator
learns one form, and a correction to it reaches both programs.

`--from` is the address the call is placed from, and `--server` is packetd's
client socket.  When they are not given, `call` reads
`/etc/urf/packetctl.kdl`, as `packetctl` does, or the FILE of `--config`.  The
file names the socket in the `server` line of its `packetd` block, and the
address an operator calls from in its `operator` line (packetctl.md, "The
file").  A call without an address from either place is refused; `call` does not
guess one.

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
many are waiting.  Lines typed while the station is still being called wait in
the same way, and are sent when it answers.  If it does not, or if the call ends
first, `call` lists them as not sent.

When the screen is too narrow for the whole status line, the counts of octets
are left out first, then the frames sent again, then the lines that wait.

A reset, or data that was lost on the way, is reported in the conversation at
the place where it happened.  When the call ends, the reason is shown, and the
program stays so that the conversation can be read and the station called again.

`call` does not emulate a terminal.  Packet stations send lines of text, and
what arrives may have been written by anyone.  Control characters other than the
ends of lines and tabs are therefore not passed to the operator's terminal, where
they could move the cursor or change its settings.  A line that is valid UTF-8 is
shown as such.  Any other line is shown in code page 437, which older stations
use for line drawing and accented letters.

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
| `~yu FILE` | Sends a file with YAPP |
| `~yd [NAME]` | Receives a file with YAPP |
| `~s` | Stops a file that is being sent or received |
| `~z` | Suspends the program |

Control-C clears the line, and ends the call if the line is empty.

The file of `~o` holds the octets received, unchanged, and the lines sent.  The
octets of a YAPP transfer are not in it.  `~o` does not write over a file that
exists.

`~.` also leaves while the station is being called and after the call has ended.

There is no command that runs a program, and nothing the far end sends is taken
as a command.  ax25-apps' `call` starts a file transfer when it sees certain text
from the far end.  Ours does not, because that lets a remote station write files
on the operator's computer.

## Files with YAPP

YAPP carries a file of any octets between two stations over a call that is
already up.  BBSs such as FBB have it, and it is how a file that is not text is moved
by hand.  `call` speaks the protocol of WA7MBL's description, revision 1.1,
with the two extensions that FBB and TPK added: a checksum on each block of
data (YappC), and the date of the file in its header.

The operator starts both ends.  To send, they tell the far station to receive,
in whatever words it has for that, and type `~yu FILE`.  To receive, they ask
the far station for the file and type `~yd`.  `call` never begins to receive
because of something that arrived.  Until `~yd` is typed, a YAPP packet from
the far end is text like any other, and its control characters are not shown.

While a file is moving, what arrives belongs to YAPP and not to the
conversation.  The status line shows the file's name, how much of it has
passed and at what rate.  Text that the far station sends inside the transfer,
which YAPP has a packet for, is shown in the conversation.  `~s` cancels: `call`
sends the cancel, waits for the far end to confirm it, and says how the
transfer ended.  Every other line typed meanwhile is kept and sent when the
transfer is over.  If nothing arrives for three minutes where the protocol
expects an answer, `call` cancels in the same way.

A file that is received is written in the directory `call` was started in, under
the name in the header, or under NAME if `~yd` gave one.  If the far station
sends several files in one transfer, NAME is that of the first.  The header's
name comes from the far station, so only its last component is used, and a name
that is empty or that begins with a dot is refused.  `call` does not write over
a file that exists and does not add to one: it answers that it is not ready, and
says why in the conversation, so that the operator can give another name.  YAPP
can resume a file that was partly received, but nothing in the protocol says
that the far station's file is still the one the first part came from, so `call`
does not ask for that.  When it is the one sending, and the far station asks to
resume, `call` does as asked, since the far station then has the risk and not
the operator.

When the header carries a date, the sender knows the extensions, and `call`
answers that it wants the checksum.  A block whose checksum is wrong cancels
the transfer, as the extension says, and the file received so far is removed.
`call` sends the date in its own headers and uses the checksum when the far
station asks for it.

The protocol is a module of `urf`, `urf::yapp`, and does no I/O: it takes the
octets that arrive and the blocks read from the file, and returns the octets to
send and what to do with the file.  `ubbnode` can use the same module if the
BBS is to offer files.

## Without a screen

When standard input or standard output is not a terminal, or `--plain` is given,
there is no screen.  Lines read from standard input are sent, and what arrives is
written to standard output unchanged.  At the end of the input `call` waits for
the far end to end the call.  `--idle SECONDS` ends it when nothing has passed in
either direction for that long, and is refused when there is a screen.  Commands
that begin with `~` belong to the screen, so a line that begins with `~` is sent
as it is.

```
printf 'lm\nb\n' | call --from KZ2X vhf N7LEM-3 >messages
```

The program exits with 0 when the call was connected and ended normally, 1 when
it was not connected or was lost, and 2 when the arguments were wrong.

The tests in `interop` that call one station from another use this form.

Sending and printing datagrams has nothing to do with a call, and is done by
`packetctl send` and `packetctl recv` (packetctl.md).

## Where the code goes

`call` is a crate of its own, `urf-call`, at the top of the workspace.  It is a
client of the packet interface and uses `urf`, which also reads `packetctl.kdl`.
In `packetd` it would give the packet daemon's crate a dependency on a terminal
library.

The screen is drawn with `ratatui`, over `crossterm`.  Both build on Linux
and the BSDs.

The program is divided between what happens and what is done about it.  A
`Conversation` holds the lines, the line being typed, the history, the state of
the call and the transfer in progress, if there is one.  It takes one event at a
time, a key, octets from the far end, a block read from a file, a change of the
call, or a new count, and returns what is to be done: send these octets, end the
call, open this file, write this block, leave.  It does no I/O and reads no
clock.  One task owns it, waits for the keyboard, the circuit and a timer that asks for
the counts each second, and carries out what it returns.  Another task sends the
lines, so that a closed window does not stop the keyboard.

`ratatui` can draw to a buffer in memory.  The tests give a `Conversation` events
and compare the whole screen with the text expected.  A test in `interop` calls
our own node through a pseudo-terminal, and another through a pipe.

The tests of `urf::yapp` are the state tables of the description as worked
examples, with the octets written out, and a property that every packet
survives being written and read.  A test in `interop` moves a file each way
between our `call` and the `call` of ax25-apps, which runs there over
lsockemud.  Neither program answers a call, so both call a listener of the
test's, which passes on to each what the other sends.
