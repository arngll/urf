# Session Mode Architecture

## Core Concept

A session lasts as long as its connection.  At any moment it runs in one
**mode** (the node, the BBS, chat, a call to another station), and the
mode determines how it behaves.  A protocol negotiation or a user's
command moves the session from one mode to another.

## Problem

The current `Session` is a monolith.  Its `run()` method is a
read-parse-dispatch loop for node commands; mode-switching commands
(BBS, Chat, Connect) call into sub-methods (`bbs_mode`,
`chat_mode`, `connected_mode`) that run their own inner loops before
returning to the node command loop.  This has several consequences:

1. **Node mode is privileged.**  Every session starts in Node mode
   and always returns to it.  There is no way to start a session
   directly in BBS mode (e.g., a dedicated BBS telnet port) or to
   transition from BBS to Chat without going through Node.

2. **`Session` is a god-object.**  It holds the `Node` controller,
   which itself holds 12+ dependencies.  Every mode has access to
   everything, regardless of what it actually needs.

3. **Command dispatch is centralized.**  A single `dispatch_command`
   match with ~60 arms handles all node commands.  BBS has its own
   `TextUi` parser/dispatcher, creating an asymmetry: BBS is cleanly
   separated, but Node is not.

4. **Mode transitions are implicit.**  A mode "exits" by returning a
   reason string; the caller decides what to do next based on string
   matching (`"QUIT"` means disconnect).

## Design

### Session as lifecycle wrapper

A `Session` (`ubbnode/src/session/mod.rs`) owns:

- **IO**: the terminal (`Tty`).
- **State**: per-session metadata (callsign, what the caller has proved,
  when the session started, idle timeout, listen ports, paclen).
- **Mode cache**: a map of `Box<dyn Mode>` objects, indexed by mode
  kind.  Resumable modes (Node, BBS, Chat, CONVERS) stay here across
  transitions.  Ephemeral modes (Gateway, FBB, ABTP, DIDADIT) are
  created fresh each time.
- **Two factories**: `Maker` constructs the ephemeral modes, and
  `AppModes` the resumable ones.

The session loop:

```rust
let mut next = initial;
loop {
    let current = cache.get_or_create(&next, &maker, &app_modes, &state, &mut tty).await;
    let Some(leave) = current.run(&mut tty, &mut state).await else { return };
    next = match leave {
        Leave::To(to) => { trail.went(&next, &to); to }
        Leave::Back => match trail.back() { Some(back) => back, None => return },
    };
}
```

### Mode trait

```rust
/// Which mode to transition to.
enum Next {
    Node,
    Bbs,
    Chat,
    Convers,
    Call(Called),
    FbbRelay { partner: Option<Offer>, theirs: SidFlags },
    Abtp,
    Didadit(didadit::Transfer),
}

/// A session operating mode.
///
/// Each mode owns its command loop, parsing, dispatch, and any
/// persistent state.  Resumable modes are cached by the session
/// and resumed on re-entry.
trait Mode: Send {
    /// Run this mode until it decides to transition.
    ///
    /// Returns `Some(Leave::To(next))` to switch, `Some(Leave::Back)` to go back, or `None` to disconnect.
    async fn run(
        &mut self,
        tty: &mut Tty,
        state: &mut State,
    ) -> Option<Leave>;
}
```

A mode runs until it decides to leave.  It returns
`Some(Leave::To(Next::*))` to go to a mode the caller asked for,
`Some(Leave::Back)` to return to wherever the caller came from, or
`None` to end the session.  A mode finishes its own work before `run`
returns, because nothing else is called when the session leaves it.

### Leaving a mode goes back where the caller came from

The session keeps a trail of the resumable modes the caller came
through.  `Leave::To` from a resumable mode pushes that mode onto the
trail.  If the mode asked for is already on the trail, the trail is
instead cut back to below it, because going to a mode you came through
is going back to it.  Ephemeral modes are never pushed, because there is
nothing to resume.

`Leave::Back` pops the trail.  A chat user typing `/B`, a CONVERS caller
the conference disconnects, a call the far end hangs up and an idle
timeout in any of these all go back.  The trail is empty when the caller
began the session in this mode, by dialing the chat or CONVERS address,
or a gateway service, directly.  Going back then ends the session, as
LinBPQ disconnects a caller who leaves an application they connected to
by its own callsign.

### Mode cache: the mode IS the state

Resumable modes (Node, BBS, Chat, CONVERS) are created on first entry
and cached.  Entering one again resumes the same object with all its
state intact.

```rust
// BBS → Node → BBS:
// BbsMode sits in the cache while NodeMode runs.
// On re-entry, BbsMode resumes with its TextUi intact, and
// with it the Bbs that has the user.

// BBS → DIDADIT → BBS:
// The transfer ends with Leave::Back.  Session looks up the
// cached BbsMode — all state preserved.  No reconstruction.
```

No separate object has to carry a mode's state across transitions, and
nothing has to be synchronized by hand on entry and exit.

### Modes

| Mode | Entry | Dependencies | Cached? |
|------|-------|-------------|---------|
| Node | Default for interactive sessions | `node::text_ui::TextUi` (station queries and actions) | Yes |
| BBS | `BBS` command from Node, or direct entry | `TextUi` (owns `Bbs`) | Yes |
| Chat | `CHAT` from Node or BBS, or direct entry | `chatd` | Yes |
| CONVERS | `CONVERS` from Node, or direct entry | `chatd` | Yes |
| FbbRelay | SID received in BBS | forward handle | No |
| Gateway | `C <call>` from Node | a call placed by the program's own packetd client (`ubbnode/src/calls.rs`) | No |
| ABTP | ABTP mail relay protocol | message store, forward handle, identities | No |
| DIDADIT | a file transfer asked for in the BBS | message store, forward handle | No |

Modes do not construct other modes.  They return `Next::*`, and the
session constructs the mode through one of its factories.

### ModeMaker: sourcing mode construction

`Maker` (`ubbnode/src/session/mode/mod.rs`) holds the handles needed to
construct the ephemeral modes.  Its fields are **private**, and its only
public interface is the factory methods, which return `Box<dyn Mode>`.
It has no mutable state, and is cheap to clone because its fields are
handles.

```rust
#[derive(Clone)]
struct Maker {
    // private: packetd and station handles, and the mail handles
}

impl Maker {
    async fn gateway(&self, called: Called, paclen: Option<NonZeroU16>, tty: &mut Tty)
        -> Box<dyn Mode> { ... }
    fn fbb_relay(&self, ours: SidFlags, theirs: SidFlags) -> Box<dyn Mode> { ... }
    fn didadit(&self, transfer: didadit::Transfer, state: &State) -> Box<dyn Mode> { ... }
    async fn abtp(&self, state: &State) -> Box<dyn Mode> { ... }
}
```

The resumable modes belong to their applications.  `AppModes` maps each
`Kind` to a factory, and `wiring::app_modes` registers a factory for
each application that is configured.  Modes never see either factory.

### Infallible mode transitions

`get_or_create` always returns a mode, even when construction fails
because, for example, the BBS is not configured or chat is disabled.
When a factory fails, or none is registered, it returns an **error
stub** (`ErrorStub`), a trivial mode whose `run` writes an error message
(e.g., "BBS is not available") and goes back (`Leave::Back`).  A stub is
never cached, even when it stands in for a resumable mode.  It is kept
in the ephemeral slot until the next ephemeral mode or stub replaces it,
and the factory is tried again the next time the user asks for the mode.

Going back is right wherever the request came from.  A user at the node
who asks for an unconfigured BBS returns to the node.  A session that
began in a mode that cannot be built has nowhere to go back to, and
ends.  A mode that must hang up whatever the trail holds (a refused ABTP
or DIDADIT caller) is built as `HangUp`, whose `run` returns `None`.

Because the stub is an ordinary `Mode`, the session loop needs no
`Result`, no error propagation and no choice of fallback.

### Command parsing per mode

Each mode owns its command parsing, and there is no parser shared across
modes.  A mode that handles text has a `TextUi` or an equivalent that
wraps its controller:

- **Node mode** has `node::text_ui::TextUi`, which reads commands
  through a `CommandStack`
  ([command-definitions.md](command-definitions.md)).
- **BBS mode** has `bbs::TextUi`, which wraps the
  session's `Bbs` and does its own parsing internally.
- **Chat mode** subscribes to what the conference publishes and
  publishes what the user says.  It reads lines from the `Tty` and has a
  small set of commands of its own (`/B`, `/S`, etc.).
- **Gateway mode** has no commands except `/B` (or `/BYE`).  It relays
  everything else, and sends Ctrl-C, Ctrl-D, Ctrl-Z and Ctrl-\ on as soon
  as they are typed ("Cooked and raw mode").

Chat, CONVERS and the gateway share one loop (`mode::relay`).  It reads the
user's lines, shows what the far end says, and applies the idle limit.  The far
end is a conference or a called station (`FarEnd`), and says what is next to
show, how to read what the user types, what a typed line does, and whether it
can take another line yet.  Only a
called station ever says no to that: while its circuit has no room, the
gateway keeps the user's last line and reads no more, and still shows what the
station sends.

A command asks a service (`userd`, `messagesd`, `chatd`, packetd), and the
service may not answer.  The user is then told so, and never shown an empty
list, a zero or a word of success in its place.  In chat and CONVERS the loop
does this for every line: what the mode returns for a line is an error if
`chatd` did not answer, and the loop says that chat is not available.  The
mode changes the user's name, topic or channel only after `chatd` has taken
the change.

### Session State

`State` belongs to the session, not to a mode, and holds the metadata
that persists across mode transitions:

```rust
struct State {
    id: station::Id,        // who is this user
    proven: Proven,         // nothing, the callsign, or a sysop
    started_at: Timestamp,  // STATS shows the session's age
    last_activity: Instant, // in either direction
    node_id: station::Id,   // the station's own ID
    sessions: Sessions,
    doing: Option<Doing>,
    outbound: Option<Arc<dyn Outbound>>, // how much output has gone
    call: Option<Info>,     // the call packetd handed over
    listen: PortSet,
    paclen: Option<NonZeroU16>,    // of the calls placed from now on
    idle_limit: IdleLimit,         // of this session
    station_idle_limit: IdleLimit, // what IDLETIME 0 goes back to
}
```

Modes receive `&mut State` and can read and modify these fields.  The
BBS checks `proven`, for example, and the node updates `listen`.

As a mode starts, the session says to `userd` what its caller is doing
([sessions](../../userd/design/sessions.md)), and whether a line that
someone tells the caller can be shown in that mode.  The FBB, ABTP and
DIDADIT modes refuse lines, because a line written among the bytes of
the protocol would spoil the exchange; every other mode shows them.  The
mode does not wait for
the answer, because a `userd` that is slow or away would then hold up the
caller at each change of mode.  One task (`session::doing`) makes the
requests, one after the other, and takes what to say from a channel that
holds only the newest value.  What the caller did while a request was in
progress is skipped unless it is still the newest.  A request that fails
is made again after a wait, with whatever is newest by then, so `userd`
ends with what the caller is doing now.

### When a session is idle

A session is idle when nothing has passed in either direction for its
`idle_limit`, and it is then ended.  It starts with the station's limit,
`station.idle_limit`, which is five minutes by default and may be `Never`
([config](../../stationd/config.md)).  `IDLETIME n` sets a limit of `n`
seconds for the one session, `IDLETIME 0` goes back to the station's, and
`IDLETIME` alone shows the one in force.  `IDLETIME NONE` sets the session's
limit to `Never`, and only the sysop may give it.  A session whose limit is
`Never` is not ended for being idle.

A line the user types is activity, and so is text on its way to the user,
because a listing of 40 KB takes five minutes or more at 1200 baud and the
user has nothing to type meanwhile.  Text that arrives from a station the
user has called is activity as well.  The modes that
read lines (the node, the BBS, a call, chat and CONVERS) all follow this
rule, and so do a DIDADIT transfer and the FBB and ABTP modes.  Whatever
arrives in a transfer or from a forwarding partner is activity, and the wait
for the other side's answer is counted from when the last of our output has
gone out, not from when it was queued.

Whether text is still on its way depends on what carries the session.  When
`ubbnode` has the circuit itself, writing and flushing say little: the
queues between the session and the radio hold some tens of kilobytes, so a
flush returns long before the user has the text.  `State` therefore has the
circuit's `urf::circuit::Outbound`, which compares what the session has sent
with the circuit's figures in packetd: how many bytes packetd has accepted,
how many packets it has not sent yet, and how many the user's station has
not acknowledged.  While there is output, `urf::circuit::Output` asks twice a
second, and any change in those numbers is activity.  When the user's
station has acknowledged everything, the idle time starts from then.  When
the numbers stop changing because the link no longer passes anything, the
session goes idle at its limit like any other.

A mode that has text for the user waits until the terminal has room for
it, and a caller who has stopped reading leaves none.  So a mode writes
with `State::say`, whose wait ends when the terminal takes the text, when
the terminal has gone, or when the session has been idle for its limit.
Output that moves during the wait is activity here as well.  A session
whose text the terminal did not take ends, and does not go back to an
earlier mode, because that mode could not write to the terminal either.  A
call the user had placed is hung up with it, and packetd sees to it that the
called station gets what the user typed ([rf-calls](rf-calls.md), "Ending").
FBB and ABTP write to a partner by the same rule, so the mode ends at the
limit when the partner has stopped reading, and the messages it had not acknowledged stay queued.  The
protocol code they share with `rfmsgsfwd` and `relay` has no limit of its
own, and leaves it to the link that each program gives it
([forward-session](../../messagesd/design/forward-session.md)).

The question is only worth asking once the terminal has passed on what it
was given, so an `Output` that waits for delivery begins with a flush.  The
flush also tells packetd that nothing more is coming, so that it sends the
last of the text at once
([stream-circuits](../../packetd/design/stream-circuits.md), "Flush").  A
mode therefore flushes where it turns from writing to reading: behind a
prompt, before it reads the other side's answer in a transfer or from a
forwarding partner, and when it has shown what a called station or a
conference said.  `State::say` does not flush, because more text usually
follows what it writes, and a listing that is flushed line by line would go
out in short packets.

A session relayed by `telnet`, `ssh` or `webd` knows less.  Its flush
returns when that program has written the text to the caller's connection, and
that is the moment the idle time starts from.  If the connection ends with
the text still queued the flush fails instead, so the session does not take
the text for delivered, and `READ` leaves the message unread.  If the caller
stops reading, the flush waits, and the session goes idle at its limit.

When the last mode has ended, some of what it said may still be on its way.
The session waits until that has left the process: until packetd has it, on a
circuit of `ubbnode`'s own ([rf-calls](rf-calls.md), "Ending"), or until the
program that relays the session has written it to the caller's connection
(`State::drain`).  The idle time starts again when the mode ends, so that a
caller who has just been told `Timeout` is given the time to receive it.  From
then on the rule is the same as in a mode: the wait goes on for as long as
output moves, and ends when nothing has moved for the limit.  A caller who has
stopped reading therefore does not keep `ubbnode` running.

### Initial mode selection

The station runs one ubbnode process per session, and the initial mode
follows from the service the caller reached
(`stationd_session::session::Runs`).  The program that starts ubbnode passes
the mode as the program's argument (`ubbnode/src/program.rs`), which becomes
the session's first `Next`:

```rust
Mode::Node => Next::Node,
Mode::Bbs => Next::Bbs,
Mode::Chat => Next::Chat,
Mode::Convers => Next::Convers,
Mode::Abtp => Next::Abtp,
Mode::Gateway(name) => return gateway(config, name, caller),
```

A session that starts in CONVERS never reaches the node, because leaving
the conference ends it.  So the first `Next` also decides, for the whole
session, whether the conference signs the caller on by callsign or asks
for a name (`convers::Entry`), and `wiring::app_modes` gives that to the
one CONVERS factory.

### Relationship to existing BBS MVC

The BBS is the *reference* for this pattern.  `Bbs` has the user and the
dependencies that the commands use (the clients of the message and
profile stores, the forward handle, the BBS configuration and a clock).
The message that `SEND` begins is in the session's `State`.  `Bbs`
returns structured data.  `TextUi` wraps `Bbs`, owns parsing, and
produces `Response` values.  `LineMode<TextUi>` implements `Mode` and
handles IO via the session's `Tty`.

### Line modes

The node and the BBS are the two line-oriented modes, and one driver
runs both: `command::line::LineMode<U: LineUi>`.  The driver writes the
prompt, reads a line until the session is idle (when it sends `Timeout`
and the session ends), sends each `Response`, tells the UI (`shown`) when a
`Response::Message` has reached the user, says goodbye on
`Response::Disconnect`, and collects further lines after a command that
asked for them.  It says goodbye with the station ID that the node's
prompt shows, so a session whose prompt is `N7LEM > ` ends with
`73 de N7LEM`, whether the user leaves from the node or from the BBS.

The UI supplies the rest through `LineUi`: its greeting on first entry,
its prompt, `process_line`, and what it wants collected after a line
(`to_collect`, `begin`, `collected`).  The node collects one line after
PASSWORD, an SRP proof or a one-time password, and the BBS a subject and
body after SEND.  `aside` is what the UI does while waiting for a line.
The node prints frames heard on the ports LISTEN named, and the BBS
hangs up when a forwarding partner never answers its SID.

LISTEN leaves out the frames that carry the session, in both directions.
Each line printed goes out in a frame, and printing that frame would send
another, without end.  The session keeps what it needs of the call it
answered (`session::Call`) and compares each frame with that: the link
beneath the circuit, and for a caller over NET/ROM the two node addresses.

The frames of the AX.25 link that the circuit is on now are left out.  The
link is a port, our address on it and the address at its other end.  For
a caller on AX.25 those are the address called and the caller's own.  For
a caller over NET/ROM or ROSE they are the two ends of the link to the
first neighbor, so the frames of every other circuit on that link are left
out too.

The link of an AX.25 or a ROSE caller stays the same for the whole call.
packetd sends what a NET/ROM circuit carries by its best route to the
caller's node, so its link changes when that route goes to another
neighbor, or when the neighbor makes its link to another of our addresses.
The link can also differ from the one the call came on from the first
frame.  The session therefore starts with the link that packetd reports
when the call is answered, and packetd reports each later one on the
circuit's stream.  `urf::packetd` keeps the latest in a watch channel,
the `link` of `handed::Call`, which LISTEN reads for each frame.  Once the
circuit has moved, LISTEN shows the frames of the link it left.  The
monitor's frames come on a stream of their own, so a frame or two of the
new link may be shown before the session learns of the move.

A NET/ROM circuit can also be on links that packetd does not send it by.
The caller's node chooses its own route to us, so its frames can come in
by another neighbor, and we may hear a neighbor pass our frames on to the
next node.  For a caller over NET/ROM, LISTEN therefore also leaves out
every frame whose NET/ROM network header is between the node address called
and the caller's node, whatever port and link it is on.  That includes the
frames of any other circuit between the same two addresses.

On those other links only a frame that has a network header can be
recognized.  Their supervisory frames are still shown, such as our RR for
a frame that came in by another neighbor, and so is a NET/ROM frame that
such a link sends in segments.  A caller whose node answers by another
neighbor than the one we send by, and who listens to that neighbor's port,
is then still sent a line for each acknowledgment of the line before.

A caller who came by SSH, telnet or the web has no such call and is shown
everything.

Macro definitions belong to the command stack.  `def` opens one, and
every line until `end` goes to it, so neither UI collects them and no
prompt is shown meanwhile.

### Composable state objects

What the factories hold comes from independent objects, which
`program::run` creates and hands over: `StationView`, `Handles`,
`ServiceHandles` and the stores.  A mode receives only the ones it
needs, so unrelated state is not coupled.  The `MailHandles` in
`Handles` are made once.  The BBS, the FBB relay, DIDADIT and ABTP each
get a clone of them, so all of them have the same stores, forward task
and clock.

## Mode entry paths

- **Interactive** (telnet, SSH, radio): Node → BBS → (SID received) →
  FbbRelay
- **Relay port** (raw TCP): served by the program `relay`
  (`relay/src/lib.rs`), with no ubbnode process and no mode
  ([below](#relay-port-from-bpq32-telnetv6c-analysis))
- **Outgoing forwarding**: carried by `rfmsgsfwd`, which `messagesd` starts
  ([forward-session.md](../../messagesd/design/forward-session.md))

## BBS/Forwarding protocol flow

The BBS **sends its SID first**, as part of its welcome and before it
reads anything from the client.  If the client responds with a SID
(`[...$]`), the session goes from BBS to FbbRelay.  If it sends a text
command, the session stays in BBS mode.  This matches BPQ32's
`ProcessLine` in BBSUtilities.c.  The session also stays in BBS mode if a
forwarding partner's SID offers no blocked forwarding that we do, because
such a partner forwards its messages as text at the BBS prompt
([forward-session](../../messagesd/design/forward-session.md#receiving-text)).

FbbRelay is a mode of its own, not a sub-protocol of the BBS, though the
BBS is the only way into it.  When the forwarding session is over, its
`run` returns `None` and the session ends.  A partner that has exchanged
its mail has no use for the BBS prompt.

## Relay port (from BPQ32 TelnetV6.c analysis)

BPQ32's relay port (`DataSocket_ReadRelay`) is raw TCP, with no telnet
IAC, and authenticates by callsign and password.  After that it is a
transparent byte pipe (LoginState=2, "Data.  FBB is binary").  The relay
never interprets commands, because it is a transport and not a mode.

BPQ32 ends each line of the login at its CR.  When it is the caller, it
ends its own lines with CR alone, or with CR LF if its connect command says
`NEEDLF` or `TELNET`.  stationd's relay port reads the callsign, the
password and the caller's SID as lines that end in CR, LF or CR LF, and
answers a line that ends in CR without waiting for what follows it.  If the
LF of a pair arrives after that, it is dropped, so it is neither an empty
password nor the first byte sent to a gateway's station.

In other respects stationd's relay port (`relay/src/lib.rs`) does the
same as BPQ32's:

- Normally, once the caller has logged in, the relay exchanges SIDs with
  it and runs the answering side of the forward session
  (`messagesd_client::forward::session::answer`), which is also what FbbRelay
  runs.
- If the password contains `$` it is parsed as `password$port$call`, and
  the relay connects out to that call through packetd and copies bytes
  in both directions with `urf::circuit::relay`
  ([session-wiring](../../urf/design/session-wiring.md), "Joining a
  circuit to a connection").

## Cooked and raw mode

Interactive modes (Node, BBS, Chat, CONVERS, Gateway) share the usual
terminal behavior: character echo, backspace/delete handling, `^W` (word
kill), `^U` (line kill), and line accumulation until CR/LF.  This is
**cooked mode**, in which the TTY processes control characters and gives
the mode complete lines.  The modes do not implement any of it
themselves.

A command of more than 4096 bytes is not taken
([tty](../../urf/design/tty.md), "A Line That Is Too Long").  The
mode tells the user so in one line and goes on as it was, and a call stays
up.  The subject of a message has the same limit.  A line of a message's
body does not, because the text of a message is not a command.  Only the
size of the whole body is limited, to 1 MiB, and the BBS aborts a message
that is larger.

The gateway reads its user's lines in cooked mode too, because it has to
see `/B`, and sends each one on with a CR.  Data from the far end is
written to the terminal as it arrives, also while the circuit has no room
for the user's last line.  The next line, and so a `/B`, is read once the
circuit has taken that one.

*Proposed on 2 January 2027 at the owner's request, and neither approved
nor built:* an escape character.  A caller who connects from one urf node
to a second, and from there to a third station, cannot end the second call
alone.  The first node takes the `/B` for itself and ends the first call,
and the second node never reads it.

The `node` block of `services` may name one character, as in
`escape "\\"`.  A line that begins with that character is sent on
without it, and the gateway looks at nothing else in the line.  With `\`
as the escape, `\/B` reaches the next station as `/B`, and ends the call
that station placed.  Each gateway on the way removes one, so `\\/B`
passes two of them.  A line that is to reach the far station with the
escape character at its start is typed with two.

The character is a printable ASCII character that is neither a letter, a
digit, a space nor `/`, so that no command of the node can begin with it.
Without the setting there is no escape, as now, and every line that
begins with that character is sent on whole.  Only the
gateway reads it: the chat, CONVERS and the BBS take their own `/B` and
send nothing on.

A called station may be a Unix system with a command running that the user
wants to stop, and Ctrl-C is of no use there if it waits for the end of a
line.  The gateway therefore reads with `read_line_or_key`, with which
Ctrl-C, Ctrl-D, Ctrl-Z and Ctrl-\ end the read at once
([tty](../../urf/design/tty.md), "Keys That End a Read").  It sends what
was typed on the line before the key, and then the key, and adds no CR.  This
is not a line, so `/B` followed by Ctrl-C goes to the far station and does
not hang up.  A user who ends a message to a BBS with Ctrl-Z and Enter sends
the same octets as if the two had gone together, 0x1A and CR.  Every other
control character waits for the end of its line.  A key is typing like any
other, so while the circuit has no room it waits its turn behind what was
typed before it.

The other modes read with `read_line`, where the four keys are part of the
line, and that includes whatever mode the user goes back to when the call
ends.

Non-interactive modes (FBB, ABTP, DIDADIT) need **raw mode**, in which
bytes pass through without interpretation.

"Raw" applies at two levels:

1. **Transport level**: telnet asks its client to send binary, and
   then passes on every octet as it came, line ends included.  It
   still reads IAC commands.  SSH changes nothing, because it is
   already binary-clean.
2. **IO level**: echo, line editing and control character processing are
   suppressed.  `read_raw_bytes` returns bytes as received, and
   `read_line` and `read_line_or_key` are not used.

The two are coupled, so entering raw mode at the IO level should also
switch the transport.

ABTP and DIDADIT switch **explicitly**: each calls
`tty.set_mode(Mode::Raw)` at the start of `run`, before anything else,
and `tty.set_mode(Mode::Cooked)` when it is done.  The gateway's factory
does the same around placing a call, so that it can watch for the
interrupt byte.  The other modes do not call `set_mode`, because a read
switches the terminal too: `read_raw_bytes`, which FbbRelay uses, puts
it in raw mode, and `read_line` and `read_line_or_key`, which the
interactive modes use, put it in cooked mode.

## IO and mode transitions

`Tty` provides an `unread` method for pushing unconsumed
bytes back into the input stream:

```rust
impl Tty {
    fn read_line(&mut self) -> ...;
    fn read_line_or_key(&mut self) -> ...;
    fn send(&mut self, text: &str) -> ...;
    fn send_raw(&mut self, bytes: &[u8]) -> ...;
    fn read_raw_bytes(&mut self, buf: &mut [u8]) -> ...;

    /// Switch between cooked and raw terminal discipline.
    /// Cooked: echo, line editing, control chars.
    /// Raw: bytes pass through unprocessed.
    /// Also switches the transport level (e.g., telnet binary).
    fn set_mode(&mut self, mode: Mode);

    /// Push unconsumed bytes back into the input stream.
    /// The next read (line or raw) drains these before
    /// reading new data from the transport.
    fn unread(&mut self, bytes: &[u8]);
}
```

When a line-oriented mode (the BBS) sees that the remote sent a SID and
goes to a binary mode (FbbRelay), bytes that followed the SID may
already have arrived.  `read_line` takes one line and leaves the rest in
the terminal's input, so the next mode reads them as usual, and modes do
not have to pass buffers to each other.  The gateway's factory reads raw
bytes while a call is being placed, and gives back what it read with
`unread` before it returns.

## Key design points

- The gateway mode's calls are placed by `ubbnode` itself, with its own
  packetd client (`ubbnode/src/calls.rs`), and forwarding calls by
  `rfmsgsfwd` through `urf::packetd::Protocol`.
- Forwarding and ABTP need the transport to switch to raw mode (telnet
  asks its client for binary, and on SSH nothing changes).
- `RelayAPPL` is always "BBS" in practice; configurable but never
  set to anything else.

## Migration path

The transformation from the current `Session` monolith to this
architecture is incremental:

1. **Define `Mode` trait, `Next` enum, and mode cache.**
2. **Extract `BbsMode`** — wrap the existing `bbs_mode` /
   `bbs_command_loop` / `dispatch_bbs_line` methods into a `Mode`
   impl.  This is the easiest because `TextUi` already exists.
3. **Extract `ChatMode`** — wrap `chat_mode` / `chat_relay`.
4. **Extract `GatewayMode`** — wrap `connected_mode` /
   `connected_setup` / `connected_relay`.
5. **Extract `NodeMode`** — the remaining `run` / `dispatch_command`
   becomes `NodeMode::run`.  The `Node` controller is its
   operational dependency.
6. **Build `ModeMaker`** — collect views from independently
   constructed state objects; implement factory methods.
7. **Rewrite `Session::run`** as the thin mode-switching loop
   with mode cache.
8. **Wire initial mode selection** into telnet/SSH servers and
   `SessionPolicy`.

Each step is independently testable.  Modes can be tested by
constructing them with mock/minimal dependencies and driving IO
through the `mock_io` adapter that already exists.

## Relationship to other design docs

- [layering.md](/docs/design/layering.md): what each layer of the system
  is and may depend on.

## Update: application factories behind AppModes (2026-09-02)

Session-daemon phase 1 ([session-daemon](../../Archive/session-daemon.md),
usrv-h6i) split mode construction in two.  `ModeMaker` (implemented
as `Maker`) retains only the machinery modes — gateway, L2 connect,
FBB stub, spawn, ABTP — and holds only daemon-side state
(`StationView`, `EngineHandles`).  Resumable application modes
(Node, BBS, Chat) are constructed through an `AppModes` registry: a
`Kind → factory` map the binary assembles via `apps::app_modes()`
and hands to every `Session`.  The mode adapters live with their
applications (`apps/node/mode.rs`, `apps/bbs/mode.rs`); the
machinery compiles without them.  Infallible transitions are
unchanged: an unregistered kind yields the same error stub as a
declining factory, and a stub created for a resumable kind is cached
like any resumable mode.

## Update: naming (2026-09-03)

Owner rulings.  `SessionPolicy` — the configuration-level initial
mode selector — is not a policy but an initial mode: it is now
`session::mode::Initial`, converted with `Next::from`.  The
unrelated engine-session routing hook, formerly also named
`SessionPolicy` (in `core/policy.rs`), is `core::session::Router`
with `core::session::Info` (`local`/`remote` endpoints) and
`core::session::Kind`; its placeholder implementation is
`apps::session_router::InteractiveRouter`.

## Update: a connection attempt is abandonable (2026-09-08)

`Maker::place_call` awaited the engine's `Connect` with nothing
reading the terminal, so an operator who mistyped a callsign waited
out the engine's whole retry schedule with no way out but dropping the
session.  It now takes the session's `Tty` and races the connect
against a watch for the interrupt byte, 0x03: the first to finish
decides.  On the interrupt the attempt is dropped, which ends the
`Connect` call and with it the link the engine was placing, the
operator is told `Connect canceled`, and the mode falls back to the
node.  Anything typed before the interrupt is dropped, as a Unix terminal
drops it, and what follows the interrupt is put back with `unread`.

The watch reads raw bytes, so the terminal goes to raw for the length
of the attempt and back afterwards.  A read that finds the stream
finished does not abandon the attempt: the watch simply never
completes, and the connect decides alone.  The select is biased on
the connect, so an engine that answers at once is never made to wait
and nothing typed ahead is touched.  What the watch has read lives
outside it, in the caller, since a future that loses a race is
dropped where it stands.  If the connect wins, all of those bytes go
back with `unread`, and nothing the operator typed is lost.  `Tty`
brings the terminal to the mode the session asked for at the next read
*or* write, so the notice is written as any other line is and the line
ending is converted (usrv-5zx).

The interrupt means this only while the attempt is outstanding.  Once
the connection is up the watch is gone, the gateway relays lines, and
0x03 is data like any other byte -- which is what an operator wants
when the far end is a node that has its own use for it.

## Update: `Initial` is gone (2026-09-17)

`session::mode::Initial` had no caller but its own tests: the session
router maps each configured service to the `Next` a session starts in
(`apps::session_router`).  It is deleted.  `Next::FbbRelay` holds the
caller's SID flags, parsed from the line that brought the BBS there, so
the receive loop agrees on how bodies are compressed (usrv-eb0).  It also
holds the offer that the BBS made if it took the caller for a forwarding
partner ([users](../../userd/design/users.md), "Who may send mail to the
Internet").

## Update: one session per process (2026-10-16)

ubbnode is the program spawned for each session
([session-manager.md](../../stationd/design/session-manager.md),
urf-5l8.10).  A process runs one `Session`, over its terminal
([rf-calls](rf-calls.md)), for the caller the `URF_` environment names;
there is no listener, router or `ModeMaker` shared between sessions.
The initial mode is the program's argument, `ubbnode
node|bbs|chat|convers|abtp|gateway NAME` (`ubbnode/src/program.rs`),
which follows from the service the caller reached. The session's `Tty`
is its own discipline's for a call it was handed, and otherwise
`urf_term::remote`'s, so cooked and raw, and echo, go through station.v1
`Tty` to the discipline of the program that spawned ubbnode.
`Next::Call` names only the station called (`urf::transport::Called`), and
`Calls::place` adds the source address and places the call with ubbnode's
own packetd client; the Chat and CONVERS modes subscribe to what `chatd`
publishes and make their requests of it through `chatd-client`; the spawn
mode and `Next::Spawn` are deleted, since ubbnode spawns nothing.  `Next`
is `Node`, `Bbs`, `Chat`, `Convers`, `Call`, `FbbRelay`, `Abtp` and
`Didadit`.
