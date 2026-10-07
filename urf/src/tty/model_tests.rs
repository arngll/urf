// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use proptest::prelude::*;

use super::*;

const ALPHABET: [&[u8]; 17] = [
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
    async fn flush(&mut self) {}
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

struct Model {
    line_buf: Vec<u8>,
    input: VecDeque<u8>,
    queued: VecDeque<Vec<u8>>,
    closed: bool,
    mode: Mode,
    echo: Option<EchoPolicy>,
    ending: LineEnding,
    charset: Charset,
    reading: Option<usize>,
    out: Vec<Out>,
}

impl Model {
    fn step(&mut self, op: &Op) -> Option<Result<Read, Error>> {
        match op {
            Op::Feed(chunk) => {
                if self.closed {
                    return None;
                }
                self.queued.push_back(chunk.clone());
            }
            Op::Read(max) => {
                if self.reading.is_some() {
                    return None;
                }
                self.reading = Some(*max);
            }
            Op::SetMode(mode) => {
                self.out.push(Out::Mode(*mode));
                self.mode = *mode;
            }
            Op::SetEcho(echo) => self.echo = *echo,
            Op::Unread(bytes) => {
                for &byte in bytes.iter().rev() {
                    self.input.push_front(byte);
                }
            }
            Op::Hangup => self.closed = true,
        }
        let max = self.reading?;
        let read = self.resume(max)?;
        self.reading = None;
        Some(read)
    }

    fn resume(&mut self, max: usize) -> Option<Result<Read, Error>> {
        loop {
            match self.mode {
                Mode::Cooked => {
                    if let Some(read) = self.edit(max) {
                        return Some(read);
                    }
                }
                Mode::Raw => {
                    if !self.line_buf.is_empty() {
                        let n = self.line_buf.len().min(max);
                        return Some(Ok(Read::Raw(self.line_buf.drain(..n).collect())));
                    }
                    if !self.input.is_empty() {
                        let n = self.input.len().min(max);
                        return Some(Ok(Read::Raw(self.input.drain(..n).collect())));
                    }
                }
            }
            match self.queued.pop_front() {
                Some(chunk) => self.input.extend(chunk),
                None if self.closed => return Some(Err(Error::Disconnected)),
                None => return None,
            }
        }
    }

    fn edit(&mut self, max: usize) -> Option<Result<Read, Error>> {
        let mut echo = Vec::new();
        let mut read = None;
        while let Some(byte) = self.input.pop_front() {
            let before = width(&self.line_buf, self.charset);
            match byte {
                0x08 | 0x7F => erase_character(&mut self.line_buf, self.charset),
                0x15 => self.line_buf.clear(),
                0x17 => {
                    while self.line_buf.last().is_some_and(|&b| is_blank(b)) {
                        self.line_buf.pop();
                    }
                    while self.line_buf.last().is_some_and(|&b| !is_blank(b)) {
                        self.line_buf.pop();
                    }
                }
                0x09 => {
                    self.line_buf.push(byte);
                    echo.resize(echo.len() + width(&self.line_buf, self.charset) - before, b' ');
                }
                0x0D => {
                    echo.extend_from_slice(self.ending.as_bytes());
                    read = Some(Ok(Read::Line(std::mem::take(&mut self.line_buf).into())));
                    break;
                }
                0x0A | 0x00 => {}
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
            if self.line_buf.len() > max {
                self.line_buf.clear();
                read = Some(Err(Error::LineTooLong));
                break;
            }
        }
        if self.echo == Some(EchoPolicy::Character) {
            record(&mut self.out, &echo);
        }
        if let (Some(EchoPolicy::Line), Some(Ok(Read::Line(line)))) = (self.echo, &read) {
            record(&mut self.out, line);
            record(&mut self.out, self.ending.as_bytes());
        }
        read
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
    let (mut reader, writer, feed) =
        spawn(Config { echo, line_ending: ending, mode, charset }, Network(Arc::clone(&out)));
    let mut feed = Some(feed);
    let mut model = Model {
        line_buf: Vec::new(),
        input: VecDeque::new(),
        queued: VecDeque::new(),
        closed: false,
        mode,
        echo,
        ending,
        charset,
        reading: None,
        out: Vec::new(),
    };
    let mut max = 0;
    for op in ops {
        match op {
            Op::Feed(chunk) => {
                if let Some(feed) = &feed {
                    feed.try_send(Bytes::from(chunk.clone())).expect("the feed has room");
                }
            }
            Op::Read(size) => {
                if model.reading.is_none() {
                    max = *size;
                    let _ = poll_once(pin!(reader.read(max)));
                }
            }
            Op::SetMode(mode) => writer.set_mode(*mode).await.expect("the TTY runs"),
            Op::SetEcho(echo) => writer.set_echo(*echo).await.expect("the TTY runs"),
            Op::Unread(bytes) => {
                reader.unread(Bytes::from(bytes.clone())).await.expect("the TTY runs");
            }
            Op::Hangup => feed = None,
        }
        let expected = model.step(op);
        settle(&reader, feed.as_ref(), model.queued.len()).await?;
        if let Some(expected) = expected {
            let read = tokio::time::timeout(Duration::from_secs(1), reader.read(max)).await;
            prop_assert_eq!(read, Ok(expected), "after {:?}", op);
        } else if model.reading.is_some() {
            prop_assert!(poll_once(pin!(reader.read(max))).is_pending(), "after {:?}", op);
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
