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
mod tests {
    use super::*;

    use std::sync::{Arc, Mutex};

    /// Test network handle that records all writes.
    struct MockNetwork {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
        raw: Arc<Mutex<bool>>,
    }

    type MockWrites = Arc<Mutex<Vec<Vec<u8>>>>;

    impl MockNetwork {
        fn new() -> (Self, MockWrites, Arc<Mutex<bool>>) {
            let writes = Arc::new(Mutex::new(Vec::new()));
            let raw = Arc::new(Mutex::new(false));
            (Self { writes: Arc::clone(&writes), raw: Arc::clone(&raw) }, writes, raw)
        }
    }

    impl NetworkHandle for MockNetwork {
        async fn write(&mut self, data: &[u8]) {
            self.writes.lock().unwrap().push(data.to_vec());
        }
        async fn flush(&mut self) {}
        fn set_raw(&mut self, raw: bool) {
            *self.raw.lock().unwrap() = raw;
        }
    }

    /// Collect all written bytes into a single Vec.
    fn all_writes(writes: &Arc<Mutex<Vec<Vec<u8>>>>) -> Vec<u8> {
        writes.lock().unwrap().iter().flatten().copied().collect()
    }

    #[tokio::test]
    async fn cooked_simple_line() {
        let (net, writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) = spawn(
            Config {
                echo: Some(EchoPolicy::Character),
                line_ending: LineEnding::CrLf,
                mode: Mode::Cooked,
            },
            net,
        );

        feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
            Read::Raw(_) => panic!("expected Line"),
        }

        // Character echo: "hello" + CRLF (configured line ending).
        assert_eq!(all_writes(&writes), b"hello\r\n");
    }

    #[tokio::test]
    async fn cooked_backspace() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        feed_tx.send(Bytes::from_static(b"hellp\x08o\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[tokio::test]
    async fn cooked_ctrl_u() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        feed_tx.send(Bytes::from_static(b"junk\x15nodes\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"nodes"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[tokio::test]
    async fn cooked_multi_chunk_line() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Line split across two chunks (e.g., two radio packets).
        feed_tx.send(Bytes::from_static(b"hel")).await.unwrap();
        feed_tx.send(Bytes::from_static(b"lo\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[tokio::test]
    async fn raw_read() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

        feed_tx.send(Bytes::from_static(b"\x01\x02\x03")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"\x01\x02\x03"),
            Read::Line(_) => panic!("expected Raw"),
        }
    }

    #[tokio::test]
    async fn raw_read_max_size() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

        feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
        // Read only 3 bytes.
        let result = reader.read(3).await.unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"abc"),
            Read::Line(_) => panic!("expected Raw"),
        }

        // The remaining 5 bytes are in raw_pending.
        let result = reader.read(10).await.unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"defgh"),
            Read::Line(_) => panic!("expected Raw"),
        }
    }

    #[tokio::test]
    async fn line_echo_mode() {
        let (net, writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) = spawn(
            Config {
                echo: Some(EchoPolicy::Line),
                line_ending: LineEnding::Cr,
                mode: Mode::Cooked,
            },
            net,
        );

        feed_tx.send(Bytes::from_static(b"nodes\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"nodes"),
            Read::Raw(_) => panic!("expected Line"),
        }

        // Line echo: "nodes" + CR (transport convention).
        assert_eq!(all_writes(&writes), b"nodes\r");
    }

    #[tokio::test]
    async fn no_echo_mode() {
        let (net, writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        feed_tx.send(Bytes::from_static(b"secret\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"secret"),
            Read::Raw(_) => panic!("expected Line"),
        }

        // No echo.
        let w = writes.lock().unwrap();
        assert!(w.is_empty());
    }

    #[tokio::test]
    async fn write_str_converts_line_endings() {
        let (net, writes, _raw) = MockNetwork::new();
        let (_reader, writer, _feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        writer.write_str("hello\nworld\n").await.unwrap();
        // Let the task process.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        assert_eq!(all_writes(&writes), b"hello\r\nworld\r\n");
    }

    #[tokio::test]
    async fn cooked_to_raw_drains_line_buf() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

        // In raw mode, data comes from channel directly.
        feed_tx.send(Bytes::from_static(b"partial")).await.unwrap();
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"partial"),
            Read::Line(_) => panic!("expected Raw"),
        }
    }

    #[tokio::test]
    async fn nul_and_lf_stripped() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        feed_tx.send(Bytes::from_static(b"a\x00b\nc\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"abc"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[tokio::test]
    async fn line_too_long() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Send 24 bytes, read with max_size 10.
        feed_tx.send(Bytes::from_static(b"this line is way too long")).await.unwrap();
        let result = reader.read(10).await;

        assert!(matches!(result, Err(ReadError::LineTooLong)));
    }

    #[tokio::test]
    async fn escape_sequences_pass_through() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Escape sequences (arrow keys) are just bytes — they
        // pass through and accumulate.  ^U clears them all.
        feed_tx.send(Bytes::from_static(b"info\x1b[A\x15nodes\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();

        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"nodes"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[tokio::test]
    async fn inline_write_during_read() {
        let (net, writes, _raw) = MockNetwork::new();
        let (mut reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Start a read in a background task.
        let read_handle = tokio::spawn(async move { reader.read(4096).await });

        // Yield to let the read start.
        tokio::task::yield_now().await;

        // Writer is independent — can send while read is pending.
        writer.write_str("prompt> ").await.unwrap();

        // Now complete the read by feeding data.
        feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();

        let result = read_handle.await.unwrap().unwrap();
        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
            Read::Raw(_) => panic!("expected Line"),
        }

        // The prompt was written to the network.
        let w = all_writes(&writes);
        assert!(w.starts_with(b"prompt> "));
    }

    #[tokio::test]
    async fn inline_write_during_raw_read() {
        let (net, writes, _raw) = MockNetwork::new();
        let (mut reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

        // Start a raw read in a background task.
        let read_handle = tokio::spawn(async move { reader.read(4096).await });

        // Yield to let the read start.
        tokio::task::yield_now().await;

        // Write during raw read — should work now.
        writer.write(Bytes::from_static(b"\x06")).await.unwrap();

        // Complete the read.
        feed_tx.send(Bytes::from_static(b"\x01\x02")).await.unwrap();

        let result = read_handle.await.unwrap().unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"\x01\x02"),
            Read::Line(_) => panic!("expected Raw"),
        }

        // The inline write reached the network.
        let w = all_writes(&writes);
        assert_eq!(&w, b"\x06");
    }

    #[tokio::test]
    async fn mode_switch_notifies_network() {
        let (net, _writes, raw) = MockNetwork::new();
        let (_reader, writer, _feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        assert!(!*raw.lock().unwrap());
        writer.set_mode(Mode::Raw).await.unwrap();
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert!(*raw.lock().unwrap());
    }

    #[tokio::test]
    async fn cr_echo_uses_configured_line_ending() {
        let (net, writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) = spawn(
            Config {
                echo: Some(EchoPolicy::Character),
                line_ending: LineEnding::Cr,
                mode: Mode::Cooked,
            },
            net,
        );

        feed_tx.send(Bytes::from_static(b"ok\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"ok"),
            Read::Raw(_) => panic!("expected Line"),
        }

        // CR echo should be bare CR (radio convention), not CRLF.
        assert_eq!(all_writes(&writes), b"ok\r");
    }

    #[tokio::test]
    async fn extract_line_preserves_trailing_whitespace() {
        let mut buf = b"hello \t\nmore".to_vec();
        let line = extract_line(&mut buf).unwrap();
        // Trailing whitespace is content, not trimmed.
        assert_eq!(&line, b"hello \t");
        assert_eq!(&buf, b"more");
    }

    #[tokio::test]
    async fn raw_overflow_separate_from_line_buf() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

        // Send 8 bytes, read only 3 — rest goes to raw_pending.
        feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
        let result = reader.read(3).await.unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"abc"),
            Read::Line(_) => panic!("expected Raw"),
        }

        // Switch to cooked. The 5 raw_pending bytes should be
        // drained as raw before the mode takes effect for reads.
        // But actually — raw_pending is only drained in raw reads.
        // After switching to cooked, the next read is cooked, and
        // raw_pending is not consulted.  This is correct: the mode
        // switch means the session is done with raw data.  Any
        // leftover raw_pending is stale.
        //
        // For this test, read the remaining raw bytes first.
        let result = reader.read(10).await.unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"defgh"),
            Read::Line(_) => panic!("expected Raw"),
        }

        // Now switch to cooked and verify clean state.
        writer.set_mode(Mode::Cooked).await.unwrap();
        tokio::task::yield_now().await;

        feed_tx.send(Bytes::from_static(b"test\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"test"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[test]
    fn visual_width_plain() {
        assert_eq!(visual_width(b"hello"), 5);
    }

    #[test]
    fn visual_width_tab_at_zero() {
        assert_eq!(visual_width(b"\t"), 8);
    }

    #[test]
    fn visual_width_tab_after_text() {
        assert_eq!(visual_width(b"ab\t"), 8);
    }

    #[test]
    fn visual_width_tab_at_boundary() {
        assert_eq!(visual_width(b"12345678\t"), 16);
    }

    #[test]
    fn visual_width_multibyte_utf8() {
        // U+00E9 "e with accent" is 2 bytes in UTF-8 but 1 column wide.
        assert_eq!(visual_width("caf\u{00E9}".as_bytes()), 4);
    }

    #[test]
    fn visual_width_cjk_wide() {
        // U+4E16 "world" (CJK) is 3 bytes in UTF-8 but 2 columns wide.
        assert_eq!(visual_width("\u{4E16}".as_bytes()), 2);
    }

    #[test]
    fn visual_width_mixed_ascii_and_utf8() {
        // "hi" (2 cols) + U+4E16 (2 cols) + tab from col 4 -> 8 = 8.
        assert_eq!(visual_width("hi\u{4E16}\t".as_bytes()), 8);
    }

    #[test]
    fn visual_width_invalid_utf8_fallback() {
        // Invalid UTF-8: each byte counts as 1 column.
        assert_eq!(visual_width(&[0xFF, 0xFE, 0x61]), 3);
    }

    #[test]
    fn extract_line_basic() {
        let mut buf = b"hello\nworld".to_vec();
        let line = extract_line(&mut buf).unwrap();
        assert_eq!(&line, b"hello");
        assert_eq!(&buf, b"world");
    }

    #[test]
    fn extract_line_none_when_incomplete() {
        let mut buf = b"partial".to_vec();
        assert!(extract_line(&mut buf).is_none());
    }

    #[test]
    fn process_byte_backspace() {
        let mut buf = b"ab".to_vec();
        let mut echo = Vec::new();
        process_byte(&mut buf, 0x08, &mut echo, LineEnding::CrLf);
        assert_eq!(&buf, b"a");
        assert_eq!(&echo, b"\x08 \x08");
    }

    #[test]
    fn process_byte_ctrl_u() {
        let mut buf = b"hello".to_vec();
        let mut echo = Vec::new();
        process_byte(&mut buf, 0x15, &mut echo, LineEnding::CrLf);
        assert!(buf.is_empty());
        assert_eq!(echo.len(), 15); // 5 chars × 3 bytes each
    }

    #[test]
    fn process_byte_cr_appends_newline() {
        let mut buf = b"line".to_vec();
        let mut echo = Vec::new();
        process_byte(&mut buf, 0x0D, &mut echo, LineEnding::CrLf);
        assert_eq!(&buf, b"line\n");
        assert_eq!(&echo, b"\r\n");
    }

    #[test]
    fn process_byte_cr_echo_bare_cr() {
        let mut buf = b"line".to_vec();
        let mut echo = Vec::new();
        process_byte(&mut buf, 0x0D, &mut echo, LineEnding::Cr);
        assert_eq!(&buf, b"line\n");
        assert_eq!(&echo, b"\r");
    }

    #[test]
    fn process_byte_tab_echo() {
        let mut buf = b"ab".to_vec();
        let mut echo = Vec::new();
        process_byte(&mut buf, 0x09, &mut echo, LineEnding::CrLf);
        assert_eq!(&buf, b"ab\t");
        // "ab" is column 2, next tab stop is 8 → 6 spaces.
        assert_eq!(echo.len(), 6);
        assert!(echo.iter().all(|&b| b == b' '));
    }

    #[test]
    fn convert_line_endings_crlf() {
        let out = convert_line_endings(b"a\nb\n", Mode::Cooked, LineEnding::CrLf);
        assert_eq!(&*out, b"a\r\nb\r\n");
    }

    #[test]
    fn convert_line_endings_cr() {
        let out = convert_line_endings(b"a\nb\n", Mode::Cooked, LineEnding::Cr);
        assert_eq!(&*out, b"a\rb\r");
    }

    #[test]
    fn convert_line_endings_lf_borrows() {
        let data = b"a\nb\n";
        let out = convert_line_endings(data, Mode::Cooked, LineEnding::Lf);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(&*out, b"a\nb\n");
    }

    #[test]
    fn convert_line_endings_raw_mode_borrows() {
        let data = b"a\nb\n";
        let out = convert_line_endings(data, Mode::Raw, LineEnding::CrLf);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(&*out, b"a\nb\n");
    }

    #[test]
    fn convert_line_endings_no_lf_borrows() {
        let data = b"no newlines here";
        let out = convert_line_endings(data, Mode::Cooked, LineEnding::CrLf);
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    /// Bare CR from a remote node must be normalized to CRLF for telnet.
    #[test]
    fn convert_bare_cr_to_crlf() {
        let out = convert_line_endings(b"a\rb\r", Mode::Cooked, LineEnding::CrLf);
        assert_eq!(&*out, b"a\r\nb\r\n");
    }

    /// CRLF input should pass through as-is in CrLf mode (no doubling).
    #[test]
    fn convert_crlf_passthrough() {
        let out = convert_line_endings(b"a\r\nb\r\n", Mode::Cooked, LineEnding::CrLf);
        assert_eq!(&*out, b"a\r\nb\r\n");
    }

    /// Mixed line endings in a single buffer (from different sources).
    #[test]
    fn convert_mixed_line_endings_to_crlf() {
        // bare CR, bare LF, CRLF — all should become CRLF.
        let out = convert_line_endings(b"a\rb\nc\r\nd\r", Mode::Cooked, LineEnding::CrLf);
        assert_eq!(&*out, b"a\r\nb\r\nc\r\nd\r\n");
    }

    /// Bare CR normalized to bare CR in Cr mode (no change needed).
    #[test]
    fn convert_bare_cr_to_cr() {
        let out = convert_line_endings(b"a\rb\r", Mode::Cooked, LineEnding::Cr);
        assert_eq!(&*out, b"a\rb\r");
    }

    /// CRLF normalized to bare CR in Cr mode.
    #[test]
    fn convert_crlf_to_cr() {
        let out = convert_line_endings(b"a\r\nb\r\n", Mode::Cooked, LineEnding::Cr);
        assert_eq!(&*out, b"a\rb\r");
    }

    /// Bare CR normalized to LF in Lf mode.
    #[test]
    fn convert_bare_cr_to_lf() {
        let out = convert_line_endings(b"a\rb\r", Mode::Cooked, LineEnding::Lf);
        assert_eq!(&*out, b"a\nb\n");
    }

    #[tokio::test]
    async fn unread_prepends_to_next_read() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Read a line, decide to unread it, then read again.
        feed_tx.send(Bytes::from_static(b"first\rsecond\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();
        match &result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"first"),
            Read::Raw(_) => panic!("expected Line"),
        }

        // Unread: push "first" back.
        reader.unread(Bytes::from_static(b"first\n")).await.unwrap();

        // Next read should return the unread data.
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"first"),
            Read::Raw(_) => panic!("expected Line"),
        }

        // Then the remaining "second" from the original feed.
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"second"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[tokio::test]
    async fn inline_mode_switch_cooked_to_raw() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Feed a partial line (no CR) — it will be pulled into
        // line_buf by the cooked read.
        feed_tx.send(Bytes::from_static(b"partial")).await.unwrap();

        // Start a cooked read in a background task.
        let read_handle = tokio::spawn(async move { reader.read(4096).await });

        // Yield to let the read start and pull data from channel.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        // Switch to raw via writer while read is pending.
        writer.set_mode(Mode::Raw).await.unwrap();

        // The read should re-dispatch as raw and drain line_buf.
        let result = read_handle.await.unwrap().unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"partial"),
            Read::Line(_) => panic!("expected Raw after mode switch"),
        }
    }

    #[tokio::test]
    async fn raw_pending_cleared_on_mode_switch() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

        // Send 8 bytes, read only 3 — 5 go to raw_pending.
        feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
        let result = reader.read(3).await.unwrap();
        match result {
            Read::Raw(bytes) => assert_eq!(&bytes[..], b"abc"),
            Read::Line(_) => panic!("expected Raw"),
        }

        // Switch to cooked — raw_pending should be cleared.
        writer.set_mode(Mode::Cooked).await.unwrap();
        tokio::task::yield_now().await;

        // Feed a cooked line.
        feed_tx.send(Bytes::from_static(b"test\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Line(bytes) => {
                // Should be "test", not "defgh" or "defghtest".
                assert_eq!(&bytes[..], b"test");
            }
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    // ── Tty adapter tests ─────────────────────────────────────

    #[tokio::test]
    async fn tty_io_read_line() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (reader, writer, feed_tx) = spawn(
            Config {
                echo: Some(EchoPolicy::Character),
                line_ending: LineEnding::CrLf,
                mode: Mode::Cooked,
            },
            net,
        );

        let mut io = Tty::new(reader, writer, Some(EchoPolicy::Character));

        feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
        let line = io.read_line().await.unwrap();
        assert_eq!(&line[..], b"hello");
    }

    #[tokio::test]
    async fn tty_io_send_converts_line_endings() {
        let (net, writes, _raw) = MockNetwork::new();
        let (reader, writer, _feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        let mut io = Tty::new(reader, writer, None);

        io.send("hello\nworld\n").await.unwrap();
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        assert_eq!(all_writes(&writes), b"hello\r\nworld\r\n");
    }

    #[tokio::test]
    async fn tty_io_send_raw_no_conversion() {
        let (net, writes, _raw) = MockNetwork::new();
        let (reader, writer, _feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        let mut io = Tty::new(reader, writer, None);

        io.send_raw(b"\x01\x02\n\x03").await.unwrap();
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        assert_eq!(all_writes(&writes), b"\x01\x02\n\x03");
    }

    #[tokio::test]
    async fn tty_io_read_raw_bytes() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        let mut io = Tty::new(reader, writer, None);

        feed_tx.send(Bytes::from_static(b"\x01\x02\x03")).await.unwrap();
        let mut buf = [0u8; 10];
        let n = io.read_raw_bytes(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"\x01\x02\x03");
    }

    #[tokio::test]
    async fn tty_io_unread_raw() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        let mut io = Tty::new(reader, writer, None);

        // Read raw bytes.
        feed_tx.send(Bytes::from_static(b"\x01\x02")).await.unwrap();
        let mut buf = [0u8; 10];
        let n = io.read_raw_bytes(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"\x01\x02");

        // Unread some bytes — they should come back on next raw read.
        io.unread(b"\x03\x04");
        let n = io.read_raw_bytes(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"\x03\x04");
    }

    #[tokio::test]
    async fn tty_io_unread_cooked() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        let mut io = Tty::new(reader, writer, None);

        // Read a line.
        feed_tx.send(Bytes::from_static(b"first\rsecond\r")).await.unwrap();
        let line = io.read_line().await.unwrap();
        assert_eq!(line, "first");

        // Unread a complete line (with \n terminator for the TTY).
        io.unread(b"pushed\n");
        let line = io.read_line().await.unwrap();
        assert_eq!(line, "pushed");

        // The original second line should still be available.
        let line = io.read_line().await.unwrap();
        assert_eq!(line, "second");
    }

    #[tokio::test]
    async fn tty_io_echo_save_restore() {
        let (net, writes, _raw) = MockNetwork::new();
        let (reader, writer, feed_tx) = spawn(
            Config {
                echo: Some(EchoPolicy::Character),
                line_ending: LineEnding::CrLf,
                mode: Mode::Cooked,
            },
            net,
        );

        let mut io = Tty::new(reader, writer, Some(EchoPolicy::Character));

        // Switch to raw — echo should be suppressed.
        io.set_raw(true);
        feed_tx.send(Bytes::from_static(b"raw")).await.unwrap();
        let mut buf = [0u8; 10];
        let n = io.read_raw_bytes(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"raw");

        // No echo in raw mode.
        assert!(writes.lock().unwrap().is_empty());

        // Switch back to cooked — echo should be restored.
        io.set_raw(false);
        feed_tx.send(Bytes::from_static(b"cooked\r")).await.unwrap();
        let line = io.read_line().await.unwrap();
        assert_eq!(line, "cooked");

        // Character echo active again: "cooked" + CRLF.
        assert_eq!(all_writes(&writes), b"cooked\r\n");
    }

    #[tokio::test]
    async fn tty_io_sends_in_the_mode_the_session_asked_for() {
        let (net, writes, raw_flag) = MockNetwork::new();
        let (reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);
        let mut io = Tty::new(reader, writer, None);

        io.set_raw(true);
        feed_tx.send(Bytes::from_static(b"\x01")).await.unwrap();
        let mut buf = [0u8; 10];
        let _ = io.read_raw_bytes(&mut buf).await.unwrap();
        assert!(*raw_flag.lock().unwrap());
        writes.lock().unwrap().clear();

        // Back to cooked, then written to with no read in between: the
        // line ending is converted, which it is not in raw mode.
        io.set_raw(false);
        io.send("canceled\n").await.unwrap();
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(all_writes(&writes), b"canceled\r\n");
        assert!(!*raw_flag.lock().unwrap());
    }

    #[tokio::test]
    async fn tty_io_set_raw_deferred() {
        let (net, _writes, raw_flag) = MockNetwork::new();
        let (reader, writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        let mut io = Tty::new(reader, writer, None);

        // set_raw is sync and deferred — the network handle isn't
        // notified until the next read or write.
        io.set_raw(true);
        assert!(!*raw_flag.lock().unwrap());

        // The read triggers the mode switch.
        feed_tx.send(Bytes::from_static(b"\x01")).await.unwrap();
        let mut buf = [0u8; 10];
        let _ = io.read_raw_bytes(&mut buf).await.unwrap();
        assert!(*raw_flag.lock().unwrap());
    }

    // ── Cancel-safety tests ────────────────────────────────────

    #[tokio::test]
    async fn canceled_read_does_not_poison_tty() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Simulate tokio::select! canceling a read — exactly what
        // happens in GatewayMode::setup when a Connected event wins
        // the select race against io.read_line().
        tokio::select! {
            biased;
            _ = reader.read(4096) => unreachable!("no data fed"),
            () = tokio::task::yield_now() => {}
        }

        // The TTY task still holds the canceled Cmd::Read.  A
        // subsequent read must succeed, not return Disconnected.
        feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }

    #[tokio::test]
    async fn canceled_read_preserves_partial_input() {
        let (net, _writes, _raw) = MockNetwork::new();
        let (mut reader, _writer, feed_tx) =
            spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

        // Feed partial input (no CR) before the read starts.
        feed_tx.send(Bytes::from_static(b"hel")).await.unwrap();

        // Start a read, let it consume the partial data, then cancel.
        tokio::select! {
            biased;
            _ = reader.read(4096) => unreachable!("no CR to complete line"),
            () = tokio::task::yield_now() => {}
        }
        // Yield again to ensure the TTY task processes the data.
        tokio::task::yield_now().await;

        // Complete the line on the next read.
        feed_tx.send(Bytes::from_static(b"lo\r")).await.unwrap();
        let result = reader.read(4096).await.unwrap();
        match result {
            Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
            Read::Raw(_) => panic!("expected Line"),
        }
    }
}
