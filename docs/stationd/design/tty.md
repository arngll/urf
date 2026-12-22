# TTY — Transport-Agnostic Line Discipline

**Where it runs.**  `urf::tty` runs in stationd, one per `tty` session.
The program stationd spawns controls it through station.v1 `Tty` on
descriptor 3 ([session-manager.md](session-manager.md) 4.1.1).  In the
child, `urf::tty::remote::spawn` gives the session the same `Tty`, a
`TtyReader` and `TtyWriter` over its standard input and output.  It
sends each mode or echo change to stationd through a `Control`, with the
offset of the output written before it.

## Problem

Every transport (SSH, telnet, radio, WebSocket) independently
implements line editing, echo, mode switching, buffer management,
and the cooked-to-raw handoff.  The logic is duplicated across four
`session::Io` implementations, each with its own `line_buf`,
`pending`, and drain ordering.  The `session::Io` trait conflates
two responsibilities: transport-specific network IO and
transport-agnostic terminal discipline.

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
  feed one end of a TTY, and the application on the other end does not
  know the difference.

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
   - `TtyWriter`: cloneable, provides `write_str`, `write`,
     `set_mode`, `set_echo`, `flush`.  The session can write
     (prompts, mode changes) while a read is pending.

The split mirrors Unix's separation of read/write on file
descriptors and Tokio's `io::split()`.  The two halves enforce
different borrowing constraints at compile time.  The reader and writer
share the command channel, and reads go on a channel of their own, which
only the reader sends on.  Between reads the task takes commands ahead
of a read request, so an `unread` the reader sent before a `read` is in
the buffer when that read starts.  During a read the task polls only the
command channel, so no second read can arrive inside one.  If a read
future is dropped, the reader keeps its reply receiver and resumes that
read rather than sending another.

The TTY is the line editor.  Line editing (backspace, ^U, ^W, tab
expansion, CR detection) is the TTY's cooked-mode behavior, implemented
directly in the task, and there is no separate `LineEditor` struct.

## TTY State

The TTY task owns:

- **`line_buf: Vec<u8>`**: the line a cooked read is editing, that is,
  bytes it has taken from `input` and processed.  Persists across mode
  transitions.  On a cooked → raw transition, a partial line is drained
  as raw data.
- **`input: BytesMut`**: received bytes no read has consumed, exactly as
  they arrived.  Input is processed **on demand**.  A cooked read edits
  only the bytes it takes, up to the CR that ends its own line, and a
  raw read takes them untouched.  Bytes behind a completed line are
  never edited, echoed or discarded ahead of the read that wants them.
  **A mode switch never discards input**: it decides only how the next
  read takes it.  A command line and the binary it starts can therefore
  arrive in one frame.
- **`mode: Mode`**: cooked or raw.
- **`echo: Option<EchoPolicy>`**: character, line, or none.
- **`line_ending: LineEnding`**: output line ending convention (fixed
  per transport, set at construction).
- **`charset: Charset`**: ASCII or UTF-8, how the line editor reads
  `line_buf` (see Encoding).  ASCII unless the session says.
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
    /// when CR completes a line.  Output via `write_str` has
    /// line-ending conversion applied.
    Cooked,
    /// Pass-through.  `read` returns `Read::Raw(Bytes)` with
    /// whatever bytes are available.  No echo, no line editing,
    /// no output conversion.
    Raw,
}
```

The mode determines what `read` returns, whether echo is generated, and
whether output is converted.  The caller does not choose which kind of
read it gets, because the TTY decides.

When the session switches mode, the TTY also notifies the
`NetworkHandle` via `set_mode`.  This allows transports to
adjust their behavior (e.g., telnet option renegotiation, SSH
handler-side echo suppression).  The TTY runs in stationd on the
session's circuit, so its handle sends the change on the circuit
(`Terminal::Binary`) in order with the data around it.  The telnet or
SSH end of the circuit carries it to the transport.

### Mode transitions

The TTY's buffers persist across mode transitions:

- **Cooked → raw**: the next raw read drains a partial line in
  `line_buf` first, then `input` (untouched), then pulls new data
  from the channel.
- **Raw → cooked**: the next cooked read edits `input` byte by byte,
  then data from the channel, until a CR completes its line.
- **Raw overflow**: when a raw read receives more bytes than
  `max_size`, the excess stays in `input`, unprocessed, for the
  next read in whichever mode it is.

Nothing has to be flushed, parked or specially handed over.

## Echo Policy

```rust
pub enum EchoPolicy {
    /// Echo each character as processed (SSH, telnet).
    Character,
    /// Echo the complete line when CR is received (the HTTP
    /// terminal, whose browser sends a line at a time).
    Line,
}
```

`None` (no echo) is used for the radio protocols and for password
input.  A station calling over AX.25, NET/ROM or ROSE echoes its own
typing, as it does at every packet node.  If the TTY echoed it again,
each line would show twice, and a telnet user connected through one node
to another would see it from both.  The session can change the echo
policy at runtime (e.g., suppress echo for password prompts, restore
afterward).

### Character echo

As the TTY processes each byte from the channel through line
editing, echo bytes are accumulated and sent to the network in a
single batch after processing all bytes from the current chunk.

CR echo uses the configured `LineEnding`, not a hardcoded `\r\n`, so a
line echoed over telnet or SSH ends in CRLF, as the session's own output
does.

### Line echo

Per-character echo is suppressed.  When CR completes a line, the
TTY sends a `Bytes::clone` of the line content (refcount bump, no
copy) plus the configured line ending to the network *before*
returning the line to the session.

## Session Interface

The TTY returns `Bytes`, not `String`.  It parses line boundaries but
does not validate character encoding, because packet radio can contain
arbitrary byte sequences, and assuming UTF-8 at the TTY layer would be
wrong.  Session parsers should be written in terms of `&[u8]`, not
`&str`.  `Tty::read_line` returns bytes for the same reason.  A mode
that is text (the node's and the BBS's command lines) decodes what it
reads and says so, and the gateway and a spawned program pass the bytes
through.

```rust
pub enum Read {
    /// Complete line, extracted in cooked mode (without terminator).
    Line(Bytes),
    /// Raw bytes, returned in raw mode.
    Raw(Bytes),
}

pub enum ReadError {
    Disconnected,
    LineTooLong,
}

impl TtyReader {
    /// Read from the TTY.
    ///
    /// In cooked mode, pends until CR completes a line; returns
    /// `Read::Line` with the line content (without terminator).
    /// The `max_size` parameter caps the maximum line length; if
    /// exceeded, returns `ReadError::LineTooLong`.
    ///
    /// In raw mode, pends until at least one byte is available;
    /// returns `Read::Raw` with up to `max_size` bytes.
    ///
    /// Takes `&mut self` — only one read may be outstanding.
    async fn read(&mut self, max_size: usize)
        -> Result<Read, ReadError>;

    /// Push bytes back for the next read.
    ///
    /// Used for protocol detection and mode transitions where
    /// the session reads bytes, then decides they belong to a
    /// different handler.  The bytes go back into `input`, in front:
    /// a cooked read edits them, a raw read returns them as they
    /// are.  A line pushed back is terminated as input is, with CR.
    async fn unread(&mut self, bytes: Bytes)
        -> Result<(), ReadError>;
}

impl TtyWriter {
    /// Write text.  In cooked mode, line-ending conversion is
    /// applied (LF → transport convention).  In raw mode, sent
    /// as-is.
    async fn write_str(&self, text: &str)
        -> Result<(), WriteError>;

    /// Write raw bytes.  No conversion regardless of mode.
    async fn write(&self, data: Bytes)
        -> Result<(), WriteError>;

    /// Switch terminal mode.  Also calls `NetworkHandle::set_raw`.
    async fn set_mode(&self, mode: Mode)
        -> Result<(), WriteError>;

    /// Change echo policy.
    async fn set_echo(&self, echo: Option<EchoPolicy>)
        -> Result<(), WriteError>;

    /// Flush buffered output.
    async fn flush(&self) -> Result<(), WriteError>;
}
```

The main decision in this API is the `TtyReader` / `TtyWriter` split.
Because the writer is cloneable and the reader is unique, the
session can concurrently:

- Hold a `&mut` reader borrow (awaiting `read`)
- Send writes, mode changes, echo changes through the writer

Without the split, `&mut self` on `read` would prevent all other method
calls, and the inline command handling path (§ Inline Command Handling
below) would not be reachable.

## Network Interface

```rust
pub trait NetworkHandle: Send + 'static {
    /// Write bytes to the network (echo, output).
    async fn write(&mut self, data: &[u8]);

    /// Flush buffered output.
    async fn flush(&mut self);

    /// Notify the transport of a raw/cooked mode change.
    async fn set_mode(&mut self, mode: Mode);
}
```

The `NetworkHandle` is async because SSH and telnet writes are
asynchronous operations.  Each transport provides its own
implementation of the trait.

## Processing Flow

### Read (cooked mode)

1. Session calls `reader.read(max_size)`.
2. TTY task receives the read command.
3. Enter read loop:
   a. Take bytes from `input` one at a time through line editing
      (backspace, ^U, ^W, tab, CR, NUL/LF stripping), accumulating
      echo.  **Stop at the CR that completes the line**: the bytes
      behind it are not this read's and stay in `input`,
      unprocessed.  Send the echo for the bytes taken (character
      mode).  If a line completed, return it (echoing it in line
      mode).
   b. As each byte is taken, if `line_buf` exceeds `max_size`,
      discard it and return `ReadError::LineTooLong`.
   c. `input` is spent and the line is not done: `select!` on the
      command channel (biased first) and the network channel:
      - **Session command** (checked first, because it is rare
        and time-sensitive): handle inline (write, set_mode,
        set_echo, flush).  If mode changed to raw, break out
        and re-dispatch as a raw read.  Loop back to (a).
      - **Network data**: append it to `input`, unprocessed.
        Loop back to (a).
      - **Channel closed**: return `ReadError::Disconnected`.

### Read (raw mode)

1. Session calls `reader.read(max_size)`.
2. TTY task receives the read command.
3. If `line_buf` holds a partial line (a cooked read began it and
   the mode changed): drain up to `max_size` bytes, return as
   `Read::Raw(bytes)`.  It arrived before anything in `input`.
4. If `input` has bytes: return up to `max_size` of them as
   `Read::Raw(bytes)`, untouched.
5. `select!` on the command channel (biased first) and the
   network channel:
   - **Session command**: same inline handling as cooked mode.
     If mode switches to cooked, re-dispatch as cooked read.
     Otherwise loop back to (3): bytes an `unread` put in front
     are returned ahead of anything still to arrive.
   - **Network data**: return up to `max_size` bytes.  Excess
     bytes stay in `input`.  No echo, no processing.  An empty
     chunk is no data: the read goes on waiting.
   - **Channel closed**: return `ReadError::Disconnected`.

### Write

1. Session calls `writer.write_str(text)`.
2. TTY applies output conversion based on mode:
   - Cooked: convert LF → transport line ending (CRLF, CR, etc.)
     using `Cow`, which borrows when no conversion is needed and
     allocates only when substituting.
   - Raw: no conversion (borrows the original data).
3. Send converted bytes via `NetworkHandle::write()`.
4. The `NetworkHandle` may buffer (radio) or send immediately
   (SSH/telnet).

### Inline Command Handling

During a pending read (cooked or raw mode), the TTY remains
responsive to session commands via `select!`.  The command branch
is biased (checked first) because commands are rare and
time-sensitive:

- **`write` / `write_str`**: forwarded to the network immediately.
  (The session might write a prompt while waiting for input.)
- **`set_mode`**: mode changes take effect on the next loop
  iteration.  If switching modes, the read loop breaks and
  re-dispatches to the appropriate read function.
- **`set_echo`**: takes effect immediately.
- **`flush`**: forwarded to `NetworkHandle::flush()`.

## Output Buffering

The `NetworkHandle` for radio transports implements buffered output:

- `write()` appends to an internal buffer.
- `flush()` sends the buffer contents as one or more AX.25 data
  packets, segmented by paclen.
- A timer auto-flushes after a configurable delay if no explicit
  flush occurs (`station.max_data_wait`, 20 ms unless the station says,
  counted from the first byte held); a full paclen goes at once, and
  a switch of mode sends what is held ahead of the change.

The node does not pace output by channel state.  Channel access belongs
to packetd (its p-persistence and RNR), and the circuit's flow control
is the backpressure the node feels.

A typical BBS interaction therefore produces minimal packets:

1. User types "NODES\r" across two radio packets → channel buffers
   both.
2. Session calls `read` → TTY pulls from channel, processes all
   bytes, and returns `Read::Line`.  The caller's own terminal echoed
   the typing.
3. Session generates multi-line output, calls `write_str()` several
   times → `NetworkHandle` buffers.
4. Session calls `flush()` (or timer fires) → `NetworkHandle`
   segments by paclen, paces by channel conditions.

For SSH/telnet, `flush()` is a no-op and `write()` sends
immediately (TCP Nagle handles coalescing at the transport layer).

## Line Ending Configuration

The TTY is configured at construction with the transport's output
line ending convention:

| Transport | Output line ending | Rationale                    |
|-----------|--------------------|------------------------------|
| SSH       | CRLF               | RFC 4254 terminal semantics  |
| Telnet    | CRLF               | RFC 854                      |
| Radio     | CR                 | AX.25 convention (bare CR)   |
| WebSocket | LF                 | Browser convention           |

This applies only in cooked mode.  Raw mode sends bytes unmodified.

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
| LF (0x0A)    | Ignored.                                      |
| NUL (0x00)   | Ignored.                                      |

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
| CR           | Configured line ending.      | Line + ending. |

Tab stops are at 8-column boundaries.  Backspace over a tab erases
the correct number of visual columns, not just one.

## What This Replaced

Done, 2026-09-19 (usrv-y69): `session::Io` and the `TtyIo` adapter
that stood in for it are gone from the tree, and a session holds a
`Tty` -- the `TtyReader` it alone may read from, and a `TtyWriter`
it can clone out.  `Mode` is no longer generic over an IO type,
because there is one.

The TTY subsumes:

- **`session::Io` trait** -- replaced by `TtyReader` + `TtyWriter`.
  The adapter written to stage the migration, `TtyIo`, collapsed the
  pair behind `&mut self` and so cost the property the split is for;
  it lasted until the sessions moved and went with the trait.
- **`line_edit::LineEditor`** — the line editing logic moves
  directly into the TTY's cooked-mode processing.  No separate
  struct.
- **Per-transport buffers** (`line_buf`, `pending`, `raw_pending`)
  — unified into the TTY's `line_buf`, `input`, and the mpsc
  channel.
- **Per-transport mode switching, drain logic, echo handling** —
  centralized in the TTY task.

Each transport reduces to a thin network adapter:

- **SSH**: handler callback → channel send; `NetworkHandle` wraps
  `SshHandle::data()`.
- **Telnet**: `TelnetEvent::Character` bytes → channel send;
  `NetworkHandle` wraps telnet framed writer.  IAC negotiation
  stays in the telnet transport (the protocol handles binary
  transparency via IAC escaping).
- **Radio**: `SessionEvent::Data` → channel send; `NetworkHandle`
  wraps `CircuitMuxHandle::session_data()` with buffering and
  traffic shaping.
- **WebSocket**: `Message::Text` bytes (browser `\n` converted to
  `\r` for the TTY's CR-based line discipline) → channel send;
  `NetworkHandle` relays TTY output as `Message::Text` via a write
  channel.  Output uses LF line endings (no conversion needed).

## Telnet Considerations

The telnet byte stream is interleaved with IAC negotiation.  The
telnet transport strips IAC sequences before sending user data bytes
to the TTY channel.  The telnet protocol handles binary
transparency natively (IAC IAC escapes literal 0xFF), so IAC
processing remains active regardless of TTY mode.

The transport handles telnet option negotiation (WILL/DO ECHO, SGA) and
translates it into `set_echo` calls on the `TtyWriter`.  If a caller
refuses or requests ECHO after its circuit is up, the transport says so
on the circuit (`Terminal::LocalEcho`).  stationd, reading the circuit,
then sets the echo policy to none while the caller echoes, and back to
character echo when it stops.  The policy the transport sets holds
across raw and cooked.  Raw reads never echo, so a mode switch leaves
the policy alone.

## Password Input

Password prompts use the echo policy, not the terminal mode.  The
session calls `writer.set_echo(None)` before the prompt and restores the
previous echo policy afterward.  The TTY remains in cooked mode, so line
editing still works and only echo is suppressed.

## Encoding

The TTY operates on bytes, not characters.  It does not assume or
validate UTF-8 (or any other encoding).  Packet radio can move arbitrary
byte sequences, so encoding validation is the session's responsibility,
if it needs it at all.  Session parsers should be written in terms of
`&[u8]`, not `&str`.

The line editor reads `line_buf` in the session's character set,
`Config::charset`.  This is ASCII unless the session says UTF-8, because
nothing tells the TTY that the distant end speaks UTF-8.  In ASCII, BS
and DEL erase the last byte and each byte is one column.

In UTF-8, while `line_buf` is valid UTF-8, BS and DEL erase its last
character, however many bytes that is.  Visual columns (for tab echo,
backspace erase, ^U/^W) are then each character's display width, so a
CJK character is two columns.  While `line_buf` is not valid UTF-8, BS
and DEL erase its last byte and each byte is one column.  Either way, an
erase never takes back more columns than the line had.

If a line mixes UTF-8 with bytes that are not, the columns echoed may
not match what the caller's terminal shows.  That is acceptable for
packet radio, where input is overwhelmingly 7-bit ASCII.
