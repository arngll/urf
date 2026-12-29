// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use proptest::prelude::*;

use super::*;

const ALPHABET: [&[u8]; 21] = [
    b"a",
    b"b",
    b" ",
    b"\t",
    b"\x08",
    b"\x7f",
    b"\x15",
    b"\x17",
    b"\r",
    b"\n",
    b"\0",
    b"\x03",
    b"\x04",
    b"\x1a",
    b"\x1c",
    b"\x1b",
    b"\xff",
    "\u{e9}".as_bytes(),
    "\u{8a9e}".as_bytes(),
    b"\xe1\xaf\xbf",
    b"\xe1",
];

#[derive(Debug, Clone)]
enum Op {
    Feed(Vec<u8>),
    Read(usize),
    SetMode(Mode),
    SetEcho(Option<EchoPolicy>),
    SetKeys(Keys),
    Unread(Vec<u8>),
    Hangup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Out {
    Write(Vec<u8>),
    Mode(Mode),
}

fn record(out: &mut Vec<Out>, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(Out::Write(written)) => written.extend_from_slice(data),
        _ => out.push(Out::Write(data.to_vec())),
    }
}

struct Network(Arc<Mutex<Vec<Out>>>);

impl NetworkHandle for Network {
    async fn write(&mut self, data: &[u8]) {
        record(&mut self.0.lock().unwrap(), data);
    }
    async fn flush(&mut self, done: oneshot::Sender<()>) {
        let _ = done.send(());
    }
    async fn set_mode(&mut self, mode: Mode) {
        self.0.lock().unwrap().push(Out::Mode(mode));
    }
}

fn mode() -> impl Strategy<Value = Mode> {
    prop_oneof![Just(Mode::Cooked), Just(Mode::Raw)]
}

fn echo() -> impl Strategy<Value = Option<EchoPolicy>> {
    prop_oneof![Just(None), Just(Some(EchoPolicy::Character)), Just(Some(EchoPolicy::Line))]
}

fn keys() -> impl Strategy<Value = Keys> {
    prop_oneof![Just(Keys::None), Just(Keys::Unix)]
}

fn bytes(max: usize) -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(proptest::sample::select(ALPHABET.to_vec()), 0..max)
        .prop_map(|pieces| pieces.concat())
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => bytes(8).prop_map(Op::Feed),
        6 => prop_oneof![1..12usize, Just(4096)].prop_map(Op::Read),
        2 => mode().prop_map(Op::SetMode),
        2 => echo().prop_map(Op::SetEcho),
        2 => keys().prop_map(Op::SetKeys),
        2 => bytes(6).prop_map(Op::Unread),
        1 => Just(Op::Hangup),
    ]
}

fn ending() -> impl Strategy<Value = LineEnding> {
    prop_oneof![Just(LineEnding::CrLf), Just(LineEnding::Cr), Just(LineEnding::Lf)]
}

fn column(col: usize, character: char) -> usize {
    match character {
        '\t' => (col / 8 + 1) * 8,
        _ => col + character.width().unwrap_or(1),
    }
}

fn width(line: &[u8], charset: Charset) -> usize {
    match std::str::from_utf8(line).ok().filter(|_| charset == Charset::Utf8) {
        Some(text) => text.chars().fold(0, column),
        None => line
            .iter()
            .fold(0, |col, &byte| if byte == b'\t' { column(col, '\t') } else { col + 1 }),
    }
}

fn erase_character(line: &mut Vec<u8>, charset: Charset) {
    let last = match std::str::from_utf8(line).ok().filter(|_| charset == Charset::Utf8) {
        Some(text) => text.chars().next_back().map_or(0, char::len_utf8),
        None => 1,
    };
    line.truncate(line.len().saturating_sub(last));
}

fn is_blank(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

fn erase_word(line: &mut Vec<u8>) {
    while line.last().is_some_and(|&b| is_blank(b)) {
        line.pop();
    }
    while line.last().is_some_and(|&b| !is_blank(b)) {
        line.pop();
    }
}

struct Model {
    line_buf: Vec<u8>,
    input: VecDeque<u8>,
    queued: VecDeque<Vec<u8>>,
    taken: Vec<(Mode, u8)>,
    closed: bool,
    mode: Mode,
    echo: Option<EchoPolicy>,
    keys: Keys,
    ending: LineEnding,
    charset: Charset,
    reading: Option<usize>,
    out: Vec<Out>,
}

impl Model {
    fn new(mode: Mode, echo: Option<EchoPolicy>, ending: LineEnding, charset: Charset) -> Self {
        Self {
            line_buf: Vec::new(),
            input: VecDeque::new(),
            queued: VecDeque::new(),
            taken: Vec::new(),
            closed: false,
            mode,
            echo,
            keys: Keys::None,
            ending,
            charset,
            reading: None,
            out: Vec::new(),
        }
    }

    fn step(&mut self, op: &Op) -> Option<Result<Read, Error>> {
        if !self.apply(op) {
            return None;
        }
        let max = self.reading?;
        let read = self.resume(max)?;
        self.reading = None;
        Some(read)
    }

    fn apply(&mut self, op: &Op) -> bool {
        match op {
            Op::Feed(chunk) => {
                if self.closed {
                    return false;
                }
                self.queued.push_back(chunk.clone());
            }
            Op::Read(max) => {
                if self.reading.is_some() {
                    return false;
                }
                self.reading = Some(*max);
            }
            Op::SetMode(mode) => {
                self.out.push(Out::Mode(*mode));
                self.mode = *mode;
            }
            Op::SetEcho(echo) => self.echo = *echo,
            Op::SetKeys(keys) => self.keys = *keys,
            Op::Unread(bytes) => {
                if !bytes.is_empty() {
                    let line = std::mem::take(&mut self.line_buf);
                    line.into_iter().rev().for_each(|byte| self.input.push_front(byte));
                }
                for &byte in bytes.iter().rev() {
                    self.input.push_front(byte);
                    match self.taken.last() {
                        Some((Mode::Raw, _)) => {
                            self.taken.pop();
                        }
                        Some((Mode::Cooked, _)) | None => self.taken.clear(),
                    }
                }
            }
            Op::Hangup => self.closed = true,
        }
        true
    }

    fn resume(&mut self, max: usize) -> Option<Result<Read, Error>> {
        loop {
            let read = match self.mode {
                Mode::Cooked => self.edit(max),
                Mode::Raw => self.raw(max),
            };
            if read.is_some() {
                return read;
            }
            match self.queued.pop_front() {
                Some(chunk) => self.input.extend(chunk),
                None if self.closed => return Some(Err(Error::Disconnected)),
                None => return None,
            }
        }
    }

    fn raw(&mut self, max: usize) -> Option<Result<Read, Error>> {
        if !self.line_buf.is_empty() {
            let n = self.line_buf.len().min(max);
            let drained = self.line_buf.drain(..n).collect();
            return Some(Ok(self.taken_raw(drained)));
        }
        if !self.input.is_empty() {
            let n = self.input.len().min(max);
            let drained = self.input.drain(..n).collect();
            return Some(Ok(self.taken_raw(drained)));
        }
        None
    }

    fn taken_raw(&mut self, bytes: Vec<u8>) -> Read {
        self.taken.extend(bytes.iter().map(|&byte| (Mode::Raw, byte)));
        Read::Raw(bytes.into())
    }

    fn edit(&mut self, max: usize) -> Option<Result<Read, Error>> {
        let mut echo = Vec::new();
        let mut read = None;
        while let Some(&byte) = self.input.front() {
            let edits = matches!(byte, 0x00 | 0x08 | 0x0A | 0x0D | 0x15 | 0x17 | 0x7F);
            let is_key = self.keys == Keys::Unix && matches!(byte, 0x03 | 0x04 | 0x1A | 0x1C);
            let lengthens = !edits && !is_key;
            if self.line_buf.len() > max || (self.line_buf.len() == max && lengthens) {
                read = Some(Ok(Read::Part(self.line_buf.drain(..max).collect())));
                break;
            }
            self.input.pop_front();
            let ends_a_pair = byte == 0x0A && self.taken.last() == Some(&(Mode::Cooked, 0x0D));
            self.taken.push((Mode::Cooked, byte));
            if ends_a_pair {
                continue;
            }
            if is_key {
                let typed = std::mem::take(&mut self.line_buf).into();
                read = Some(Ok(Read::Key { typed, key: byte }));
                break;
            }
            read = self.edit_byte(byte, &mut echo);
            if read.is_some() {
                break;
            }
        }
        if self.echo == Some(EchoPolicy::Character) {
            record(&mut self.out, &echo);
        }
        if self.echo == Some(EchoPolicy::Line) {
            match &read {
                Some(Ok(Read::Line(line))) => {
                    record(&mut self.out, line);
                    record(&mut self.out, self.ending.as_bytes());
                }
                Some(Ok(Read::Part(typed) | Read::Key { typed, .. })) => {
                    record(&mut self.out, typed);
                }
                _ => {}
            }
        }
        read
    }

    fn edit_byte(&mut self, byte: u8, echo: &mut Vec<u8>) -> Option<Result<Read, Error>> {
        let before = width(&self.line_buf, self.charset);
        match byte {
            0x08 | 0x7F => erase_character(&mut self.line_buf, self.charset),
            0x15 => self.line_buf.clear(),
            0x17 => erase_word(&mut self.line_buf),
            0x09 => {
                self.line_buf.push(byte);
                echo.resize(echo.len() + width(&self.line_buf, self.charset) - before, b' ');
            }
            0x0D | 0x0A => {
                echo.extend_from_slice(self.ending.as_bytes());
                return Some(Ok(Read::Line(std::mem::take(&mut self.line_buf).into())));
            }
            0x00 => {}
            _ => {
                self.line_buf.push(byte);
                echo.push(byte);
            }
        }
        if matches!(byte, 0x08 | 0x7F | 0x15 | 0x17) {
            let erased = before
                .checked_sub(width(&self.line_buf, self.charset))
                .expect("an erase takes back no more columns than the line had");
            echo.extend(b"\x08 \x08".repeat(erased));
        }
        None
    }
}

struct Spawned {
    reader: TtyReader,
    writer: TtyWriter,
    feed: Option<mpsc::Sender<Bytes>>,
    max: usize,
}

impl Spawned {
    async fn apply(&mut self, op: &Op, idle: bool) {
        match op {
            Op::Feed(chunk) => {
                if let Some(feed) = &self.feed {
                    feed.try_send(Bytes::from(chunk.clone())).expect("the feed has room");
                }
            }
            Op::Read(size) => {
                if idle {
                    self.max = *size;
                    let _ = poll_once(pin!(self.reader.read(self.max)));
                }
            }
            Op::SetMode(mode) => self.writer.set_mode(*mode).await.expect("the TTY runs"),
            Op::SetEcho(echo) => self.writer.set_echo(*echo).await.expect("the TTY runs"),
            Op::SetKeys(keys) => self.writer.set_keys(*keys).await.expect("the TTY runs"),
            Op::Unread(bytes) => {
                self.reader.unread(Bytes::from(bytes.clone())).await.expect("the TTY runs");
                if !idle {
                    let _ = poll_once(pin!(self.reader.read(self.max)));
                }
            }
            Op::Hangup => self.feed = None,
        }
    }
}

fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

async fn settle(
    reader: &TtyReader,
    feed: Option<&mpsc::Sender<Bytes>>,
    queued: usize,
) -> Result<(), TestCaseError> {
    for _ in 0..100 {
        let idle = reader.cmd_tx.capacity() == CMD_CHANNEL_CAP
            && reader.read_tx.capacity() == 1
            && feed.is_none_or(|feed| feed.capacity() == FEED_CHANNEL_CAP - queued);
        if idle {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
    Err(TestCaseError::fail(format!("the TTY did not take what it was sent, {queued} queued")))
}

async fn check(
    config: (Mode, Option<EchoPolicy>, LineEnding, Charset),
    ops: &[Op],
) -> Result<(), TestCaseError> {
    let (mode, echo, ending, charset) = config;
    let out = Arc::new(Mutex::new(Vec::new()));
    let (reader, writer, feed) =
        spawn(Config { echo, line_ending: ending, mode, charset }, Network(Arc::clone(&out)));
    let mut tty = Spawned { reader, writer, feed: Some(feed), max: 0 };
    let mut model = Model::new(mode, echo, ending, charset);
    for op in ops {
        tty.apply(op, model.reading.is_none()).await;
        let expected = model.step(op);
        settle(&tty.reader, tty.feed.as_ref(), model.queued.len()).await?;
        if let Some(expected) = expected {
            let read = tokio::time::timeout(Duration::from_secs(1), tty.reader.read(tty.max)).await;
            prop_assert_eq!(read, Ok(expected), "after {:?}", op);
        } else if model.reading.is_some() {
            prop_assert!(poll_once(pin!(tty.reader.read(tty.max))).is_pending(), "after {:?}", op);
        }
        prop_assert_eq!(&*out.lock().unwrap(), &model.out, "after {:?}", op);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_line_discipline_reads_and_echoes_as_its_model_does(
        config in (mode(), echo(), ending(), prop_oneof![Just(Charset::Ascii), Just(Charset::Utf8)]),
        ops in proptest::collection::vec(op(), 1..48),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(check(config, &ops))?;
    }
}
