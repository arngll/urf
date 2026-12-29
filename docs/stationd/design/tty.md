# TTY — Transport-Agnostic Line Discipline

**Where it runs.**  `urf-term` runs in the process that has the
session's circuit.  For a call over the air that ubbnode serves, that is
ubbnode ([rf-calls](../../ubbnode/design/rf-calls.md)).  For any other
`tty` session it is `telnet`, `ssh` or `webd`, and the program that one of
these spawns for the session controls it through station.v1 `Tty` on
descriptor 3 ([session-manager.md](session-manager.md) 4.1.1).  For a
party on TTY-Link it is stationd.  In the spawned program,
`urf_term::remote::spawn` gives the session the same `Tty` interface, a
`TtyReader` and a `TtyWriter`, over its standard input and output.  It
sends each change of mode, echo or keys to its parent through a
`Control`, with the offset of the output written before the change.

The parent's discipline has already edited what a cooked session reads
there, but not what the session read raw and then put back.  The spawned
program therefore keeps its input in the same state as the TTY task does
and reads it with the same code.  Each line that the parent's discipline
delivered has one LF at its end, whatever the caller typed, and the
program takes that LF as a CR.  An empty line that follows a line ended
by CR is then still a line, and an LF that was read raw straight after a
line is the second half of a CR LF pair, as it is in the TTY task.  The
program cannot know whether the caller ended that line with CR, so a
caller who ends lines with LF alone, and types an empty line while a call
is being placed, loses that empty line.

A key that ends a read (§ Keys That End a Read) is delivered straight after
what was typed before it, with no LF.  The program edits its input with the
same set of keys as its parent, so its own editor ends the read at the same
octet.  If the program has gone back to reading lines by the time the key
arrives, the key and what was typed before it are the start of the next
line, as they are in the TTY task.

The parent answers each change of mode with the number of bytes it had
delivered before the change, and the program reads up to that offset
under the old mode.  What is still on its way when the mode changes is
thus read as the parent sent it.  A session starts in the mode in which
its parent starts the discipline, which is raw for ABTP and cooked for
every other service.  A line still held when the session goes raw is
returned with a CR at its end.

The parent echoes only what it edits, so what it delivered raw was not
echoed.  If the session puts such bytes back, as the node does with what a
caller typed while a call was being placed, the program echoes them when it
reads them as a line, as the TTY task does.  It first asks the parent for
the echo policy (`Tty.Get`), because the caller may have said since the
session began that it echoes its own typing.  If the parent does not
answer, nothing is echoed.  The echo comes from the code that the TTY task
uses, and the program writes it to its standard output, where it counts as
output and the parent gives it the transport's line ending.

The program must not echo what the parent has already echoed, even if the
session read it raw and put it back.  It therefore remembers which parts of
its input came raw and have not been echoed since.  If the caller has typed
part of a line when the session goes raw, the parent has already edited
that part, and with character echo has echoed it, and then delivers it
raw.  Its answer to the change (`Applied`) says how long that part is, and
the program does not count those bytes among the ones that still need an
echo.  A line can begin in
such a part and end in what the parent edited.  With character echo each of
the two echoes its own part.  With line echo, the one that takes the end of
the line echoes it: the program the whole line, the parent the part it
edited.

The program finds the place of what is put back by counting from the end of
what it has received.  A session that puts back less than it read raw must
therefore put back the end of it.  The node does so when the caller
interrupts a call that is being placed: it drops everything up to the
interrupt and puts back everything after it.

## Problem

A session needs line editing, echo, mode switching, buffer management
and the cooked-to-raw handoff whether it arrives over SSH, telnet, radio
or a WebSocket.  If each transport implemented these itself, the logic
would be duplicated four times, with four sets of buffers to drain in
the right order.  The TTY therefore keeps the terminal discipline, which
does not depend on the transport, apart from the network IO, which does.

## Model

The design follows the Unix TTY model:

- A **physical device** (serial port, TCP socket, SSH channel,
  WebSocket) delivers and accepts raw bytes.
- A **TTY device driver** sits between the device and the
  application.  It handles line editing, echo, mode switching,
  and buffering.  The application reads logical lines (cooked mode)
  or raw bytes (raw mode) without knowing which transport is
  underneath.
- A **pseudoterminal** lets a network-facing process (telnetd, sshd)
  feed one end of a TTY.  To the application on the other end it looks
  the same as a physical terminal.

In our architecture:

```
Network ──[mpsc channel]──→ TTY task ──[NetworkHandle.write()]──→ Network
                                ↑
Session ──[TtyReader/TtyWriter]→
```

Three actors, three handles:

1. **Network** (transport) holds the sending half of an mpsc
   channel.  It pushes received bytes into the channel, and the TTY
   pulls from it when processing reads.  The channel is bounded, so
   there is backpressure: the sender awaits if the TTY is slow to
   consume.
2. **TTY task** owns all line discipline state: the line buffer,
   mode, echo policy.  It holds a `NetworkHandle` to send echo and
   output to the transport.  It pulls input bytes from the network
   channel on demand.
3. **Session** (application) holds a split handle pair:
   - `TtyReader`: unique owner, provides `read(&mut self)`.
     Only one read may be outstanding at a time.
   - `TtyWriter`: cloneable, provides `write_str`, `write_text`,
     `write`, `set_mode`, `set_echo`, `set_keys`, `apply`, `settings`,
     `flush`.
     The session can write (prompts, mode changes) while a read is
     pending.

The split mirrors Unix's separation of read/write on file descriptors
and Tokio's `io::split()`.  The two halves enforce different borrowing
constraints at compile time.

The reader and writer share the command channel.  Read requests go on a
separate channel, on which only the reader sends.  Between reads, the
task handles waiting commands before it accepts a read request.  If the
reader sends an `unread` and then a `read`, the bytes are therefore in
the buffer when that read starts.  During a read, the task polls only
the command and network channels, so a second read cannot start inside
the first.  If a read future is dropped, the reader keeps its reply
receiver, and the next call to `read` resumes that read instead of
sending another.

Input is read in the order in which it was typed, whatever read is
pending when the session puts bytes back or changes the mode.  A read that
was dropped may by then have taken bytes that arrived after the ones that
are put back.  `unread` therefore withdraws such a read before it sends
the bytes.  It closes the reply channel, and if the TTY has already
answered, what it answered goes back to the TTY behind the bytes that the
session puts back.  If the TTY has not answered, it finds the channel
closed, stops the read, and keeps for the next read anything that the
read had taken.  When a session that has read raw goes back to cooked,
`Tty` puts back what the session returned to it before it sends the
change of mode, so that no input is edited ahead of those bytes.

A line that was edited and then put back is edited again, and so is echoed
again.  This happens if the session puts back something it read before
that line, or puts back the line itself.  No session of ours does either.

Line editing (backspace, ^U, ^W, tab expansion, finding the end of a
line) is the TTY's cooked-mode behavior and is implemented directly in
the task.

## TTY State

The TTY task owns:

- **`line_buf: Vec<u8>`**: the line that a cooked read is editing, that
  is, the bytes it has removed from `input` and processed.  It persists
  across mode transitions.  On a cooked → raw transition, a partial line
  is drained as raw data.  An `unread` returns it to `input`, behind the
  bytes that are put back, because they were typed before it.
- **`input: BytesMut`**: received bytes that no read has consumed,
  exactly as they arrived.  Input is processed **on demand**.  A cooked
  read removes and edits bytes only up to the CR, LF or key that ends its
  own line.  A raw read returns them unchanged.  Bytes after a completed line
  are not edited, echoed or discarded until a later read consumes them.
  **A mode switch never discards input**.  It changes only how the next
  read processes it, so a command line and the binary data that the
  command starts can arrive in one frame.
- **`taken_since_cr: Option<usize>`**: how many bytes raw reads have
  taken since the CR that ended the last cooked line, or `None` if there
  is no such CR or a cooked read has taken another byte since.  While it
  is zero, an LF that a cooked read takes is the second half of a CR LF
  pair (see Line Editing).
- **`mode: Mode`**: cooked or raw.
- **`echo: Option<EchoPolicy>`**: character, line, or none.
- **`line_ending: LineEnding`**: output line ending convention (fixed
  per transport, set at construction).
- **`charset: Charset`**: ASCII or UTF-8, the character set in which the
  line editor interprets `line_buf` (see Encoding).  It is ASCII unless
  the session changes it.
- **`keys: Keys`**: the keys that end a cooked read at once (§ Keys That
  End a Read).  There are none unless the session asks for them.
- **`feed_rx: mpsc::Receiver<Bytes>`**: input from the network.
  The TTY pulls from this when it needs more data.
- **`cmd_rx: mpsc::Receiver<Cmd>`**: commands from the session.
- **`read_rx: mpsc::Receiver<ReadRequest>`**: reads from the reader, one
  at a time.
- **`network: impl NetworkHandle`**: output to the transport.

There is no ring buffer, because the mpsc channel is the input buffer.
The channel's bounded capacity provides backpressure: if the session is
slow to read, the transport's sends will await.

## Terminal Mode

```rust
pub enum Mode {
    /// Line editing active.  `read` returns `Read::Line(Bytes)`
    /// when CR or LF completes a line.  Output via `write_str` has
    /// line-ending conversion applied.
    Cooked,
    /// Pass-through.  `read` returns `Read::Raw(Bytes)` with
    /// whatever bytes are available.  No echo, no line editing,
    /// no output conversion.
    Raw,
}
```

The mode determines what `read` returns, whether echo is generated, and
whether output is converted.  The caller does not choose the kind of
read, because it follows from the mode.

When the session switches mode, the TTY also notifies the
`NetworkHandle` via `set_mode`.  This allows transports to adjust their
behavior (e.g., telnet option renegotiation, SSH handler-side echo
suppression).  The TTY runs on the session's circuit, so its
handle sends the change on the circuit (`Terminal::Binary`) in order
with the data around it.  The code at the telnet or SSH end of the
circuit then applies it to the transport.

### Mode transitions

The TTY's buffers persist across mode transitions:

- **Cooked → raw**: the next raw read drains a partial line in
  `line_buf` first, then `input` (untouched), then pulls new data
  from the channel.
- **Raw → cooked**: the next cooked read edits `input` byte by byte,
  then data from the channel, until a CR or LF completes its line.
- **Raw overflow**: when a raw read receives more bytes than `max_size`,
  the excess stays in `input`, unprocessed, for the next read, whatever
  its mode.

## Echo Policy

```rust
pub enum EchoPolicy {
    /// Echo each character as processed.
    Character,
    /// Echo the complete line when CR or LF is received.
    Line,
}
```

Telnet, SSH and web sessions start with character echo, except that of a
telnet caller that says it echoes its own typing.  No transport starts
with line echo.  A program can ask for it through `Tty`.

`None` (no echo) is used for the radio protocols and for password
input.  A station calling over AX.25, NET/ROM or ROSE echoes its own
typing, as it does at every packet node.  If the TTY echoed it again,
each line would show twice, and a telnet user connected through one node
to another would see it from both.  The session can change the echo
policy at runtime (e.g., suppress echo for password prompts, restore
afterward).

### Character echo

The TTY accumulates the echo for each byte as it edits the line, and
sends it to the network in a single batch once it has processed the
current chunk.

The echo of the CR or LF that ends a line is the configured
`LineEnding`, not a hardcoded `\r\n`, so a line echoed over telnet or
SSH ends in CRLF, as the session's own output does.

### Line echo

Per-character echo is suppressed.  When CR or LF completes a line, the
TTY writes the line, and then the configured line ending, to the
network *before* returning the line to the session.  A line that is read
in parts is echoed one part at a time, with the line ending after the
last.

## Keys That End a Read

```rust
pub enum Keys {
    /// No key ends a read.
    None,
    /// Ctrl-C, Ctrl-D, Ctrl-Z and Ctrl-\, the keys that a Unix terminal
    /// acts on.
    Unix,
}
```

A control character that the line editor has no use for is part of the
line, and the session gets it when CR or LF ends the line.  That is too late
for a user whose call has reached a Unix system, where Ctrl-C is meant for a
command that is running now.  So a session can ask for the keys that a Unix
terminal acts on to end a cooked read at once, much as `VEOL` in termios
names one more character that ends a line.

The read then returns `Read::Key`, which has what was typed on the line
before the key, after editing, and the key.  The two are apart, and apart
from `Read::Line`, because the session must be able to tell a line that the
user ended from one that a key cut short.  The line that the TTY holds is
then empty, so backspace cannot erase what went with the key.  The key is
not echoed.

The set is one of two and not a list of characters, because a list could
name CR or backspace, which the editor needs for itself.  ESC is not in the
set.  A terminal sends an arrow key as ESC and more characters, and a read
that ended at the ESC would leave the rest of them in the next line.

`Tty` sets the keys as it sets the mode, by the read that the session asks
for.  `Tty::read_line_or_key` asks the TTY for the Unix keys and returns a
`LineOrKey`.  `Tty::read_line` asks for none, and its result has no case for
a key.  A session therefore cannot leave the keys set for whatever reads
after it.  A read that was given up may already have ended with a key when
the session goes back to `read_line`.  `Tty` then makes what it returned the
start of the next line, where the key would have been if the keys had not
been asked for.

## Session Interface

The TTY returns `Bytes`, not `String`.  It parses line boundaries but
does not validate character encoding, because packet radio can contain
arbitrary byte sequences, and assuming UTF-8 at the TTY layer would be
wrong.  Session parsers should be written in terms of `&[u8]`, not
`&str`.  `Tty::read_line` returns bytes for the same reason.  A session
mode that works on text (the node's and the BBS's command lines) decodes
what it reads explicitly.  The gateway and a spawned program pass the
bytes through.

```rust
pub enum Read {
    /// Complete line, extracted in cooked mode (without terminator).
    Line(Bytes),
    /// The next `max_size` bytes of a line that goes on after them.
    Part(Bytes),
    /// What was typed before one of the session's `Keys`, and the key.
    Key { typed: Bytes, key: u8 },
    /// Raw bytes, returned in raw mode.
    Raw(Bytes),
}

pub enum Error {
    Disconnected,
}

impl TtyReader {
    /// Read from the TTY.
    ///
    /// In cooked mode, pends until CR or LF completes a line; returns
    /// `Read::Line` with the line content (without terminator), or
    /// `Read::Key` if a key completes it.  A line longer than
    /// `max_size` comes in `Read::Part`s of that length, and then a
    /// `Read::Line` with the rest.
    ///
    /// In raw mode, pends until at least one byte is available;
    /// returns `Read::Raw` with up to `max_size` bytes.
    ///
    /// Takes `&mut self` — only one read may be outstanding.
    async fn read(&mut self, max_size: usize)
        -> Result<Read, Error>;

    /// Push bytes back for the next read.
    ///
    /// Used for protocol detection and mode transitions where
    /// the session reads bytes, then decides they belong to a
    /// different handler.  The bytes go back into `input`, in front:
    /// a cooked read edits them, a raw read returns them as they
    /// are.  A line pushed back is terminated as input is, with CR
    /// or LF.
    async fn unread(&mut self, bytes: Bytes)
        -> Result<(), Error>;
}

impl TtyWriter {
    /// Write text.  In cooked mode, line-ending conversion is
    /// applied (LF → transport convention).  In raw mode, sent
    /// as-is.
    async fn write_str(&self, text: &str) -> Result<(), Error>;

    /// Write text that is already bytes, converted as `write_str`
    /// converts it.
    async fn write_text(&self, data: Bytes) -> Result<(), Error>;

    /// Write raw bytes.  No conversion regardless of mode.
    async fn write(&self, data: Bytes) -> Result<(), Error>;

    /// Switch terminal mode.  Also calls `NetworkHandle::set_mode`.
    async fn set_mode(&self, mode: Mode) -> Result<(), Error>;

    /// Change echo policy.
    async fn set_echo(&self, echo: Option<EchoPolicy>)
        -> Result<(), Error>;

    /// Change which keys end a cooked read at once.
    async fn set_keys(&self, keys: Keys) -> Result<(), Error>;

    /// Change the mode, the echo policy, the character set or the keys,
    /// and return how many bytes of input had been read before the change,
    /// and how many the line being edited held.
    async fn apply(&self, change: Change) -> Result<Applied, Error>;

    /// The mode, echo policy, line ending and character set now in
    /// force, and how many bytes of input have been read.
    async fn settings(&self) -> Result<Settings, Error>;

    /// Flush buffered output.
    async fn flush(&self) -> Result<(), Error>;
}
```

`apply` and `settings` are what the spawning program uses to answer `Tty`
requests.  The count of input bytes tells the program which of the
bytes it has been given were read before the change took effect.

The main decision in this API is the `TtyReader` / `TtyWriter` split.
Because the writer is cloneable and the reader is unique, the
session can concurrently:

- Hold a `&mut` reader borrow (awaiting `read`)
- Send writes, mode changes, echo changes through the writer

Without the split, `&mut self` on `read` would prevent all other method
calls while a read is pending, and the inline command handling path
(§ Inline Command Handling below) would not be reachable.

### A Line That Is Too Long

How long a line may be depends on what it is for.  A command of 5000
bytes is a mistake, but a paragraph of that length in a message is not,
and only the session knows which of the two it is reading.  The TTY
therefore discards nothing.  When the line it is editing holds `max_size`
bytes and another arrives, it returns those bytes as `Read::Part` and
goes on with the rest, and the CR or LF ends the line with a
`Read::Line`.  The TTY never holds more than `max_size` bytes of a line,
whatever its length.  The bytes in a part are no longer the TTY's, so
backspace, ^W and ^U act only on what was typed after them.

The session's `Tty` puts the parts together and applies the limit.
`Tty::read_line` allows `MAX_LINE`, 4096 bytes, and
`Tty::read_line_within` allows what its caller says.  Both return
`Typed::Line` or `Typed::TooLong`.  A line that is too long is not an
error, because the caller is still there and the TTY can go on.  Nor is a
part of it taken for the whole, because the end of a pasted paragraph
could be a command.  `Tty` keeps no more of a line than the limit and
one byte, and returns `Typed::TooLong` once the line has ended.  A
session that reads a command tells the caller, with the text in
`LINE_TOO_LONG`, that the line was not taken, and reads the next one.

`Tty::read_line_or_key` has the limit of `read_line`.  A key can end a line
of exactly that length, as CR can.  If the line is longer, the key is
refused with it, and the caller, who is told so, can press the key again.

The program that runs the TTY for a spawned program cannot know what the
spawned program is reading, so it has no limit.  It writes each part to
the spawned program as it is, a key straight after what was typed before
it, and a line with its line feed.  The spawned
program's own `Tty` applies the limit, and a spawned program that reads
its standard input itself gets the whole line.

## Network Interface

```rust
pub trait NetworkHandle: Send + 'static {
    /// Write bytes to the network (echo, output).
    async fn write(&mut self, data: &[u8]);

    /// Flush buffered output.
    async fn flush(&mut self, done: oneshot::Sender<()>);

    /// Notify the transport of a raw/cooked mode change.
    async fn set_mode(&mut self, mode: Mode);
}
```

The `NetworkHandle` is async because writing to a circuit is an
asynchronous operation.  Every session reaches the program that runs its
TTY as a circuit, whatever its transport, so there is one
implementation, `Network` in `stationd/session/src/tty/network.rs`.  The
transports differ only in how long it holds output (§ Output Buffering
below).  `stationd_session::tty::attach` puts a TTY on a circuit, and
every program that runs one calls it.

## Processing Flow

### Read (cooked mode)

1. Session calls `reader.read(max_size)`.
2. TTY task receives the read command.
3. Enter read loop:
   a. Take bytes from `input` one at a time through line editing
      (backspace, ^U, ^W, tab, CR, LF, NUL stripping), accumulating
      echo.  **Stop at the CR, LF or key that completes the line**.  The
      bytes after it belong to later reads and stay in `input`,
      unprocessed.  Send the echo for the bytes taken (character
      mode).  If a line completed, return it (echoing it in line
      mode).
   b. Before a byte would make `line_buf` longer than `max_size`, leave
      it in `input` and return the bytes of `line_buf` as `Read::Part`
      (§ A Line That Is Too Long).
   c. If `input` is empty and the line is not complete, `select!` on
      the command channel (biased first) and the network channel:
      - **Session command** (checked first, because it is rare
        and time-sensitive): handle inline (write, set_mode,
        set_echo, set_keys, flush).  Loop back to (a), or go on as a raw
        read if the mode changed to raw.
      - **Network data**: append it to `input`, unprocessed.
        Loop back to (a).
      - **Channel closed**: return `Error::Disconnected`.

### Read (raw mode)

1. Session calls `reader.read(max_size)`.
2. TTY task receives the read command.
3. If `line_buf` holds a partial line (a cooked read began it and the
   mode changed), drain up to `max_size` bytes and return them as
   `Read::Raw(bytes)`.  They arrived before anything in `input`.
4. If `input` has bytes, return up to `max_size` of them unchanged as
   `Read::Raw(bytes)`.
5. `select!` on the command channel (biased first) and the
   network channel:
   - **Session command**: same inline handling as cooked mode.  Loop
     back to (3), or go on as a cooked read if the mode changed to
     cooked.  Bytes put back by an `unread` are therefore returned
     ahead of anything still to arrive.
   - **Network data**: append it to `input` and loop back to (3).  No
     echo, no processing.  If the chunk is empty, the read goes on
     waiting.
   - **Channel closed**: return `Error::Disconnected`.

### Write

1. Session calls `writer.write_str(text)`.
2. TTY applies output conversion based on mode:
   - Cooked: convert LF → transport line ending (CRLF, CR, etc.)
     using `Cow`, which borrows when no conversion is needed and
     allocates only when substituting.
   - Raw: no conversion (borrows the original data).
3. Send converted bytes via `NetworkHandle::write()`.
4. The `NetworkHandle` may buffer (radio) or send immediately
   (SSH, telnet, web).

### Inline Command Handling

During a pending read (cooked or raw mode), the TTY remains
responsive to session commands via `select!`.  The command branch
is biased (checked first) because commands are rare and
time-sensitive:

- **`write` / `write_str`**: forwarded to the network immediately.
  (The session might write a prompt while waiting for input.)
- **`set_mode`**: mode changes take effect on the next loop
  iteration, where the read takes its input as the new mode says.
- **`set_echo`** and **`set_keys`**: take effect immediately.
- **`flush`**: the reply is passed to `NetworkHandle::flush()`, behind
  what was written before it, and the flush fails if the reply is dropped
  without an answer.  The TTY does not wait for the answer.  It goes on
  editing and echoing what the caller types while the caller's connection
  is slow to take the output.

## Output Buffering

On a circuit that came over the air, the `NetworkHandle` holds
output for a short time, so that a burst of small writes goes out in few
packets:

- `write()` adds to what is held.
- `flush()` sends all of it on the circuit at once.  The circuit's
  writer cuts it into packets of the circuit's paclen, which only it
  knows.  The flush is answered when that writer has given packetd all of
  it, and it fails if the circuit ends first.
- If no flush comes, a timer sends what is held.  The delay is
  `station.max_data_wait`, 20 ms by default, counted from the first byte
  held.  Once 4096 bytes are held they are sent without waiting for it.
- When the mode changes, what is held is sent before the change.

The node does not pace output by channel state.  packetd controls
channel access (its p-persistence and RNR), and the node sees
backpressure only through the circuit's flow control.

A typical BBS interaction therefore produces minimal packets:

1. User types "NODES\r" across two radio packets → channel buffers
   both.
2. Session calls `read` → TTY pulls from channel, processes all
   bytes, and returns `Read::Line`.  The caller's own terminal echoed
   the typing.
3. Session generates multi-line output, calls `write_str()` several
   times → `NetworkHandle` buffers.
4. Session calls `flush()` (or timer fires) → `NetworkHandle` sends the
   output on the circuit in one piece, and packetd's client cuts it into
   packets.

Output to telnet, SSH and web sessions is not held: each `write()` is
sent on the circuit at once.  The circuit there is a queue in memory
between the TTY and the code that writes to the caller's connection, so
text on the circuit may not have reached the connection.  `flush()`
therefore goes through the same queue, and is answered when everything
ahead of it has been written to the connection
([session-wiring](session-wiring.md), "Flushing a circuit").

## Line Ending Configuration

The TTY is configured at construction with the transport's output
line ending convention:

| Transport | Output line ending | Rationale                    |
|-----------|--------------------|------------------------------|
| SSH       | CRLF               | RFC 4254 terminal semantics  |
| Telnet    | CRLF               | RFC 854                      |
| Radio     | CR                 | AX.25 convention (bare CR)   |
| WebSocket | LF                 | Browser convention           |

This applies only in cooked mode.  Raw mode sends bytes unmodified.  On
input, the web terminal passes on the text of each message as the client
sent it.  The page sends a line with no line end, so if the text ends in
neither `\r` nor `\n` the web terminal adds a `\r`, which ends a line in
the line editor as it does from a radio caller.  An LF straight after
a `\r` that it added is passed on as `\r`
([http-terminal](../../webd/design/http-terminal.md)).

## Line Editing (Cooked Mode)

When in cooked mode, the TTY processes input bytes one at a time:

| Byte         | Action                                        |
|--------------|-----------------------------------------------|
| Printable    | Append to `line_buf`.                         |
| BS (0x08)    | Erase last character from `line_buf`.         |
| DEL (0x7F)   | Erase last character from `line_buf`.         |
| ^U (0x15)    | Clear `line_buf`.                             |
| ^W (0x17)    | Erase last word from `line_buf`.              |
| Tab (0x09)   | Append tab to `line_buf`.                     |
| CR (0x0D)    | Append `\n` to `line_buf` (line complete).    |
| LF (0x0A)    | As CR, but ignored straight after a CR.       |
| NUL (0x00)   | Ignored.                                      |
| ^C, ^D, ^Z, ^\ | With `Keys::Unix`, end the read; otherwise append to `line_buf`. |

Callers do not agree on what ends a line.  A terminal and a radio caller
send CR, some programs send CR LF, and an SSH client that has asked for
no pseudo-terminal sends the LF of whatever it was given to read.  Each
of the three ends one line.  The LF of a CR LF pair is dropped by the
cooked read after the one that the CR completed, so the line is returned
without waiting to see what follows the CR, and the pair may be split
between two chunks.  An LF that follows anything else, another LF
included, ends a line of its own, which is empty if nothing came before
it.

The LF of a pair is dropped only if it is the first byte taken after the
CR.  A raw read returns that LF as data, as it returns every other byte,
and the next LF then ends a line.  `unread` undoes the taking of the
bytes it puts back.  If a session reads the LF raw and puts it back, as
the node does with what a caller typed while a call was being placed, the
LF is once more the first byte after the CR.

The TTY does not trim trailing whitespace from extracted lines, because
trailing spaces or tabs are content.  The session may strip them if its
protocol requires it, but the TTY preserves what was typed.

Echo is generated per-byte:

| Byte         | Character echo               | Line echo |
|--------------|------------------------------|-----------|
| Printable    | The byte itself.             | None.     |
| BS / DEL     | Backspace-space-backspace ×N | None.     |
|              | (N = visual columns erased). |           |
| ^U           | BSP-SP-BSP × visual width.   | None.     |
| ^W           | BSP-SP-BSP × visual width.   | None.     |
| Tab          | Spaces to next 8-col stop.   | None.     |
| CR or LF     | Configured line ending.      | Line + ending. |
| LF of CR LF  | None.                        | None.     |
| A key that ends the read | None.            | The line, no ending. |

Tab stops are at 8-column boundaries.  Backspace over a tab erases
the correct number of visual columns, not just one.

## Telnet Considerations

The telnet byte stream is interleaved with IAC negotiation.  The
telnet transport strips IAC sequences before sending user data bytes
to the TTY channel.  The telnet protocol handles binary
transparency natively (IAC IAC escapes literal 0xFF), so IAC
processing remains active regardless of TTY mode.

Some IAC commands stand for a key.  A client in character mode sends Ctrl-C
as the octet 0x03.  One in line mode acts on its user's keys itself, and
sends IAC IP (interrupt process) for the interrupt key.  `telnet` passes on
the key's octet for each such command, in the place where the command came,
so the session treats both clients alike.

| Command | Octet | Key |
|---------|-------|-----|
| IP (interrupt process) | 0x03 | Ctrl-C |
| EOF (end of file) | 0x04 | Ctrl-D |
| SUSP (suspend) | 0x1A | Ctrl-Z |
| ABORT, BRK (break) | 0x1C | Ctrl-\ |
| EC (erase character) | 0x08 | Backspace |
| EL (erase line) | 0x15 | Ctrl-U |

The octet is passed on in binary too, because the node watches for the
interrupt in raw mode while it places a call.  At the login prompt it is part
of the line, as it is from a client in character mode.  The other commands
that carry no option (NOP, AYT and the like) are dropped.

A client commonly follows IP with the Synch of RFC 854: IAC DM (data mark),
with the DM octet sent as TCP urgent data.  TCP delivers an urgent octet
apart from the others unless the program asks for it in line, and `telnet`
would then read the IAC together with whatever was typed next, and lose it.
The connection is therefore set to keep urgent data in line
([handlers](handlers.md)), so `telnet` reads IAC DM whole.  The mark goes no
further than `telnet`.

RFC 854 has the receiver of a Synch discard the data that comes before the
mark and go on obeying the commands, so that an interrupt is not held up by
what was typed ahead of it.  A read of a socket that keeps urgent data in line
stops short of the urgent octet, and poll reports urgent data until that octet
has been read.  After each read `telnet` therefore knows whether what it read
is ahead of a mark, and if it is, `telnet` discards data until it reads a DM
with no more urgent data waiting behind it.  Data is every octet that is not
part of a command, and also a doubled IAC, which stands for one octet of data,
and EC and EL, which edit the data being discarded.  Options are negotiated as
ever, and the other commands in the table reach the program as their octets.
What `telnet` had passed on before the urgent data arrived is not taken back.
A DM that is not sent as urgent data discards nothing.  TLS has no urgent data,
so there is no Synch in a connection over TLS.

After a read that stops at the mark there may be more to read at once, so a
short read does not mean that the socket is empty.  `telnet` waits for the
socket only when a read would block.

A telnet client ends a line with CR LF and sends a bare carriage return
as CR NUL (RFC 854).  `telnet` gives whatever it serves a single CR for
either pair, which is what a line ends with from a radio caller too.  A
program on a pseudo-terminal therefore reads one line for each that the
caller ends, because the terminal turns the CR into a newline, and a
program on a socket reads the CR.  The LF or NUL is dropped even if it
arrives in a later read than its CR, or after the login that the CR
completed.  An LF or NUL that follows no CR is passed on, and such an LF
ends a line at the login prompt and in cooked mode.

An LF straight after a CR LF or CR NUL pair is a line end of its own.  The
pair reached the line editor as a CR, so the editor would take that LF for
the second half of the pair and drop it.  `telnet` therefore passes the LF
on as a CR, and does the same for each LF that comes straight after that
one.  Any other octet ends the run, and an LF after it is passed on as an
LF again.

When a program puts its TTY in raw mode, `telnet` asks the client to send
binary (RFC 856).  From the client's `WILL BINARY` to its `WONT BINARY`
every octet is passed on as it came, CR LF and CR NUL included.  A client
that does not agree still ends its lines as RFC 854 says, so what it
sends is read that way.

The transport handles telnet option negotiation (WILL/DO ECHO, SGA) and
translates it into `set_echo` calls on the `TtyWriter`.  If a caller
refuses or requests ECHO after its circuit is up, the transport reports
it on the circuit (`Terminal::LocalEcho`).  The program that runs the
TTY reads the circuit, sets the echo policy to none while the caller
echoes its own typing, and sets it back to character echo when the
caller stops.  A mode switch does not change the policy, because raw
reads never echo.

## Password Input

Password prompts use the echo policy, not the terminal mode.  The
session calls `writer.set_echo(None)` before the prompt and restores the
previous echo policy afterward.  The TTY remains in cooked mode, so line
editing still works and only echo is suppressed.

## Encoding

The TTY operates on bytes, not characters.  It does not assume or
validate UTF-8 (or any other encoding).  Packet radio can move arbitrary
byte sequences, so encoding validation is the session's responsibility,
if it needs it at all.

The line editor interprets `line_buf` in the session's character set,
`Config::charset`.  This is ASCII unless the session sets UTF-8, because
the TTY has no other way to know that the far end uses UTF-8.  In ASCII,
BS and DEL erase the last byte and each byte is one column.

In UTF-8, while `line_buf` is valid UTF-8, BS and DEL erase its last
character, however many bytes that is.  Visual columns (for tab echo,
backspace erase, ^U/^W) are then each character's display width, so a
CJK character is two columns.  While `line_buf` is not valid UTF-8, BS
and DEL erase its last byte and each byte is one column.  Either way, an
erase never removes more columns than the line had.

If a line mixes UTF-8 with bytes that are not, the columns echoed may
not match what the caller's terminal shows.  That is acceptable for
packet radio, where input is overwhelmingly 7-bit ASCII.
