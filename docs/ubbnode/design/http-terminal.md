# HTTP Terminal: WebSocket Session Architecture

**Status (2026-10-16).**  The WebSocket terminal is stationd's, as
[session-manager.md](../../stationd/design/session-manager.md) 4.7
says (urf-5l8.9, urf-5l8.10).  stationd's HTTP server serves
`/terminal/` and `/terminal/ws` with the sysop authentication below.
Each WebSocket is a session: `ws_bridge` (`stationd/src/http/ws_io.rs`)
carries it over a circuit to stationd's session manager, which runs
`urf::tty` on it with the web terminal's initial terminal (4.1.1:
`Character` erase, `Lf` line ending) and spawns `ubbnode node` with the
sysop's callsign as `URF_REMOTE_USER` and `http` as `URF_PROTOCOL`.
ubbnode's session reads the terminal on its standard input, as it
does for any other caller; there is no `WsIo` and no `session::Io`
for the WebSocket.  A text message is a line: the bridge turns `\n`
into `\r` and ends the line with `\r`; a binary message is sent as
it is.  The sections below are the design of the in-process terminal
this replaced, kept as a record.

## Problem

`apps/src/http/terminal.rs` (1247 lines) completely bypasses the
session infrastructure.  It has its own session management
(`TerminalSession`, `TerminalSessionManager`), its own command
dispatch (`execute_for_terminal` — 380 lines of winnow parsing
dispatching directly to `StationHandle`), and its own parse
infrastructure duplicated from `node_mode`.

The terminal uses a frameset-based HTML model: an output frame
polls via `<meta http-equiv="refresh" content="2">` and an input
frame POSTs commands.  This is structurally incompatible with
`Session::run()`, which is a persistent async loop that reads
lines and writes output over a bidirectional channel.

The architectural cost:

- **62 unique `StationHandle` method calls** — the single largest
  consumer of the god-handle.
- **Duplicated command parsing** — `ParseError`, `number`,
  `port_num`, `ident`, `freeform_text`, `usage`, `require`, and
  the entire token dispatch table are copied from the node mode.
- **No mode support** — cannot enter BBS, Chat, Gateway, or any
  other mode.  Mode transitions return "not available in web
  terminal" strings.
- **Dead ANSI infrastructure** — `ansi_to_html` (100 lines + 100
  lines of tests) handles escape sequences that no formatter
  produces.  Nothing in the codebase emits ANSI escapes.

## Solution: WebSocket transport

A WebSocket connection is a persistent bidirectional channel —
structurally identical to a TCP stream.  The HTTP terminal becomes
another transport, like telnet or SSH:

1. Browser opens WebSocket to `/terminal/ws`
2. Server authenticates (sysop auth)
3. `State::open(id, sysop, node_id, &mux)` registers the session
4. Wrap the `WebSocket` in a `WsIo` adapter (`impl session::Io`)
5. `Session::new(ws_io, state, maker, Next::Node)` creates the
   session
6. `session.run().await` runs the mode-switching loop
7. `state.close(&mux)` deregisters on disconnect

This is the same flow as telnet (`apps/src/telnet/server.rs`).
The only difference is the transport.

### `WsIo` adapter

`WsIo` implements `session::Io` for axum's `WebSocket` type,
following the same pattern as `telnet::io::Io`:

```rust
pub struct WsIo {
    ws: WebSocket,
    unread_buf: BytesMut,
    line_buf: String,
    raw_mode: bool,
}

impl session::Io for WsIo {
    async fn read_line(&mut self) -> Result<String, tty::Error>;
    async fn send(&mut self, text: &str) -> Result<(), tty::Error>;
    async fn send_raw(&mut self, bytes: &[u8]) -> Result<(), tty::Error>;
    async fn read_raw_bytes(&mut self, buf: &mut [u8]) -> Result<usize, tty::Error>;
    fn set_mode(&mut self, mode: tty::Mode);
    fn unread(&mut self, bytes: &[u8]);
}
```

**Line reading**: The client sends one text message per command
line.  `read_line` returns each `Message::Text` as a line.
Cancel-safe: each `ws.recv()` yields one complete message, so
dropping the future between receives loses no data.

If a message contains embedded newlines (e.g., pasted text),
`read_line` returns the first line and buffers the remainder in
`line_buf`.  Subsequent calls drain `line_buf` before reading
from the WebSocket.  The client JS should split pasted text into
separate messages, but the server handles unsplit messages
defensively.

**Sending**: `send` transmits text as `Message::Text`.  Unlike
telnet, no LF→CRLF conversion — the browser handles display.

**Raw mode**: `send_raw` and `read_raw_bytes` use
`Message::Binary`.  This enables Gateway mode (L4 circuit relay)
and FBB binary protocol at the protocol level.  The initial
browser client does not surface binary data — a `<pre>` tag
cannot display it meaningfully.  If a richer client is needed
(e.g., xterm.js), it can be substituted without changing the
server protocol.  Raw mode is structural support for the `Io`
trait contract, not a day-one feature.

**Cooked mode**: The `Io` trait's cooked mode (echo, backspace,
^W, ^U, line accumulation) is the server's responsibility for
byte-stream transports like telnet.  With WebSocket, the
browser's `<input>` element handles all terminal editing natively.
`set_mode(Mode::Cooked)` is a no-op on the input side — the browser is
always the terminal emulator.  This is a simplification: `WsIo`
has no character-by-character processing, no echo logic, and no
control character handling.

**Unread**: Prepends to `unread_buf`, drained before the next
`ws.recv()`.  Used by mode `suspend()` for buffered data across
mode transitions.

### Client

The browser client is a single HTML page with embedded JavaScript:

- A `<pre>` block for output (appended via WebSocket `onmessage`)
- A text input that sends lines via WebSocket `send()`
- Auto-scroll to bottom on new output, paused when the user
  scrolls up to read history
- Command history via up/down arrow keys (client-side JS array)
- Disconnect indication: `ws.onclose` shows visible state
  ("disconnected") rather than silently going dead
- Pasted multi-line text split into separate messages (one per
  line)

No xterm.js needed — the output is plain text (no ANSI escapes
are emitted).  If ANSI support is added in the future, xterm.js
can be substituted without changing the server.

The client page is served by a GET route (`/terminal/`) that
returns static HTML with embedded JavaScript for the WebSocket
connection.  No frameset, no polling, no META refresh.

**Prompt rendering**: The server sends the prompt (e.g.,
`"cmd> "`) as output text via `send()`.  The prompt appears in
the output `<pre>` area, and the user types in a separate input
field below.  This is visually different from a real terminal
(where the cursor sits after the prompt on the same line) but
matches the UX model of the existing frameset terminal and
LinBPQ's web terminal.

### Authentication

The existing `SysopAuth` extractor validates credentials before
the WebSocket upgrade, same as the current terminal.  The upgrade
handler receives the authenticated identity.

axum's `WebSocketUpgrade` runs during the HTTP upgrade request,
so standard HTTP authentication (Basic auth, cookie) works before
the connection is upgraded.  Once upgraded, the WebSocket
connection persists until disconnect or idle timeout — credential
revocation during an active session takes effect on the next
connection, same as telnet.

### Route structure

```
GET  /terminal/       → static HTML page (client)
GET  /terminal/ws     → WebSocket upgrade → session loop
```

Replaces the current:

```
GET  /terminal/                → frameset page
GET  /terminal/output/{id}    → output frame (polls)
POST /terminal/input           → command submission
```

The old endpoints are not preserved.  No known external consumers
exist — the frameset terminal is a sysop UI, not a programmatic
API.

### Session registration

WebSocket terminal sessions register in the L4 mux session table
via `State::open()`, making them visible in USERS displays —
same as telnet sessions.  The current terminal does not register.

### Deployment note

WebSocket requires explicit support from any reverse proxy
between client and server (e.g., nginx `proxy_set_header
Upgrade`, Apache `mod_proxy_wstunnel`).  The frameset model
works through any HTTP proxy without configuration.  Operators
using a reverse proxy must configure WebSocket passthrough for
the `/terminal/ws` endpoint.

## What goes away

- `TerminalSession` / `TerminalSessionManager` — session lifecycle
  handled by `Session<WsIo>`.
- `execute_for_terminal` (380 lines) — command dispatch handled by
  the node's `TextUi` under `LineMode`.
- All duplicated parse infrastructure (`ParseError`, `number`,
  `port_num`, `ident`, `usage`, `require`, etc.).
- `ansi_to_html` and `build_span_style` (200 lines + tests) — dead
  code; no formatter emits ANSI escapes.
- Frameset HTML, META refresh polling, output ring buffer,
  `SESSION_TIMEOUT_SECS`, `MAX_OUTPUT_LINES`.
- `StationHandle` dependency from terminal.rs — the session uses
  `ModeMaker` which holds decomposed handles.

**Net result**: ~1200 lines deleted, ~150 lines added (WsIo
adapter + client HTML + route handler).

## What stays

- The `/terminal/` route prefix and sysop authentication.
- The conceptual user experience: sysop types commands, sees output.

## What changes for users

- **Real-time output** — no 2-second polling delay.
- **Mode support** — BBS, Chat, Gateway all work (they're just
  modes in the session loop).
- **Session visibility** — terminal sessions appear in USERS
  display.
- **Idle timeout** — inherits session idle timeout infrastructure
  (300s default, configurable).

## Impact on StationHandle decomposition

Terminal.rs is the largest `StationHandle` consumer (62 method
calls).  Eliminating this dependency removes the biggest blocker
to the `StationHandle` → typed handles migration.  After this
change, `StationHandle` is used by:

- `ModeMaker::from_handle()` — the consolidation point, to be
  replaced by direct handle injection.
- HTTP routes (`routes.rs`) — read `SharedState` and counters.
- WebMail — reads store handles.
- Metrics — reads counters.

These remaining consumers are narrower and have clear migration
paths.

## Relationship to other design docs

- [session-modes.md](session-modes.md) — defines `Session<T>`,
  `Mode`, `Io`, `ModeMaker`, `ModeCache`.
- [composable-commands.md](composable-commands.md) — defines the Node controller that
  `NodeMode` wraps.
- [architecture.md](/docs/design/layering.md) — overall system architecture.

## Migration path

1. **Add `WsIo` adapter** — `apps/src/http/ws_io.rs`, implements
   `session::Io` for axum `WebSocket`.
2. **Add WebSocket route handler** — authenticate, create session
   state, wrap in `WsIo`, run `Session::run()`.
3. **Add client HTML page** — minimal JS WebSocket client with
   `<pre>` output, text input, command history, scroll management,
   disconnect indication, and multi-line paste splitting.
4. **Wire into router** — replace terminal sub-router with new
   routes.
5. **Delete old terminal** — `TerminalSession`,
   `TerminalSessionManager`, `execute_for_terminal`,
   `ansi_to_html`, frameset HTML, parse infrastructure.
6. **Update tests** — session-level tests via mock IO (already
   covered by session infrastructure tests); integration test
   for WebSocket terminal session end-to-end.
