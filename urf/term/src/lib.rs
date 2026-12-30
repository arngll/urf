// SPDX-License-Identifier: ISC

//! Transport-agnostic TTY abstraction.
//!
//! Design: [tty](/docs/stationd/design/tty.md)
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
//! Line editing is the TTY's cooked-mode behavior, implemented directly in
//! the task.

pub mod far_end;
pub mod remote;

use std::borrow::Cow;

use bytes::{Buf, Bytes, BytesMut};
use tokio::sync::{mpsc, oneshot};
use unicode_width::UnicodeWidthChar;

const NUL: u8 = 0x00;
pub const INTERRUPT: u8 = 0x03;
pub const END_OF_FILE: u8 = 0x04;
pub const BACKSPACE: u8 = 0x08;
pub const KILL_LINE: u8 = 0x15;
const KILL_WORD: u8 = 0x17;
pub const SUSPEND: u8 = 0x1A;
pub const QUIT: u8 = 0x1C;
const DELETE: u8 = 0x7F;

/// Column width of a tab stop for visual echo accounting.
const TAB_STOP: usize = 8;

/// Capacity of the command channel (session → TTY).
const CMD_CHANNEL_CAP: usize = 32;

/// Capacity of the feed channel (network → TTY).
const FEED_CHANNEL_CAP: usize = 64;

// ── Public types ─────────────────────────────────────────────────

/// Result of a TTY read operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// Complete line extracted in cooked mode (without terminator).
    Line(Bytes),
    Part(Bytes),
    Key {
        typed: Bytes,
        key: u8,
    },
    /// Raw bytes returned in raw mode.
    Raw(Bytes),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    Line(Bytes),
    TooLong,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineOrKey {
    Line(Bytes),
    Key { typed: Bytes, key: u8 },
    TooLong,
}

pub const LINE_TOO_LONG: &str = "*** That line is too long and was not taken.\n";

/// Why a [`Tty`] read or write did not complete.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("disconnected")]
    Disconnected,
}

/// Terminal mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Line editing active, output conversion applied.
    Cooked,
    /// Pass-through, no processing, no echo.
    Raw,
}

/// Echo policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EchoPolicy {
    /// Echo each character as processed.
    Character,
    /// Echo the complete line when CR or LF is received.
    Line,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Keys {
    #[default]
    None,
    Unix,
}

impl Keys {
    fn end_read(self, byte: u8) -> bool {
        match self {
            Self::None => false,
            Self::Unix => matches!(byte, INTERRUPT | END_OF_FILE | SUSPEND | QUIT),
        }
    }
}

/// Output line ending convention (fixed per transport).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    /// CR + LF (SSH, telnet).
    CrLf,
    /// Bare CR (AX.25 / radio).
    Cr,
    /// Bare LF (WebSocket / browser).
    Lf,
}

impl LineEnding {
    pub fn as_bytes(self) -> &'static [u8] {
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
/// Not cloneable, and `read` takes `&mut self`, so only one read may be
/// outstanding at a time.
pub struct TtyReader {
    cmd_tx: mpsc::Sender<Cmd>,
    read_tx: mpsc::Sender<ReadRequest>,
    pending: Option<oneshot::Receiver<Result<Read, Error>>>,
}

/// Write/control half of the session's TTY handle.
///
/// Cloneable, so the session can hold a writer while a read is pending on
/// the reader and write during input (prompts, mode changes).
#[derive(Clone)]
pub struct TtyWriter {
    cmd_tx: mpsc::Sender<Cmd>,
}

struct ReadRequest {
    max_size: usize,
    reply: oneshot::Sender<Result<Read, Error>>,
}

enum Cmd {
    Write {
        data: Bytes,
        convert: bool,
    },
    /// Prepend bytes to the unconsumed input so the next read sees them.
    Unread(Bytes),
    Flush(oneshot::Sender<()>),
    Apply(Change, oneshot::Sender<Applied>),
    Settings(oneshot::Sender<Settings>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Mode(Mode),
    Echo(Option<EchoPolicy>),
    Charset(Charset),
    Keys(Keys),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    pub read: u64,
    pub partial_line: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub mode: Mode,
    pub echo: Option<EchoPolicy>,
    pub line_ending: LineEnding,
    pub charset: Charset,
    pub read: u64,
}

impl Read {
    fn counted(&self) -> u64 {
        let length = match self {
            Self::Line(typed) | Self::Key { typed, .. } => typed.len() + 1,
            Self::Part(bytes) | Self::Raw(bytes) => bytes.len(),
        };
        u64::try_from(length).unwrap_or(u64::MAX)
    }

    fn into_input(self) -> Vec<u8> {
        match self {
            Self::Line(line) => [&line[..], b"\r"].concat(),
            Self::Key { typed, key } => [&typed[..], &[key]].concat(),
            Self::Part(bytes) | Self::Raw(bytes) => bytes.into(),
        }
    }
}

impl TtyReader {
    /// Read from the TTY.
    ///
    /// In cooked mode: pends until CR or LF completes a line; returns
    /// `Read::Line`, or `Read::Key` if a key completes it.  A line longer
    /// than `max_size` comes in `Read::Part`s that long, and then a
    /// `Read::Line` with the rest.
    ///
    /// In raw mode: pends until at least one byte is available;
    /// returns `Read::Raw` with up to `max_size` bytes.
    pub async fn read(&mut self, max_size: usize) -> Result<Read, Error> {
        let pending = match &mut self.pending {
            Some(pending) => pending,
            None => self.pending.insert(self.request_read(max_size).await?),
        };
        let read = pending.await;
        self.pending = None;
        read.map_err(|_| Error::Disconnected)?
    }

    async fn request_read(
        &self,
        max_size: usize,
    ) -> Result<oneshot::Receiver<Result<Read, Error>>, Error> {
        let (tx, rx) = oneshot::channel();
        self.read_tx
            .send(ReadRequest { max_size, reply: tx })
            .await
            .map_err(|_| Error::Disconnected)?;
        Ok(rx)
    }

    /// Push bytes back into the TTY for the next read.
    ///
    /// Used for protocol detection and mode transitions, where the session
    /// reads bytes, decides they belong to a different handler, and needs
    /// to return them.  The bytes are placed ahead of the input no read has
    /// consumed, so the next `read` sees them first.  A cooked read edits
    /// them and a raw read returns them as they are.
    pub(crate) async fn unread(&mut self, bytes: Bytes) -> Result<(), Error> {
        let room = self.cmd_tx.reserve().await.map_err(|_| Error::Disconnected)?;
        let later = self.pending.take().map(withdraw).unwrap_or_default();
        room.send(Cmd::Unread([&bytes[..], &later].concat().into()));
        Ok(())
    }
}

fn withdraw(mut pending: oneshot::Receiver<Result<Read, Error>>) -> Vec<u8> {
    pending.close();
    match pending.try_recv() {
        Ok(Ok(read)) => read.into_input(),
        Ok(Err(_)) | Err(_) => Vec::new(),
    }
}

impl TtyWriter {
    /// Write text with mode-appropriate line ending conversion.
    pub async fn write_str(&self, text: &str) -> Result<(), Error> {
        self.cmd_tx
            .send(Cmd::Write { data: Bytes::copy_from_slice(text.as_bytes()), convert: true })
            .await
            .map_err(|_| Error::Disconnected)
    }

    pub async fn write_text(&self, data: Bytes) -> Result<(), Error> {
        self.cmd_tx.send(Cmd::Write { data, convert: true }).await.map_err(|_| Error::Disconnected)
    }

    /// Write raw bytes without conversion.
    pub(crate) async fn write(&self, data: Bytes) -> Result<(), Error> {
        self.cmd_tx.send(Cmd::Write { data, convert: false }).await.map_err(|_| Error::Disconnected)
    }

    /// Switch terminal mode.
    pub(crate) async fn set_mode(&self, mode: Mode) -> Result<(), Error> {
        self.change(Change::Mode(mode)).await.map(drop)
    }

    /// Change echo policy.
    pub async fn set_echo(&self, echo: Option<EchoPolicy>) -> Result<(), Error> {
        self.change(Change::Echo(echo)).await.map(drop)
    }

    pub(crate) async fn set_keys(&self, keys: Keys) -> Result<(), Error> {
        self.change(Change::Keys(keys)).await.map(drop)
    }

    /// Flush buffered output.
    pub async fn flush(&self) -> Result<(), Error> {
        self.ask_to_flush().await?.await.map_err(|_| Error::Disconnected)
    }

    pub async fn ask_to_flush(&self) -> Result<oneshot::Receiver<()>, Error> {
        let (reply, done) = oneshot::channel();
        self.cmd_tx.send(Cmd::Flush(reply)).await.map_err(|_| Error::Disconnected)?;
        Ok(done)
    }

    pub async fn apply(&self, change: Change) -> Result<Applied, Error> {
        self.change(change).await?.await.map_err(|_| Error::Disconnected)
    }

    async fn change(&self, change: Change) -> Result<oneshot::Receiver<Applied>, Error> {
        let (reply, done) = oneshot::channel();
        self.cmd_tx.send(Cmd::Apply(change, reply)).await.map_err(|_| Error::Disconnected)?;
        Ok(done)
    }

    pub async fn settings(&self) -> Result<Settings, Error> {
        let (reply, done) = oneshot::channel();
        self.cmd_tx.send(Cmd::Settings(reply)).await.map_err(|_| Error::Disconnected)?;
        done.await.map_err(|_| Error::Disconnected)
    }
}

// ── Network handle trait ─────────────────────────────────────────

/// Transport-specific output handle.
///
/// The TTY calls `write` for echo and output.  Implementations
/// handle transport-specific concerns (buffering, framing, traffic
/// shaping).
pub trait NetworkHandle: Send + 'static {
    /// Write bytes to the network (echo, output).
    fn write(&mut self, data: &[u8]) -> impl std::future::Future<Output = ()> + Send;

    /// Flush buffered output.
    fn flush(&mut self, done: oneshot::Sender<()>) -> impl std::future::Future<Output = ()> + Send;

    /// Notify the transport of a raw/cooked mode change.
    fn set_mode(&mut self, mode: Mode) -> impl std::future::Future<Output = ()> + Send;
}

// ── Configuration ────────────────────────────────────────────────

/// Configuration for constructing a TTY.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Initial echo policy.  `None` = no echo.
    pub echo: Option<EchoPolicy>,
    /// Output line ending convention.
    pub line_ending: LineEnding,
    /// Initial terminal mode.
    pub mode: Mode,
    pub charset: Charset,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Charset {
    #[default]
    Ascii,
    Utf8,
}

// ── Spawn ────────────────────────────────────────────────────────

/// Spawn a TTY task.
///
/// Returns the session's read handle, write handle, and the
/// sending half of the input channel.  The transport pushes
/// received bytes into `feed_tx`; the TTY pulls from the
/// receiving half internally.
pub fn spawn(
    config: Config,
    network: impl NetworkHandle,
) -> (TtyReader, TtyWriter, mpsc::Sender<Bytes>) {
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAP);
    let (feed_tx, feed_rx) = mpsc::channel::<Bytes>(FEED_CHANNEL_CAP);
    let (read_tx, read_rx) = mpsc::channel(1);

    tokio::spawn(run(config, network, cmd_rx, read_rx, feed_rx));

    let reader = TtyReader { cmd_tx: cmd_tx.clone(), read_tx, pending: None };
    let writer = TtyWriter { cmd_tx };

    (reader, writer, feed_tx)
}

// ── Task ─────────────────────────────────────────────────────────

/// TTY task main loop.
async fn run(
    config: Config,
    mut network: impl NetworkHandle,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    mut read_rx: mpsc::Receiver<ReadRequest>,
    mut feed_rx: mpsc::Receiver<Bytes>,
) {
    let mut state = TtyState::new(config);

    let mut reading = true;
    loop {
        tokio::select! {
            biased;

            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                handle_inline_cmd(&mut state, &mut network, cmd).await;
            }

            request = read_rx.recv(), if reading => {
                let Some(mut request) = request else {
                    reading = false;
                    continue;
                };
                let result =
                    do_read(&mut state, &mut network, &mut feed_rx, &mut cmd_rx, &mut request)
                        .await;
                state.answer(request, result);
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
    /// The line a cooked read is editing: bytes it has taken from
    /// `input` and processed.  Persists across mode transitions.
    line_buf: Vec<u8>,
    /// Received bytes no read has consumed, exactly as they arrived.
    /// Input is processed on demand: a cooked read edits only the bytes it
    /// takes, up to the CR, LF or key that ends its line, and a raw read takes
    /// them unprocessed.  A mode switch discards nothing; it decides only how
    /// the next read takes the input.
    input: BytesMut,
    taken_since_cr: Option<usize>,
    mode: Mode,
    echo: Option<EchoPolicy>,
    line_ending: LineEnding,
    charset: Charset,
    keys: Keys,
    read: u64,
}

impl TtyState {
    fn new(config: Config) -> Self {
        Self {
            line_buf: Vec::with_capacity(256),
            input: BytesMut::new(),
            taken_since_cr: None,
            mode: config.mode,
            echo: config.echo,
            line_ending: config.line_ending,
            charset: config.charset,
            keys: Keys::default(),
            read: 0,
        }
    }

    fn settings(&self) -> Settings {
        Settings {
            mode: self.mode,
            echo: self.echo,
            line_ending: self.line_ending,
            charset: self.charset,
            read: self.read,
        }
    }

    fn applied(&self) -> Applied {
        let partial_line = u64::try_from(self.line_buf.len()).unwrap_or(u64::MAX);
        Applied { read: self.read, partial_line }
    }

    fn taken(&mut self, read: &Read) {
        self.read += read.counted();
        if let Read::Raw(bytes) = read {
            self.taken_since_cr = self.taken_since_cr.map(|taken| taken + bytes.len());
        }
    }

    fn answer(&mut self, request: ReadRequest, result: Result<Read, Error>) {
        if let Ok(read) = &result {
            self.taken(read);
        }
        if let Err(Ok(read)) = request.reply.send(result) {
            self.read -= read.counted();
            self.put_back(&read.into_input());
        }
    }

    fn put_back(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let line = std::mem::take(&mut self.line_buf);
        self.input = BytesMut::from(&[data, &line, &self.input].concat()[..]);
        self.taken_since_cr = self.taken_since_cr.and_then(|taken| taken.checked_sub(data.len()));
    }
}

/// Dispatch a read based on current mode.
async fn do_read(
    state: &mut TtyState,
    network: &mut impl NetworkHandle,
    feed_rx: &mut mpsc::Receiver<Bytes>,
    cmd_rx: &mut mpsc::Receiver<Cmd>,
    request: &mut ReadRequest,
) -> Result<Read, Error> {
    while !request.reply.is_closed() {
        let read = match state.mode {
            Mode::Cooked => take_line(state, network, request.max_size).await,
            Mode::Raw => held_raw(state, request.max_size).map(Read::Raw),
        };
        if let Some(read) = read {
            return Ok(read);
        }

        // Pull more data or handle an interleaved command.  Commands are
        // checked first because they are rare and time-sensitive (mode
        // switches, echo changes).
        tokio::select! {
            biased;

            cmd = cmd_rx.recv() => {
                let cmd = cmd.ok_or(Error::Disconnected)?;
                handle_inline_cmd(state, network, cmd).await;
            }

            () = request.reply.closed() => {}

            data = feed_rx.recv() => {
                state.input.extend_from_slice(&data.ok_or(Error::Disconnected)?);
            }
        }
    }
    Err(Error::Disconnected)
}

// ── Cooked read ──────────────────────────────────────────────────

async fn take_line(
    state: &mut TtyState,
    network: &mut impl NetworkHandle,
    max_size: usize,
) -> Option<Read> {
    let held = state.input.len();
    let (echo, read) = edit(state, held, max_size);
    if !echo.is_empty() {
        network.write(&echo).await;
    }
    read
}

/// Edit input into the current line, taking bytes from `input` only
/// until the CR, LF or key that completes it.  The bytes behind that one
/// are not this read's: they stay in `input`, unprocessed, for whatever
/// read comes next, cooked or raw.  Returns the echo for the bytes taken.
fn edit(state: &mut TtyState, limit: usize, max_size: usize) -> (Vec<u8>, Option<Read>) {
    let mut characters = Vec::new();
    let mut taken = 0;
    let mut read = None;
    for &byte in state.input.iter().take(limit) {
        let held = state.line_buf.len();
        let ends_read = state.keys.end_read(byte);
        let lengthens_line = !ends_read && !edits_line(byte);
        if held > max_size || (held == max_size && lengthens_line) {
            read = Some(Read::Part(state.line_buf.drain(..max_size).collect()));
            break;
        }
        taken += 1;
        let follows_cr = state.taken_since_cr.take() == Some(0);
        if follows_cr && byte == b'\n' {
            continue;
        }
        if ends_read {
            read = Some(Read::Key { typed: state.line_buf.drain(..).collect(), key: byte });
            break;
        }
        process_byte(&mut state.line_buf, byte, &mut characters, state.line_ending, state.charset);
        if matches!(byte, b'\r' | b'\n') {
            if byte == b'\r' {
                state.taken_since_cr = Some(0);
            }
            let line = extract_line(&mut state.line_buf).expect("a CR or LF completes the line");
            read = Some(Read::Line(line.into()));
            break;
        }
    }
    state.input.advance(taken);

    let echo = match (state.echo, &read) {
        (Some(EchoPolicy::Character), _) => characters,
        // Line echo: the line + line ending.
        (Some(EchoPolicy::Line), Some(Read::Line(line))) => {
            [&line[..], state.line_ending.as_bytes()].concat()
        }
        (Some(EchoPolicy::Line), Some(Read::Part(typed) | Read::Key { typed, .. })) => {
            typed.to_vec()
        }
        (Some(EchoPolicy::Line) | None, _) => Vec::new(),
    };
    (echo, read)
}

fn edits_line(byte: u8) -> bool {
    matches!(byte, BACKSPACE | DELETE | KILL_LINE | KILL_WORD | b'\r' | b'\n' | NUL)
}

/// Process a single input byte for line editing.
///
/// Mutates `buf` and appends echo bytes.  On CR or LF, appends `\n` to `buf`
/// as a line-complete sentinel (see [`extract_line`]).
pub fn process_byte(
    buf: &mut Vec<u8>,
    byte: u8,
    echo: &mut Vec<u8>,
    line_ending: LineEnding,
    charset: Charset,
) {
    match byte {
        // Backspace / DEL — erase last character.
        BACKSPACE | DELETE => erase_char(buf, echo, charset),
        // Tab — advance to next 8-column stop.
        0x09 => {
            let col = visual_width(buf, charset);
            let next_stop = next_tab_stop(col);
            buf.push(b'\t');
            echo.extend(std::iter::repeat_n(b' ', next_stop - col));
        }
        // ^U — kill line.
        KILL_LINE => {
            push_erase(echo, visual_width(buf, charset));
            buf.clear();
        }
        // ^W — kill word.
        KILL_WORD => erase_word(buf, echo, charset),
        // CR, LF — line complete.
        0x0D | 0x0A => {
            echo.extend_from_slice(line_ending.as_bytes());
            buf.push(b'\n');
        }
        // NUL — ignore.
        NUL => {}
        // Everything else — append.
        _ => {
            buf.push(byte);
            echo.push(byte);
        }
    }
}

fn erase_char(buf: &mut Vec<u8>, echo: &mut Vec<u8>, charset: Charset) {
    if buf.is_empty() {
        return;
    }
    let old_width = visual_width(buf, charset);
    let last = std::str::from_utf8(buf)
        .ok()
        .filter(|_| charset == Charset::Utf8)
        .and_then(|text| text.chars().next_back())
        .map_or(1, char::len_utf8);
    buf.truncate(buf.len() - last);
    push_erase(echo, old_width - visual_width(buf, charset));
}

fn erase_word(buf: &mut Vec<u8>, echo: &mut Vec<u8>, charset: Charset) {
    let old_width = visual_width(buf, charset);
    // Strip trailing whitespace, then back to previous whitespace.
    let trimmed = buf.len() - buf.iter().rev().take_while(|&&c| c == b' ' || c == b'\t').count();
    let word_start =
        buf[..trimmed].iter().rposition(|&c| c == b' ' || c == b'\t').map_or(0, |p| p + 1);
    buf.truncate(word_start);
    push_erase(echo, old_width - visual_width(buf, charset));
}

/// Extract a complete line (delimited by `\n`) from the buffer.
///
/// Returns the line content without the terminator.  Remaining
/// bytes stay in the buffer for subsequent reads.
fn extract_line(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let pos = buf.iter().position(|&b| b == b'\n')?;
    let line = buf[..pos].to_vec();
    buf.drain(..=pos);
    Some(line)
}

/// Compute the visual column width of a byte buffer interpreted in `charset`.
///
/// Tabs advance to the next 8-column boundary.  Characters are measured
/// using their Unicode display width (CJK ideographs count as 2 columns).
/// Invalid UTF-8 sequences and control characters count as 1 column each,
/// matching the replacement-character behavior of most terminals.
fn visual_width(buf: &[u8], charset: Charset) -> usize {
    match std::str::from_utf8(buf).ok().filter(|_| charset == Charset::Utf8) {
        Some(s) => s.chars().fold(0, |col, ch| advance(col, ch == '\t', ch.width().unwrap_or(1))),
        // Non-UTF-8 input (rare in packet radio): fall back to byte counting.
        None => buf.iter().fold(0, |col, &b| advance(col, b == b'\t', 1)),
    }
}

fn advance(col: usize, tab: bool, width: usize) -> usize {
    if tab { next_tab_stop(col) } else { col + width }
}

fn next_tab_stop(col: usize) -> usize {
    (col / TAB_STOP + 1) * TAB_STOP
}

/// Append `n` backspace-space-backspace erase sequences.
fn push_erase(echo: &mut Vec<u8>, n: usize) {
    for _ in 0..n {
        echo.extend_from_slice(b"\x08 \x08");
    }
}

// ── Raw read ─────────────────────────────────────────────────────

fn held_raw(state: &mut TtyState, max_size: usize) -> Option<Bytes> {
    // A line that a cooked read had begun comes first, because it arrived
    // first.
    if !state.line_buf.is_empty() {
        let n = state.line_buf.len().min(max_size);
        let drained: Vec<u8> = state.line_buf.drain(..n).collect();
        return Some(Bytes::from(drained));
    }

    // Then the input no read has consumed, unprocessed.
    if !state.input.is_empty() {
        let n = state.input.len().min(max_size);
        return Some(state.input.split_to(n).freeze());
    }
    None
}

// ── Inline command handling ──────────────────────────────────────

async fn handle_inline_cmd(state: &mut TtyState, network: &mut impl NetworkHandle, cmd: Cmd) {
    match cmd {
        Cmd::Write { data, convert } => write_to_network(state, network, &data, convert).await,
        Cmd::Unread(data) => state.put_back(&data),
        Cmd::Flush(done) => network.flush(done).await,
        Cmd::Apply(change, done) => {
            let _ = done.send(state.applied());
            match change {
                // A mode switch discards nothing.  The input waits for the next read,
                // which takes it in the new mode.
                Change::Mode(mode) => {
                    state.mode = mode;
                    network.set_mode(mode).await;
                }
                Change::Echo(echo) => state.echo = echo,
                Change::Charset(charset) => state.charset = charset,
                Change::Keys(keys) => state.keys = keys,
            }
        }
        Cmd::Settings(done) => {
            let _ = done.send(state.settings());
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
fn convert_line_endings(data: &[u8], mode: Mode, ending: LineEnding) -> Cow<'_, [u8]> {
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

/// Maximum line length for `read_line`.
pub const MAX_LINE: usize = 4096;

/// A session's handle on its TTY: the read half, which only the session
/// has, and the write half, which it can share.
///
/// A clone from [`writer`](Tty::writer) can write to the session while it
/// is blocked in [`read_line`](Tty::read_line).
pub struct Tty {
    reader: TtyReader,
    writer: TtyWriter,
    /// The mode the session wants.
    wanted: Mode,
    /// The mode the TTY is actually in.
    actual: Mode,
    keys: Keys,
    /// Bytes pushed back via [`Tty::unread`].
    unread_buf: Vec<u8>,
    begun: Vec<u8>,
}

enum End {
    Line,
    Key(u8),
}

impl Tty {
    pub async fn flush(&self) -> Result<(), Error> {
        self.writer.flush().await
    }

    /// A clone of the write half, which can write to this session while it
    /// is blocked reading.
    pub fn writer(&self) -> TtyWriter {
        self.writer.clone()
    }

    /// Build one from a TTY reader/writer pair.
    pub fn new(reader: TtyReader, writer: TtyWriter) -> Self {
        Self {
            reader,
            writer,
            wanted: Mode::Cooked,
            actual: Mode::Cooked,
            keys: Keys::default(),
            unread_buf: Vec::new(),
            begun: Vec::new(),
        }
    }

    /// Set the TTY's mode to the one the session wants.
    async fn sync_mode(&mut self) -> Result<(), Error> {
        if self.wanted != self.actual {
            if self.wanted == Mode::Cooked {
                self.put_back().await?;
            }
            self.writer.set_mode(self.wanted).await?;
            self.actual = self.wanted;
        }
        Ok(())
    }

    async fn put_back(&mut self) -> Result<(), Error> {
        self.unread_buf.append(&mut self.begun);
        self.reader.unread(Bytes::copy_from_slice(&self.unread_buf)).await?;
        self.unread_buf.clear();
        Ok(())
    }

    async fn sync_keys(&mut self, keys: Keys) -> Result<(), Error> {
        if self.keys != keys {
            self.writer.set_keys(keys).await?;
            self.keys = keys;
        }
        Ok(())
    }

    async fn read_to_end(&mut self, keys: Keys, longest: usize) -> Result<End, Error> {
        self.wanted = Mode::Cooked;
        self.sync_keys(keys).await?;
        self.sync_mode().await?;

        loop {
            // Push unread bytes into the TTY so they go through cooked line
            // editing, since they may be partial user input.
            if !self.unread_buf.is_empty() {
                self.put_back().await?;
            }
            let (typed, end) = match self.reader.read(MAX_LINE).await? {
                Read::Line(line) => (line, Some(End::Line)),
                Read::Key { typed, key } => (typed, Some(End::Key(key))),
                Read::Part(part) => (part, None),
                Read::Raw(bytes) => {
                    self.unread(&bytes);
                    continue;
                }
            };
            self.add_to_begun(&typed, longest);
            if let Some(end) = end {
                return Ok(end);
            }
        }
    }

    fn add_to_begun(&mut self, typed: &[u8], longest: usize) {
        let room = (longest + 1).saturating_sub(self.begun.len());
        self.begun.extend_from_slice(&typed[..typed.len().min(room)]);
    }
}

impl Tty {
    pub async fn read_line(&mut self) -> Result<Typed, Error> {
        self.read_line_within(MAX_LINE).await
    }

    pub async fn read_line_within(&mut self, longest: usize) -> Result<Typed, Error> {
        while let End::Key(key) = self.read_to_end(Keys::None, longest).await? {
            self.add_to_begun(&[key], longest);
        }
        let line = std::mem::take(&mut self.begun);
        Ok(if line.len() > longest { Typed::TooLong } else { Typed::Line(line.into()) })
    }

    pub async fn read_line_or_key(&mut self) -> Result<LineOrKey, Error> {
        let end = self.read_to_end(Keys::Unix, MAX_LINE).await?;
        let typed = Bytes::from(std::mem::take(&mut self.begun));
        if typed.len() > MAX_LINE {
            return Ok(LineOrKey::TooLong);
        }
        Ok(match end {
            End::Line => LineOrKey::Line(typed),
            End::Key(key) => LineOrKey::Key { typed, key },
        })
    }

    pub async fn send(&mut self, text: &str) -> Result<(), Error> {
        self.sync_mode().await?;
        self.writer.write_str(text).await
    }

    pub async fn send_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.sync_mode().await?;
        self.writer.write_text(Bytes::copy_from_slice(bytes)).await
    }

    pub async fn send_raw(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.sync_mode().await?;
        self.writer.write(Bytes::copy_from_slice(bytes)).await
    }

    pub async fn read_raw_bytes(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        self.wanted = Mode::Raw;
        self.sync_mode().await?;

        // Drain the local unread buffer first.  These are raw bytes that
        // should not go through line editing.
        self.unread_buf.append(&mut self.begun);
        if !self.unread_buf.is_empty() {
            let n = self.unread_buf.len().min(buf.len());
            buf[..n].copy_from_slice(&self.unread_buf[..n]);
            self.unread_buf.drain(..n);
            return Ok(n);
        }

        let bytes = self.reader.read(buf.len()).await?.into_input();
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        self.unread_buf = bytes[n..].to_vec();
        Ok(n)
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.wanted = mode;
    }

    pub fn unread(&mut self, bytes: &[u8]) {
        let mut combined = bytes.to_vec();
        combined.append(&mut self.unread_buf);
        self.unread_buf = combined;
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;

#[cfg(test)]
mod model_tests;
