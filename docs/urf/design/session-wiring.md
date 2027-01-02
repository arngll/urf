# Session Wiring: Transports and Sessions

## Problem

A session can arrive over AX.25, NET/ROM, ROSE, telnet or SSH.  If each
connection type had its own channel topology, cancel token hierarchy and
disconnect sequence, session code would need a separate case for each.
Rigid OSI-style layering (L2 → L3 mux → L3 → L4 → session) leads to
this, because the layers of this stack are not cleanly separable.

## Architecture

### Transport boundary, not layer boundary

The abstraction boundary is at the **transport** level.  An AX.25
connected-mode link, a NET/ROM, INP3 or ROSE circuit, and a telnet or
SSH connection are each a transport, and each presents the same
`circuit::Circuit` to the session layer.  A session does not know which
transport it uses.  The links and circuits themselves, with their
windows, timers and digipeating, are in packetd behind `packet.v1`
([packet-api.md](../../packetd/design/packet-api.md)), and telnet and
SSH are in the programs `telnet` and `ssh` ([handlers.md](../../stationd/design/handlers.md)).
Nothing described here sees a frame.

### circuit::Circuit

```rust
pub struct Circuit { sender: Sender, reader: Box<dyn Reader> }

#[derive(Clone)]
pub struct Sender {
    tx: mpsc::Sender<Sent>,
    ending: Ending,
}

#[derive(Clone)]
struct Ending {
    closed: CancellationToken,
    close: Arc<OnceLock<Close>>,
}

#[async_trait]
pub trait Reader: Send + Sync {
    async fn recv(&mut self) -> Received;
}
```

A circuit has two halves.  Every transport sends in the same way,
through a bounded channel and a cancellation token, so the sending half
is one concrete type, cloned wherever something writes.  What it sends
is data, a change to the terminal, a flush or a request for a reset
(`Sent`), on one channel so that they stay in order.  An in-memory pair
has nothing to reset and passes over the request.  Only the reading half
differs (an in-memory pair's `mpsc::Receiver`, or the gRPC stream from
packetd), so it is a trait.  Its `recv` takes `&mut self` because the one
task that reads owns it, and no receiver has to be kept behind a lock.
Where one task writes and another reads, `Circuit::split` gives each its
half.

Every circuit closes by the same rule, which is in `Ending`.  Whoever
ends the circuit gives the reason, if there is one, and cancels the
token.  From then on `send` fails, and `recv` returns what is already in
the queue and after it `Received::Closed`, with that reason or as a
normal close.  The two sides of an in-memory pair share one `Ending`, and
either may end it, by `Sender::disconnect`, by `Sender::close`, which
gives a reason, or by dropping its reader.  For a circuit from packetd
the task that reads the gRPC stream does it when packetd says that the
circuit has closed.  The reason is not in the queue, so it needs no room
there and is not lost when the token is canceled.  The two readers are
separate types because their queues hold different things.  A pair's
holds what the other side sent, including flushes that the reader has to
answer, and packetd's holds resets and losses.  A reader of packetd's
circuit can also wait until packetd has cleared it.

The session owns its `circuit::Circuit` and calls:
- `send().await`: pushes data toward the wire.  Blocks if the
  transport's input buffer is full (backpressure).
- `recv().await`: pulls from the wire.  Blocks until something arrives.
  Returns `Received::Data`, `Received::Reset` when the link beneath
  started over, or `Received::Closed` with the reason when either end
  or the transport ended the conversation.  If it has to wait, it first
  flushes what was sent since the last flush.
- `disconnect()`: a non-blocking teardown request.

`circuit::Error` has only one value, `Disconnected`, which means that
the circuit has closed and takes no more.  The reason is in the
`Close { reason, detail }` of `Received::Closed`.
`urf::packetd` makes it from the cause in the circuit's `Closed`
([packet-api.md](../../packetd/design/packet-api.md)).  `Received`,
`Close` and their companions are in `urf::circuit`, with the in-process
circuits.

### Flushing a circuit

A flush does two things.  On a circuit from packetd it says that nothing
more is coming for now, so packetd sends what it holds of the stream and
does not wait for more to join it
([stream-circuits](../../packetd/design/stream-circuits.md), "Flush").  On
any circuit it is also a question that is answered when what was sent before
it has been passed on.

A program has nothing more to send when it turns to read, and
`Circuit::recv` is where it does so.  `recv` therefore flushes the circuit
itself, if anything has been sent since the last flush and nothing has
arrived to be read already.  Forwarding sessions, chat and CONVERS links and
the gateway read their circuits in this way and need no flush of their own.
`recv` does not wait for the answer, and if the circuit's queue has no room
for the flush it goes on reading, and flushes at a later call.  A circuit
that has been split is read through its `Reader`, which cannot flush, because
the task that reads is then not the one that writes.

`Sender::send` returns when the data is in the circuit's queue, which says
nothing about whether anyone has read it.  A program that must know, as the
BBS must before it marks a message read, asks with `Sender::flush`.  It
puts a reply channel in the queue behind the data, so the order of the
queue says what the answer covers, and nothing has to be counted.

The reader of an in-memory pair answers the flush when it comes to it, which
is when the program that owns the reader calls `recv` again after it took
the last of the data ahead of the flush.  Asking for the next item is
therefore a promise: whoever calls `recv` says that everything it received
before has been written to where it was going, and flushed.  Nothing else
tells the reader so, and it can't check.  A program that collects several
items and writes them later, or that puts each one in a queue of its own and
asks for the next, does not keep the promise, and a flush would be answered
while the data was still in its hands.  Such a program may read a circuit
only if the other end does not wait for the answer.

The one thing that waits for the answer is the terminal that `tty::attach` puts
on a session's end of a circuit, so the promise binds whoever reads the other end:
the relays to a caller's connection in `telnet`, `ssh` and `webd`, and
TTY-Link's socket.  The terminal's own reader queues what the caller types,
and chat links, forwarding sessions and the gateway collect input into lines
and blocks before they use it.  They may, because no terminal is at the
other end of what they read, and a circuit from packetd has no flush for its
reader to answer.

A relay that can no longer write has not kept the promise for what it could
not write, and must see that no later flush succeeds.  It has to go on
reading, because it learns from the circuit when to hang up, and a program
that is still to read what its caller typed may first have to be rid of its
output.  It calls `Reader::refuse_flushes` before it asks for the next item.
From then on the reader drops each flush it comes to, which its asker sees as
a failure, and still returns everything else.  A flush also fails if either
end closes the circuit before the reader comes to it.

TTY-Link's socket keeps less than the whole promise.  Its reader feeds a
gRPC stream, which asks for the next message when it has encoded the last,
so the answer says that the text is in the stream's buffer.  That is enough
for TTY-Link.  It flushes each line it says or relays to a party, so that
packetd sends the line at once to a caller over the air, but it does not
wait for the answer, because one party may take no text while the other goes
on typing.  It waits only for its last words to a party before it hangs up,
and decides nothing by the answer.

The answer means that the relay has written the text, and not that the
caller has it.  Text may still be in the kernel's buffers for the
connection, or, for `ssh`, in the queue between a channel and the task that
encrypts for the whole connection.

On a circuit from packetd the task that writes to packetd answers the flush
after it has given packetd the data and the flush itself.  How much of that has gone out over
the air is what `Outbound` is for.

### Telling a person of a reset or a loss

A circuit from packetd can be reset, or lose data that could not be put back
together or decompressed, and go on.  Text may then be missing.  A person is
shown one line for it, which `urf::circuit` makes, so that every program says
the same: `reset_shown` gives `*** Reset (by remote); text may be missing.`
and `loss_shown` gives `*** Text was lost (reassembly failed).`, each with
its reason.

Two kinds of person see it.  One has placed a call and reads what comes back:
`call` prints the line, and the gateway of the node shows it to its user.
The other has called this station, and what they typed may be what is
missing.  Whoever typed a line is the one who can type it again, so the
terminal that `tty::attach` puts on the circuit sends them the line, as it
tells them of a line that is too long.  That holds for a caller on TTY-Link
too, and the operator is not told.

While the terminal is raw, a program reads a protocol from it, such as FBB, YAPP
or DIDADIT.  The line would corrupt a transfer, and a program that read on past
the gap could store a damaged message as whole.  So a reset or a loss ends the
session there.  The program reads what came before the gap and then the end of
its input, the circuit is disconnected, and nothing is written to the caller.
Such a reset is not counted in `Attachment::resets`, because there is no session
left to pass it on.  The node also makes the terminal raw while it places a call
for a person, so that it hears a ^C at once, and a reset then ends that person's
session too.

### Joining a circuit to a connection

A program that has a circuit on one side and a caller's connection on the
other carries each direction to the other side, and three things have to hold.

Neither direction may stop the other.  A program that waits for its flush
reads no input, so if a relay waited for room in the circuit before it went
on with output, neither would ever go on.  What was sent before the circuit
closed is still written to the caller, even if the caller goes on typing.
And when one side ends, so does the other.

`urf::circuit::carry` does this for every kind of connection, and returns
when both directions are over and the circuit has been cleared.  What differs
between connections is only how one message is read and how one is written,
and the two halves of a connection say that.  A `Source` gives the next input,
which is data or a change of the caller's terminal, or the end, or why the
connection broke.  A `Sink` shows data, changes the terminal, and finishes the
connection once the circuit has closed.  When to stop writing, what becomes of
a flush, how long to wait and with what reason the circuit closes is decided
in `carry` alone.

There are three kinds of halves.  For a stream of bytes `relay` splits the
stream and calls `carry`; `ssh` uses it for each channel, and the relay port
for a caller who has asked for a station.  `telnet` answers negotiation on the
connection it reads from, so its source and its sink share the writer, and
whichever writes holds it until the message is out.  A caller who takes no
output can therefore still type, but an option that needs an answer waits
behind the output.  `webd` reads and writes WebSocket messages, and its sink
finishes with a Close frame, which tells the page that the session has ended.

`pump` is the same two directions as tasks, for a program that stationd or
`term` has started: whoever started it has the process to watch as well, and
may want its terminal resized.  A program
that has closed its input goes on with its output, so a write that fails ends
nothing there.

When packetd says that the circuit was reset or lost data, the session ends.
A stream of bytes has no place to say that something is missing from it, and
a program that went on would take what came before and after the gap for one
text.  The program reads what came before it and then the end of its input,
as if the caller had hung up, and nothing is written into the stream.  The
circuit is disconnected in order: the station at the far end is sent what is
already in the circuit's queue, and then sees an ordinary disconnect, which
does not say why.  The task that writes to the stream decides this, and it is the
same for `carry` and `pump`, so it holds for every connection above and for
every program that is started on a circuit.

The gateway of the node is not a relay to a connection.  It reads lines from a
person's terminal, looks for `/B`, tells the user of resets and losses, and
has the session's idle limit.  A caller over the air has a circuit of their
own, and then a reset of either circuit resets the other.  When the call is
reset, the gateway asks for a reset of the caller's circuit and then shows the
line.  When the caller's circuit is reset, `tty::attach` counts it
(`Attachment::resets`), and the gateway asks for a reset of the call, which goes
out behind what the caller typed before it.  A reset asked for is not reported to
whoever asked, so none comes back.  A loss is shown to the user and passed on to
nobody.  It keeps what the circuit had no room for in a
`Queued`, reads no more from the user until the circuit has taken it, and goes
on with output meanwhile, so one line is the most it holds.  If the circuit
takes no more, `Queued` drops what is left, and the gateway goes on until the
circuit's reader says that it is closed.  Chat and CONVERS have the same loop
([session-modes](../../ubbnode/design/session-modes.md)).

A caller who stays connected and reads nothing would keep `carry` and `pump`
waiting to write after the circuit has closed.  Once it has closed they give
up on a write that is not taken within a minute, drop what is left, and end.
Before it closes there is no limit, because the program at the other end
decides how long it waits for its caller.  Both make their writes to the
caller through `Sender::unless_given_up`, which waits for the write and for
that minute, and says which came first.  The minute begins when the circuit's
token is canceled, so a write that is waiting when a station called through
packetd disconnects is given up too, although nothing reads the circuit
meanwhile.

If the station's data has filled the circuit's queue, the task that reads
from packetd is itself waiting for room and has not reached the `Closed`
that comes after that data.  While it waits it asks for the circuit's
figures every 30 seconds, and packetd's answer says whether the circuit has
ended.  Once it has, no more data can arrive, so the task takes all that is
left without waiting for room, reads `Closed`, and cancels the token with
the reason it gives.  A program that reads again still gets everything the
station sent, and then the close.  With the minute that follows, a program
that reads nothing is given up at most 90 seconds after packetd reports the
end.  The question is one unary call on a Unix-domain socket, asked only
while a program leaves its input unread.

The terminal that `tty::attach` makes for a session hands the caller's input
to the session's line discipline in the same way, through
`Sender::unless_given_up`.  A session that reads no input is therefore told
that its caller has hung up a minute after the circuit's token is canceled.

A caller may also hang up while the circuit is full of typing that the
program has not read.  The relay then reads nothing from the caller, so it
does not come to the end of what the caller sent, and the circuit is still
open.  `telnet`, `ssh`, `webd` and the relay port therefore learn of the
hangup by another way than reading, and the limit is the same: the program
has a minute from the hangup to take what the caller typed.  If it does, the
relay comes to the end and closes the circuit as usual.  If it does not, the
relay is dropped, which closes the circuit, and what is left is discarded.
The minute covers all that is left and does not begin again with each write.
Each of the four gives `carry` its way of learning of the hangup, and
`Sender::unless_given_up` is the same wait with the circuit's token as the
hangup.

The two limits follow one another.  The session that runs the program
learns of the hangup when the relay's minute is over and the circuit
closes, and then gives the program its own minute to read, as above.  A
program that reads nothing is therefore ended two minutes after its caller
hung up.

`ssh` is told of a hangup by the SSH library, which goes on reading the
connection while a channel is full and calls the handler when the client
closes a channel.  Each channel has a token, which is canceled then or when
the whole connection ends.  A client that has sent the end of its input but
keeps the channel open has not hung up, since it may still be reading.

The others have only the connection, and `urf::hangup::Watch` watches it.  The
watch has a second descriptor for the socket, registered with tokio
separately, and waits until the kernel reports that the other end will send
no more.  It reads nothing, so the typing stays in the kernel until the
circuit has room.  It works on the TCP connection, so it does not matter
whether there is TLS above.  A service watches its station socket with it
too, to see that stationd has gone.  If the caller typed more than the
kernel's receive buffer holds as well, TCP can't deliver the end of the
connection behind it, and the watch sees the hangup only when the connection
is reset or a keepalive probe finds that nobody has it any more.

A program often writes when it reads, if only to echo, and a write to a caller
who has gone fails.  `carry` therefore goes on after a failed write with what
the caller typed before, and discards the program's output.  It takes the
failed write for a hangup, so the program has the same minute, and it closes
the circuit sooner if it comes to the end of what had arrived.

The circuit's `Close` says how the connection ended.  It is normal if the
caller ended it in order or was given up, and a link failure if a read or a
write failed, with the text of the first error.  A WebSocket whose connection
ends without a Close frame has failed in this sense.

`webd` makes the watch when it takes the connection from stationd, before
HTTP begins, and each request finds it beside the connection's addresses.  A
WebSocket can also end while its connection stays open, and the failed write
is then the only sign of the hangup
([http-terminal](../../webd/design/http-terminal.md), "How a session runs").

The relay port's circuit is a call that packetd carries, and the program exits
when it is done with it.  The minute is therefore also all the time that
packetd has to take what the client had typed.  When it has passed, `relay`
exits, and what packetd has not taken is lost.

### Where circuits come from

- **packetd.**  `urf::packetd::Protocol` gets each circuit from
  `urf::packet`: from `Handle::dial` for a call the station places, or
  by answering a call that rings at an `Endpoint`.  `adapt`
  (`urf/src/packetd/circuit.rs`) makes it a `circuit::Circuit` with three
  tasks.  One writes what the `Sender` sends to the circuit's `Writer`.
  Every circuit is a stream circuit, for a call placed and for one
  answered, so packetd cuts the packets.  Once the token is canceled or
  the sender dropped, it finishes what was sent before and ends with
  `Disconnect`.  Another reads the circuit's packets, resets and losses
  into the `Reader`, and ends the circuit with packetd's reason when packetd
  says that it has closed.  The third passes an abort to packetd.  It is a
  task of its own because the one that writes may be waiting for a far end
  that takes nothing.  While the circuit is up, its attachment window is the
  only queue, apart from the `QUEUE` chunks at most that a `Sender` holds
  ahead of it, so backpressure comes from packetd's RNR or choke and not
  from a buffer of ours.  The circuit also has an `Outbound`, which tells the
  program how much of what it sent packetd has accepted, how much the far
  end has still to acknowledge, and how many times the circuit has been
  reset.
- **The terminals.**  `telnet`, `ssh` and `webd` each have a circuit
  between the caller's connection and the program they start for the
  session, or between the connection and TTY-Link's socket.  The circuit
  also carries the size of the caller's window.
- **Tests** use `circuit::pair` directly, or a `Reader` that scripts
  what a session hears.

### Arrival

`Protocol::listen(router)` gives stationd's `Router`
(`stationd/src/router.rs`) each call that rings at one of the station's
endpoints, with its `Info`: who called, what they called, and over which
protocol and port.  A call that rings has no circuit yet, so `Info` names
none.  Answering the call makes the circuit, and `Ringing::answer`
returns it with its number.  The router resolves the called address
against the station's `Destinations` and decides who serves the call.  If
ubbnode or another program does, the router hands over the ringing call,
and that program answers ([session-manager.md](../../stationd/design/session-manager.md)
4.1.2).  Otherwise it answers the call and serves the circuit in stationd,
which is what happens to a call for TTY-Link.  A caller who is turned
away is answered, sent a line saying why, and disconnected
([session-manager.md](../../stationd/design/session-manager.md) 4.1.2).  If the router cannot
name a caller, it rejects the call.  ubbnode places its calls with a
packetd client of its own (session-manager.md 4.5).

### CTEXT

Node mode sends CTEXT the first time a session enters it, before its
prompt, whatever the transport: an AX.25 link, a NET/ROM or ROSE
circuit, telnet, SSH or the web terminal.  A user who returns to the
node from the BBS, chat or a call gets only the prompt.  The transports
send no greeting, packetd sends none either, and the session interface
has no CTEXT.

### Disconnect

- **Remote disconnect:** the circuit closes, and the session's `recv()`
  returns `Received::Closed` with the reason.
- **User BYE:** the session calls `circuit.disconnect()`, which cancels
  the token.  The writer sends `Disconnect`, and packetd disconnects the
  link.
- **Leaving:** a program that ends a circuit and then exits calls
  `Circuit::leave`, or `Sender::leave` if it has split the circuit.  This asks
  for the disconnect and returns once packetd has answered it, and so has
  everything that was sent before it.  packetd then ends the circuit without
  the program.
- **Abort:** a program that must know that the circuit has closed before it
  exits calls `Circuit::hang_up`, or `Sender::hang_up`.  This asks for the
  disconnect and waits until the circuit has closed.  When nothing has moved
  for the idle limit that the program gives, it calls `Sender::abort`, and
  packetd discards what is queued and closes the circuit at once.
- **packetd gone:** the circuit ends without a cause from packetd, and
  `recv()` returns `Received::Closed` with `DaemonFailure`.

In every case the session sees the end through `recv()`.  What it had
written before calling `disconnect()` is delivered first (packet-api.md,
orderly disconnect).

## Calls in and out

This is what urf does with the circuits that packetd gives it.

* **A caller is the operator packetd names, else the address.**
  `urf::session::Info` names each end as `packet.v1` does, by a station
  or an X.121 number.  If the caller's `user` reports the operator
  behind the circuit, it names that operator too.  A NET/ROM or ROSE
  caller gets a session as that operator, with the node or the X.121
  number as the session's remote.

  ROSE has no port numbers.  A ROSE call names a station beside the
  X.121 number, and that station chooses the service, as the station
  called does over AX.25.  urf therefore listens at each of the ROSE
  node's addresses for the station's own ID, for the ROSE node's, and
  for the ID of each service that answers AX.25 on every port.  It
  describes a call to the router by the station the call names, so the
  table that picks the service for an AX.25 call picks it for a ROSE
  call too, and the node answers for the IDs no service claims.  A call
  that names no station is described by the number, which no service
  addresses, so the node answers it.  A call to any other station at
  these addresses is refused by packetd.  The
  addresses are those in the station's configuration.  If the
  configuration states no identity at all, urf reads them from packetd's
  identity, which `packetctl` set, and reads them again every thirty
  seconds.
* **A link the node places names who placed it.**  `CONNECT` places an
  AX.25 link from the callsign of the user who typed it, as LinBPQ does
  (`Cmd.c`, `CMDC00`), so the far end hears and lists the operator
  rather than the node.  The SSID is flipped, to 15 less the user's
  SSID, so that the same callsign and SSID are not on the air twice.
  This applies to every user, whether they arrived over the air or by
  telnet, SSH or the web.  If the address with the SSID flipped is one
  of the station's own, or is in use, ubbnode places the call from
  another SSID of the user's callsign, the highest that is free.  If
  none is free, it places no call and says so
  ([rf-calls](../../ubbnode/design/rf-calls.md), "Placing calls").

  The far end decides what an arriving link is for by the callsign that
  sent it.  If LinBPQ knows a station as a node, from a NODES broadcast,
  it treats a link from that station as an inter-node link and expects
  NET/ROM on it.  A node whose only callsign is its NET/ROM one
  therefore cannot reach LinBPQ's node prompt over AX.25 at all.
  packetd places a call from any callsign that another client does not
  hold (packet-api.md, HO1) and delivers the answers to the link it
  holds.
* **The node's own alias goes with the `netrom` block's `id`.**  The two
  are the NET/ROM identity, which stationd or packetctl gives packetd
  with `Configure`.  station.kdl writes the alias among the node's
  addresses, `node { address netrom "LEMHUB" }`, where a caller's ways
  of reaching the node are listed.  packetctl.kdl has no services, so
  there the alias is beside the `id`, `netrom { id "N7LEM-3"; alias
  "LEMHUB" }`.  It is the alias in the header of every NODES broadcast
  packetd sends, and the prompt and INFO show it too.

  A service's alias is different.  A NET/ROM connect request names a
  callsign and not an alias, so a call to an alias advertised as
  reaching the node's own callsign arrives as a circuit to that
  callsign, and packetd cannot report which alias was called.  LinBPQ
  pairs each application alias with the application's own callsign, and
  so does urf.  A NET/ROM listener on the service's own callsign
  advertises the service's aliases as reaching it, each with its
  configured quality.  A service that advertises an alias without
  answering on a callsign is a configuration error
  ([services-config.md](../../config/design/services-config.md)).
* **packetd names the ports, and urf numbers them.**  urf numbers the
  ports in the order in which `Ports` reports them, which is the order
  in packetd's configuration, and shows those numbers to operators as a
  node's PORTS command always has.  Within urf, `port::Name` identifies
  one of packetd's ports, and `port::Num` is its position in the offered
  list, starting at one.  Names are opaque and case-sensitive, and
  conversion does not trim or normalize them.  Configuration, gRPC
  replies and stored records convert names at their boundaries.
  Sessions, routing, monitoring and beacons keep the type until a wire,
  storage or display boundary needs text.
* **An X.121 address is dialed as the bare number.**  At the node
  prompt it is `C 2043651001`, or, with the callsign called there,
  `C 2043651001 VK2DOT-9`, beside `C <callsign>` and
  `C <port> <callsign> [VIA ...]`.  A port is 1-65535 and an address is
  ten digits, so ten digits are always an address and fewer are a port.
  An address may have hyphens between its digits, as in `2043-651001`,
  here and wherever else one is written as text; it is shown without.
  More than ten are neither, so an address typed with a digit too many
  is reported as such and not read as a port with leading zeros.
  `Target::parse` (`ubbnode/src/node/connect.rs`) decides this from the
  digits as they were typed, so the operator does not have to mark an
  address as one.  `RC` takes the same address and station, on a node
  that does ROSE.
