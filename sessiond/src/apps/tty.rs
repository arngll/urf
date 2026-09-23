// SPDX-License-Identifier: MIT

//! Transport-agnostic TTY abstraction.
//!
//! Design: [tty](/docs/design/tty.md)
//!
//! The TTY is a tokio task that sits between a network transport
//! and an application session, playing the role of a Unix TTY device
//! driver.  It handles line editing, echo, mode switching, and output
//! conversion.
//!
//! The transport pushes received bytes into an mpsc channel; the TTY
//! pulls from it when processing reads.  The session interacts via
//! a split handle pair: [`TtyReader`] for reads, [`TtyWriter`] for
//! writes and control.  Echo and output flow back to the transport
//! via [`NetworkHandle`].
//!
//! There is no separate line editor struct — line editing is the
//! TTY's cooked-mode behavior, implemented directly in the task.

use std::borrow::Cow;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};
use unicode_width::UnicodeWidthChar;

/// Column width of a tab stop for visual echo accounting.
const TAB_STOP: usize = 8;

/// Capacity of the command channel (session → TTY).
const CMD_CHANNEL_CAP: usize = 32;

/// Capacity of the feed channel (network → TTY).
const FEED_CHANNEL_CAP: usize = 64;

// ── Public types ─────────────────────────────────────────────────

/// Result of a TTY read operation.
#[derive(Debug, Clone)]
pub(crate) enum Read {
    /// Complete line extracted in cooked mode (without terminator).
    Line(Bytes),
    /// Raw bytes returned in raw mode.
    Raw(Bytes),
}

/// Errors from TTY read operations.
#[derive(Debug)]
pub(crate) enum ReadError {
    /// The underlying transport disconnected.
    Disconnected,
    /// Input line exceeded the maximum length given to `read`.
    LineTooLong,
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected => f.write_str("disconnected"),
            Self::LineTooLong => f.write_str("line too long"),
        }
    }
}

impl std::error::Error for ReadError {}

/// Errors from TTY write operations.
#[derive(Debug)]
pub(crate) enum WriteError {
    /// The underlying transport disconnected.
    Disconnected,
}

/// Why a [`Tty`] read or write did not complete.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error("disconnected")]
    Disconnected,
    #[error("line exceeds maximum length")]
    LineTooLong,
    #[error("the TTY answered {answered:?} when asked for {asked:?}")]
    WrongMode { asked: Mode, answered: Mode },
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("disconnected")
    }
}

impl std::error::Error for WriteError {}

/// Terminal mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Line editing active, output conversion applied.
    Cooked,
    /// Pass-through, no processing, no echo.
    Raw,
}

/// Echo policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EchoPolicy {
    /// Echo each character as processed.
    Character,
    /// Echo the complete line when CR is received.
    Line,
}

/// Output line ending convention (fixed per transport).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineEnding {
    /// CR + LF (SSH, telnet).
    CrLf,
    /// Bare CR (AX.25 / radio).
    Cr,
    /// Bare LF (WebSocket / browser).
    Lf,
}

impl LineEnding {
    fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::CrLf => b"\r\n",
            Self::Cr => b"\r",
            Self::Lf => b"\n",
        }
    }
}

// ── Session handles ─────────────────────────────────────────────

/// Read half of the session's TTY handle.
///
/// Unique owner — only one read may be outstanding at a time,
/// enforced by `&mut self`.
pub(crate) struct TtyReader {
    cmd_tx: mpsc::Sender<Cmd>,
}

/// Write/control half of the session's TTY handle.
///
/// Cloneable — the session can hold a writer while a read is
/// pending on the reader, enabling inline writes (prompts,
/// mode changes) during input.
#[derive(Clone)]
pub(crate) struct TtyWriter {
    cmd_tx: mpsc::Sender<Cmd>,
}

enum Cmd {
    Read {
        max_size: usize,
        reply: oneshot::Sender<Result<Read, ReadError>>,
    },
    Write {
        data: Bytes,
        convert: bool,
    },
    /// Prepend bytes to the line buffer so the next read sees them.
    Unread(Bytes),
    SetMode(Mode),
    SetEcho(Option<EchoPolicy>),
    Flush(oneshot::Sender<()>),
}

impl TtyReader {
    /// Read from the TTY.
    ///
    /// In cooked mode: pends until CR completes a line; returns
    /// `Read::Line`.  `max_size` caps line length.
    ///
    /// In raw mode: pends until at least one byte is available;
    /// returns `Read::Raw` with up to `max_size` bytes.
    pub(crate) async fn read(&mut self, max_size: usize) -> Result<Read, ReadError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::Read { max_size, reply: tx })
            .await
            .map_err(|_| ReadError::Disconnected)?;
        rx.await.map_err(|_| ReadError::Disconnected)?
    }

    /// Push bytes back into the TTY for the next read.
    ///
    /// Used for protocol detection and mode transitions where
    /// the session reads bytes, decides they belong to a different
    /// handler, and needs to return them.  The bytes are prepended
    /// to the line buffer, so the next `read` sees them first.
    pub(crate) async fn unread(&mut self, bytes: Bytes) -> Result<(), WriteError> {
        self.cmd_tx.send(Cmd::Unread(bytes)).await.map_err(|_| WriteError::Disconnected)
    }
}

impl TtyWriter {
    /// Write text with mode-appropriate line ending conversion.
    pub(crate) async fn write_str(&self, text: &str) -> Result<(), WriteError> {
        self.cmd_tx
            .send(Cmd::Write { data: Bytes::copy_from_slice(text.as_bytes()), convert: true })
            .await
            .map_err(|_| WriteError::Disconnected)
    }

    pub(crate) async fn write_text(&self, data: Bytes) -> Result<(), WriteError> {
        self.cmd_tx
            .send(Cmd::Write { data, convert: true })
            .await
            .map_err(|_| WriteError::Disconnected)
    }

    /// Write raw bytes without conversion.
    pub(crate) async fn write(&self, data: Bytes) -> Result<(), WriteError> {
        self.cmd_tx
            .send(Cmd::Write { data, convert: false })
            .await
            .map_err(|_| WriteError::Disconnected)
    }

    /// Switch terminal mode.
    pub(crate) async fn set_mode(&self, mode: Mode) -> Result<(), WriteError> {
        self.cmd_tx.send(Cmd::SetMode(mode)).await.map_err(|_| WriteError::Disconnected)
    }

    /// Change echo policy.
    pub(crate) async fn set_echo(&self, echo: Option<EchoPolicy>) -> Result<(), WriteError> {
        self.cmd_tx.send(Cmd::SetEcho(echo)).await.map_err(|_| WriteError::Disconnected)
    }

    /// Flush buffered output.
    pub(crate) async fn flush(&self) -> Result<(), WriteError> {
        let (reply, done) = oneshot::channel();
        self.cmd_tx.send(Cmd::Flush(reply)).await.map_err(|_| WriteError::Disconnected)?;
        done.await.map_err(|_| WriteError::Disconnected)
    }
}

/// The write half is what a session is told something through: it is
/// cloneable while the read half is uniquely owned, so the notice
/// reaches the terminal while the session waits for a line.
#[async_trait::async_trait]
impl crate::core::sessions::Tell for TtyWriter {
    async fn tell(&self, text: &str) -> bool {
        self.write_str(text).await.is_ok() && self.flush().await.is_ok()
    }
}

// ── Network handle trait ─────────────────────────────────────────

/// Transport-specific output handle.
///
/// The TTY calls `write` for echo and output.  Implementations
/// handle transport-specific concerns (buffering, framing, traffic
/// shaping).
pub(crate) trait NetworkHandle: Send + 'static {
    /// Write bytes to the network (echo, output).
    fn write(&mut self, data: &[u8]) -> impl std::future::Future<Output = ()> + Send;

    /// Flush buffered output.
    fn flush(&mut self) -> impl std::future::Future<Output = ()> + Send;

    /// Notify the transport of a raw/cooked mode change.
    fn set_raw(&mut self, raw: bool);
}

// ── Configuration ────────────────────────────────────────────────

/// Configuration for constructing a TTY.
pub(crate) struct Config {
    /// Initial echo policy.  `None` = no echo.
    pub echo: Option<EchoPolicy>,
    /// Output line ending convention.
    pub line_ending: LineEnding,
    /// Initial terminal mode.
    pub mode: Mode,
}

// ── Spawn ────────────────────────────────────────────────────────

/// Spawn a TTY task.
///
/// Returns the session's read handle, write handle, and the
/// sending half of the input channel.  The transport pushes
/// received bytes into `feed_tx`; the TTY pulls from the
/// receiving half internally.
pub(crate) fn spawn(
    config: Config,
    network: impl NetworkHandle,
) -> (TtyReader, TtyWriter, mpsc::Sender<Bytes>) {
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAP);
    let (feed_tx, feed_rx) = mpsc::channel::<Bytes>(FEED_CHANNEL_CAP);

    tokio::spawn(run(config, network, cmd_rx, feed_rx));

    let reader = TtyReader { cmd_tx: cmd_tx.clone() };
    let writer = TtyWriter { cmd_tx };

    (reader, writer, feed_tx)
}

// ── Task ─────────────────────────────────────────────────────────

/// TTY task main loop.
async fn run(
    config: Config,
    mut network: impl NetworkHandle,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    mut feed_rx: mpsc::Receiver<Bytes>,
) {
    let mut state = TtyState {
        line_buf: Vec::with_capacity(256),
        raw_pending: Vec::new(),
        mode: config.mode,
        echo: config.echo,
        line_ending: config.line_ending,
    };

    loop {
        let Some(cmd) = cmd_rx.recv().await else { break };
        match cmd {
            Cmd::Read { max_size, reply } => {
                if reply.is_closed() {
                    // Caller dropped the read future (cancel-safety).
                    // Skip — the caller will send a new Cmd::Read.
                    continue;
                }
                let mut cur_max = max_size;
                let mut cur_reply = reply;
                loop {
                    match do_read(&mut state, &mut network, &mut feed_rx, &mut cmd_rx, cur_max)
                        .await
                    {
                        ReadOutcome::Done(result) => {
                            let _ = cur_reply.send(result);
                            break;
                        }
                        ReadOutcome::Replaced { max_size, reply } => {
                            // Previous caller canceled; accept replacement.
                            cur_max = max_size;
                            cur_reply = reply;
                        }
                    }
                }
            }
            Cmd::Write { data, convert } => {
                write_to_network(&state, &mut network, &data, convert).await;
            }
            Cmd::Unread(data) => {
                let mut combined = data.to_vec();
                combined.extend_from_slice(&state.line_buf);
                state.line_buf = combined;
            }
            Cmd::SetMode(m) => {
                if state.mode == Mode::Raw && m != Mode::Raw {
                    state.raw_pending.clear();
                }
                state.mode = m;
                network.set_raw(m == Mode::Raw);
            }
            Cmd::SetEcho(e) => {
                state.echo = e;
            }
            Cmd::Flush(done) => {
                network.flush().await;
                let _ = done.send(());
            }
        }
    }
}

/// Write data to the network, optionally converting line endings.
async fn write_to_network(
    state: &TtyState,
    network: &mut impl NetworkHandle,
    data: &[u8],
    convert: bool,
) {
    if convert {
        let out = convert_line_endings(data, state.mode, state.line_ending);
        network.write(&out).await;
    } else {
        network.write(data).await;
    }
}

struct TtyState {
    /// Accumulated line content in cooked mode.  Persists across
    /// mode transitions.
    line_buf: Vec<u8>,
    /// Unconsumed bytes from raw-mode overflow (when a channel
    /// message contained more bytes than `max_size`).  Drained
    /// before pulling from the channel on subsequent raw reads.
    /// Separate from `line_buf` to avoid binary data being
    /// processed through line editing on mode switch.
    raw_pending: Vec<u8>,
    mode: Mode,
    echo: Option<EchoPolicy>,
    line_ending: LineEnding,
}

/// Outcome of a top-level read dispatched by [`run`].
enum ReadOutcome {
    /// The read completed (success or error).
    Done(Result<Read, ReadError>),
    /// The caller canceled the read (dropped the future in a
    /// `tokio::select!`) and a replacement `Cmd::Read` arrived.
    Replaced { max_size: usize, reply: oneshot::Sender<Result<Read, ReadError>> },
}

/// Dispatch a read based on current mode.
///
/// Loops to re-dispatch when an inline mode switch occurs, avoiding
/// mutual recursion between `read_cooked` and `read_raw`.
async fn do_read(
    state: &mut TtyState,
    network: &mut impl NetworkHandle,
    feed_rx: &mut mpsc::Receiver<Bytes>,
    cmd_rx: &mut mpsc::Receiver<Cmd>,
    max_size: usize,
) -> ReadOutcome {
    loop {
        let result = match state.mode {
            Mode::Cooked => read_cooked(state, network, feed_rx, cmd_rx, max_size).await,
            Mode::Raw => read_raw(state, network, feed_rx, cmd_rx, max_size).await,
        };
        match result {
            ReadInner::Done(r) => return ReadOutcome::Done(r),
            ReadInner::ModeChanged => {}
            ReadInner::Replaced { max_size, reply } => {
                return ReadOutcome::Replaced { max_size, reply };
            }
        }
    }
}

/// Internal read result — either a completed read, a signal to
/// re-dispatch due to an inline mode switch, or a replacement read
/// (previous caller canceled via `tokio::select!`).
enum ReadInner {
    Done(Result<Read, ReadError>),
    ModeChanged,
    Replaced { max_size: usize, reply: oneshot::Sender<Result<Read, ReadError>> },
}

// ── Cooked read ──────────────────────────────────────────────────

async fn read_cooked(
    state: &mut TtyState,
    network: &mut impl NetworkHandle,
    feed_rx: &mut mpsc::Receiver<Bytes>,
    cmd_rx: &mut mpsc::Receiver<Cmd>,
    max_size: usize,
) -> ReadInner {
    loop {
        // Check for a complete line already in the buffer.
        if let Some(line) = extract_line(&mut state.line_buf) {
            let line = Bytes::from(line);
            // Line echo: clone (refcount bump) + line ending.
            if matches!(state.echo, Some(EchoPolicy::Line)) {
                network.write(&line).await;
                network.write(state.line_ending.as_bytes()).await;
            }
            return ReadInner::Done(Ok(Read::Line(line)));
        }

        // Line too long?
        if state.line_buf.len() > max_size {
            state.line_buf.clear();
            return ReadInner::Done(Err(ReadError::LineTooLong));
        }

        // Pull more data or handle an interleaved command.
        // Commands are checked first: they are rare and
        // time-sensitive (mode switches, echo changes).
        tokio::select! {
            biased;

            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    return ReadInner::Done(Err(ReadError::Disconnected));
                };
                match handle_inline_cmd(state, network, cmd).await {
                    InlineResult::Continue => {}
                    InlineResult::ModeChanged => return ReadInner::ModeChanged,
                    InlineResult::NewRead { max_size, reply } => {
                        return ReadInner::Replaced { max_size, reply };
                    }
                }
            }

            data = feed_rx.recv() => {
                let Some(data) = data else {
                    return ReadInner::Done(Err(ReadError::Disconnected));
                };
                let echo = process_cooked_chunk(
                    &mut state.line_buf, &data, state.line_ending,
                );
                if matches!(state.echo, Some(EchoPolicy::Character)) && !echo.is_empty() {
                    network.write(&echo).await;
                }
            }
        }
    }
}

/// Process a chunk of bytes through cooked-mode line editing.
///
/// Appends to `line_buf`, handling backspace, ^U, ^W, tab, CR.
/// Returns echo bytes for character-echo mode.
fn process_cooked_chunk(line_buf: &mut Vec<u8>, data: &[u8], line_ending: LineEnding) -> Vec<u8> {
    let mut echo = Vec::with_capacity(data.len() + 4);
    for &byte in data {
        process_byte(line_buf, byte, &mut echo, line_ending);
    }
    echo
}

/// Process a single input byte for line editing.
///
/// Mutates `buf` and appends echo bytes.  On CR, appends `\n` to `buf`
/// as a line-complete sentinel (see [`extract_line`]).
pub(crate) fn process_byte(
    buf: &mut Vec<u8>,
    byte: u8,
    echo: &mut Vec<u8>,
    line_ending: LineEnding,
) {
    match byte {
        // Backspace / DEL — erase last character.
        0x08 | 0x7F => {
            if !buf.is_empty() {
                let old_width = visual_width(buf);
                buf.pop();
                push_erase(echo, old_width - visual_width(buf));
            }
        }
        // Tab — advance to next 8-column stop.
        0x09 => {
            let col = visual_width(buf);
            let next_stop = (col / TAB_STOP + 1) * TAB_STOP;
            buf.push(b'\t');
            echo.extend(std::iter::repeat_n(b' ', next_stop - col));
        }
        // ^U — kill line.
        0x15 => {
            push_erase(echo, visual_width(buf));
            buf.clear();
        }
        // ^W — kill word.
        0x17 => {
            let old_width = visual_width(buf);
            // Strip trailing whitespace, then back to previous whitespace.
            let trimmed =
                buf.len() - buf.iter().rev().take_while(|&&c| c == b' ' || c == b'\t').count();
            let word_start =
                buf[..trimmed].iter().rposition(|&c| c == b' ' || c == b'\t').map_or(0, |p| p + 1);
            buf.truncate(word_start);
            push_erase(echo, old_width - visual_width(buf));
        }
        // CR — line complete.
        0x0D => {
            echo.extend_from_slice(line_ending.as_bytes());
            buf.push(b'\n');
        }
        // LF, NUL — ignore.
        0x0A | 0x00 => {}
        // Everything else — append.
        _ => {
            buf.push(byte);
            echo.push(byte);
        }
    }
}

/// Extract a complete line (delimited by `\n`) from the buffer.
///
/// Returns the line content without the terminator.  Remaining
/// bytes stay in the buffer for subsequent reads.
fn extract_line(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let pos = buf.iter().position(|&b| b == b'\n')?;
    let line = buf[..pos].to_vec();
    buf.drain(..pos + 1);
    Some(line)
}

/// Compute the visual column width of a byte buffer interpreted as UTF-8.
///
/// Tabs advance to the next 8-column boundary.  Characters are measured
/// using their Unicode display width (CJK ideographs count as 2 columns).
/// Invalid UTF-8 sequences and control characters count as 1 column each,
/// matching the replacement-character behavior of most terminals.
fn visual_width(buf: &[u8]) -> usize {
    let mut col = 0;
    match std::str::from_utf8(buf) {
        Ok(s) => {
            for ch in s.chars() {
                if ch == '\t' {
                    col = (col / TAB_STOP + 1) * TAB_STOP;
                } else {
                    col += ch.width().unwrap_or(1);
                }
            }
        }
        // Non-UTF-8 input (rare in packet radio): fall back to byte counting.
        Err(_) => {
            for &b in buf {
                if b == b'\t' {
                    col = (col / TAB_STOP + 1) * TAB_STOP;
                } else {
                    col += 1;
                }
            }
        }
    }
    col
}

/// Append `n` backspace-space-backspace erase sequences.
fn push_erase(echo: &mut Vec<u8>, n: usize) {
    for _ in 0..n {
        echo.extend_from_slice(b"\x08 \x08");
    }
}

// ── Raw read ─────────────────────────────────────────────────────

async fn read_raw(
    state: &mut TtyState,
    network: &mut impl NetworkHandle,
    feed_rx: &mut mpsc::Receiver<Bytes>,
    cmd_rx: &mut mpsc::Receiver<Cmd>,
    max_size: usize,
) -> ReadInner {
    // Drain raw_pending first (overflow from a previous raw read).
    if !state.raw_pending.is_empty() {
        let n = state.raw_pending.len().min(max_size);
        let drained: Vec<u8> = state.raw_pending.drain(..n).collect();
        return ReadInner::Done(Ok(Read::Raw(Bytes::from(drained))));
    }

    // Then drain residual line_buf (cooked → raw transition).
    if !state.line_buf.is_empty() {
        let n = state.line_buf.len().min(max_size);
        let drained: Vec<u8> = state.line_buf.drain(..n).collect();
        return ReadInner::Done(Ok(Read::Raw(Bytes::from(drained))));
    }

    // Pull from the network channel, handling interleaved commands.
    loop {
        tokio::select! {
            biased;

            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    return ReadInner::Done(Err(ReadError::Disconnected));
                };
                match handle_inline_cmd(state, network, cmd).await {
                    InlineResult::Continue => {}
                    InlineResult::ModeChanged => return ReadInner::ModeChanged,
                    InlineResult::NewRead { max_size, reply } => {
                        return ReadInner::Replaced { max_size, reply };
                    }
                }
            }

            data = feed_rx.recv() => {
                let Some(data) = data else {
                    return ReadInner::Done(Err(ReadError::Disconnected));
                };
                let n = data.len().min(max_size);
                if n == data.len() {
                    return ReadInner::Done(Ok(Read::Raw(data)));
                }
                // More data than requested — take what we need,
                // stash the rest in raw_pending (not line_buf).
                let result = data.slice(..n);
                state.raw_pending.extend_from_slice(&data[n..]);
                return ReadInner::Done(Ok(Read::Raw(result)));
            }
        }
    }
}

// ── Inline command handling ──────────────────────────────────────

enum InlineResult {
    Continue,
    ModeChanged,
    /// The previous read was canceled and a new one should replace it.
    NewRead {
        max_size: usize,
        reply: oneshot::Sender<Result<Read, ReadError>>,
    },
}

async fn handle_inline_cmd(
    state: &mut TtyState,
    network: &mut impl NetworkHandle,
    cmd: Cmd,
) -> InlineResult {
    match cmd {
        Cmd::Read { reply, max_size } => {
            // A second read arrived while one is pending.  TtyReader
            // takes &mut self, so this only happens when the previous
            // read's future was dropped (canceled by tokio::select!).
            // Accept the replacement — the old oneshot receiver is
            // already gone, so the current do_read result will be
            // silently discarded.
            InlineResult::NewRead { max_size, reply }
        }
        Cmd::Write { data, convert } => {
            write_to_network(state, network, &data, convert).await;
            InlineResult::Continue
        }
        Cmd::Unread(data) => {
            let mut combined = data.to_vec();
            combined.extend_from_slice(&state.line_buf);
            state.line_buf = combined;
            InlineResult::Continue
        }
        Cmd::SetMode(m) => {
            let was = state.mode;
            state.mode = m;
            network.set_raw(m == Mode::Raw);
            // Clear raw overflow when leaving raw mode — the
            // session is done with raw data.
            if was == Mode::Raw && m != Mode::Raw {
                state.raw_pending.clear();
            }
            if m != was { InlineResult::ModeChanged } else { InlineResult::Continue }
        }
        Cmd::SetEcho(e) => {
            state.echo = e;
            InlineResult::Continue
        }
        Cmd::Flush(done) => {
            network.flush().await;
            let _ = done.send(());
            InlineResult::Continue
        }
    }
}

// ── Output conversion ────────────────────────────────────────────

/// Normalize all line endings in `data` to the configured `ending`.
///
/// Recognizes three input forms — `\r\n`, bare `\r`, bare `\n` — and
/// replaces each with `ending`.  This handles data from any source:
/// internal code uses `\n`, remote nodes (linbpq) send bare `\r`,
/// and config strings may contain `\r\n`.
///
/// Raw mode bypasses all conversion (binary passthrough).  If `data`
/// contains no CR or LF, returns a zero-copy borrow.
fn convert_line_endings<'a>(data: &'a [u8], mode: Mode, ending: LineEnding) -> Cow<'a, [u8]> {
    if mode == Mode::Raw {
        return Cow::Borrowed(data);
    }
    let has_cr = data.contains(&b'\r');
    let has_lf = data.contains(&b'\n');
    if !has_cr && !has_lf {
        return Cow::Borrowed(data);
    }
    // Fast path: data already uses the target ending exclusively.
    match ending {
        LineEnding::Lf if !has_cr => return Cow::Borrowed(data),
        LineEnding::Cr if !has_lf => return Cow::Borrowed(data),
        _ => {}
    }

    let target = ending.as_bytes();
    let mut out = Vec::with_capacity(data.len() + 16);
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\r' => {
                out.extend_from_slice(target);
                // Consume \n after \r (CRLF counts as one newline).
                if data.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
            }
            b'\n' => {
                out.extend_from_slice(target);
            }
            b => out.push(b),
        }
        i += 1;
    }
    Cow::Owned(out)
}

// ── Tty: the session's handle ──────────────────────────────────

/// Maximum line length for `read_line` before the TTY errors.
const MAX_LINE: usize = 4096;

/// What a session holds: the read half, which only it has, and the
/// write half, which it can hand out.
///
/// [`writer`](Tty::writer) is what the split is for: a clone reaches
/// the session while it is blocked in [`read_line`](Tty::read_line).
pub(crate) struct Tty {
    reader: TtyReader,
    writer: TtyWriter,
    /// Whether the session considers itself in raw mode.
    raw: bool,
    /// Whether the TTY is actually in raw mode.
    tty_raw: bool,
    /// Echo policy to restore when leaving raw mode.
    cooked_echo: Option<EchoPolicy>,
    /// Bytes pushed back via [`Tty::unread`].
    unread_buf: Vec<u8>,
}

impl Tty {
    pub(crate) async fn flush(&self) -> Result<(), Error> {
        self.writer.flush().await.map_err(map_write_err)
    }

    /// A clone of the write half, which reaches this session while
    /// it is blocked reading.
    #[cfg(test)]
    pub(crate) fn writer(&self) -> TtyWriter {
        self.writer.clone()
    }

    /// Build one from a TTY reader/writer pair.
    ///
    /// `echo` is the echo policy used in cooked mode; it is saved
    /// and restored across raw/cooked transitions.
    pub(crate) fn new(reader: TtyReader, writer: TtyWriter, echo: Option<EchoPolicy>) -> Self {
        Self {
            reader,
            writer,
            raw: false,
            tty_raw: false,
            cooked_echo: echo,
            unread_buf: Vec::new(),
        }
    }

    /// Sync TTY mode and echo to match `self.raw`.
    async fn sync_mode(&mut self) -> Result<(), Error> {
        if self.raw != self.tty_raw {
            if self.raw {
                self.writer.set_echo(None).await.map_err(map_write_err)?;
                self.writer.set_mode(Mode::Raw).await.map_err(map_write_err)?;
            } else {
                self.writer.set_mode(Mode::Cooked).await.map_err(map_write_err)?;
                self.writer.set_echo(self.cooked_echo).await.map_err(map_write_err)?;
            }
            self.tty_raw = self.raw;
        }
        Ok(())
    }
}

impl Tty {
    pub(crate) async fn read_line(&mut self) -> Result<Bytes, Error> {
        self.raw = false;
        self.sync_mode().await?;

        // Push unread bytes into the TTY so they go through cooked
        // line editing (they were saved by Mode::suspend and may be
        // partial user input).
        if !self.unread_buf.is_empty() {
            let bytes = Bytes::from(std::mem::take(&mut self.unread_buf));
            self.reader.unread(bytes).await.map_err(map_write_err)?;
        }

        let result = self.reader.read(MAX_LINE).await.map_err(map_read_err)?;
        match result {
            Read::Line(bytes) => Ok(bytes),
            Read::Raw(_) => Err(Error::WrongMode { asked: Mode::Cooked, answered: Mode::Raw }),
        }
    }

    pub(crate) async fn send(&mut self, text: &str) -> Result<(), Error> {
        self.sync_mode().await?;
        self.writer.write_str(text).await.map_err(map_write_err)
    }

    pub(crate) async fn send_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.sync_mode().await?;
        self.writer.write_text(Bytes::copy_from_slice(bytes)).await.map_err(map_write_err)
    }

    pub(crate) async fn send_raw(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.sync_mode().await?;
        self.writer.write(Bytes::copy_from_slice(bytes)).await.map_err(map_write_err)
    }

    pub(crate) async fn read_raw_bytes(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        self.raw = true;
        self.sync_mode().await?;

        // Drain local unread buffer first — these are raw bytes
        // that should not go through line editing.
        if !self.unread_buf.is_empty() {
            let n = self.unread_buf.len().min(buf.len());
            buf[..n].copy_from_slice(&self.unread_buf[..n]);
            self.unread_buf.drain(..n);
            return Ok(n);
        }

        let result = self.reader.read(buf.len()).await.map_err(map_read_err)?;
        match result {
            Read::Raw(bytes) => {
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            Read::Line(_) => Err(Error::WrongMode { asked: Mode::Raw, answered: Mode::Cooked }),
        }
    }

    pub(crate) fn set_raw(&mut self, raw: bool) {
        self.raw = raw;
    }

    pub(crate) fn unread(&mut self, bytes: &[u8]) {
        let mut combined = bytes.to_vec();
        combined.append(&mut self.unread_buf);
        self.unread_buf = combined;
    }
}

fn map_read_err(e: ReadError) -> Error {
    match e {
        ReadError::Disconnected => Error::Disconnected,
        ReadError::LineTooLong => Error::LineTooLong,
    }
}

fn map_write_err(e: WriteError) -> Error {
    match e {
        WriteError::Disconnected => Error::Disconnected,
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
