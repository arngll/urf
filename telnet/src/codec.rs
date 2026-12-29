// SPDX-License-Identifier: ISC

//! Telnet stream wrapper using the `nectar` crate for RFC 854 IAC handling.
//!
//! [`TelnetStream`] wraps an `AsyncRead + AsyncWrite` stream and splits
//! it into independent read and write halves.  [`Decode`] produces a
//! [`TelnetEvent::Character`] for each character read and for each command
//! that stands for a key, and `nectar::TelnetCodec` encodes what is written.
//! Line assembly, echo, and backspace are handled locally.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::{Buf, Bytes, BytesMut};
use futures_util::StreamExt;
use futures_util::sink::SinkExt;
use nectar::constants::{DO, DONT, IAC, NAWS, SB, SE, WILL, WONT};
use nectar::event::TelnetEvent;
use nectar::option::TelnetOption;
use nectar::subnegotiation::SubnegotiationType;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::Mutex;
use tokio_util::codec::{FramedRead, FramedWrite};
use tokio_util::either::Either;
use urf::circuit::{Sink, Terminal};

use crate::urgent::Typed;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("connection closed")]
    Closed,
    #[error(transparent)]
    Telnet(#[from] nectar::error::TelnetError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Maximum line length accepted from a telnet client.
const MAX_LINE_LENGTH: usize = 4096;

const LONGEST_KEPT: usize = 6;

const END_OF_FILE: u8 = 0xEC;
const SUSPEND: u8 = 0xED;
const ABORT: u8 = 0xEE;
const DATA_MARK: u8 = 0xF2;
const BREAK: u8 = 0xF3;
const INTERRUPT_PROCESS: u8 = 0xF4;
const ERASE_CHARACTER: u8 = 0xF7;
const ERASE_LINE: u8 = 0xF8;

#[derive(Debug, Default)]
pub struct Decode {
    window: bool,
    binary_asked: Arc<AtomicBool>,
    reading: Reading,
    subnegotiation: Option<Vec<u8>>,
    urgent: Arc<AtomicBool>,
    discarding: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Text(Last),
    Binary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Last {
    Cr,
    LineEnd,
    Other,
}

impl Default for Reading {
    fn default() -> Self {
        Self::Text(Last::Other)
    }
}

impl tokio_util::codec::Decoder for Decode {
    type Item = TelnetEvent;
    type Error = nectar::error::TelnetError;

    fn decode(&mut self, buf: &mut BytesMut) -> Result<Option<TelnetEvent>, Self::Error> {
        self.discarding |= self.urgent.load(Ordering::Relaxed);
        loop {
            if let Some(mut said) = self.subnegotiation.take() {
                if !ended(&mut said, buf) {
                    self.subnegotiation = Some(said);
                    return Ok(None);
                }
                if let Some(window) = window(&said).filter(|_| self.window) {
                    return Ok(Some(TelnetEvent::Subnegotiate(window)));
                }
            }
            let Some(&first) = buf.first() else {
                return Ok(None);
            };
            if first != IAC {
                buf.advance(1);
                let Some(octet) = self.character(first).filter(|_| !self.discarding) else {
                    continue;
                };
                return Ok(Some(TelnetEvent::Character(octet)));
            }
            let Some(&command) = buf.get(1) else {
                return Ok(None);
            };
            if let ControlFlow::Break(event) = self.command(command, buf) {
                return Ok(event);
            }
        }
    }
}

impl Decode {
    fn character(&mut self, octet: u8) -> Option<u8> {
        let Reading::Text(last) = &mut self.reading else {
            return Some(octet);
        };
        match (*last, octet) {
            (Last::Cr, b'\n' | b'\0') => {
                *last = Last::LineEnd;
                None
            }
            (Last::LineEnd, b'\n') => Some(b'\r'),
            (_, b'\r') => {
                *last = Last::Cr;
                Some(octet)
            }
            _ => {
                *last = Last::Other;
                Some(octet)
            }
        }
    }

    fn reads_binary(&mut self, binary: bool) {
        self.reading = if binary { Reading::Binary } else { Reading::default() };
    }

    fn command(&mut self, command: u8, buf: &mut BytesMut) -> ControlFlow<Option<TelnetEvent>> {
        match command {
            WILL => {
                let will = negotiation(buf, TelnetEvent::Will);
                if will == Some(TelnetEvent::Will(TelnetOption::Binary))
                    && self.binary_asked.load(Ordering::Relaxed)
                {
                    self.reads_binary(true);
                }
                ControlFlow::Break(will)
            }
            WONT => {
                let wont = negotiation(buf, TelnetEvent::Wont);
                if wont == Some(TelnetEvent::Wont(TelnetOption::Binary)) {
                    self.reads_binary(false);
                }
                ControlFlow::Break(wont)
            }
            DO => ControlFlow::Break(negotiation(buf, TelnetEvent::Do)),
            DONT => ControlFlow::Break(negotiation(buf, TelnetEvent::Dont)),
            SB => {
                buf.advance(2);
                self.subnegotiation = Some(Vec::new());
                ControlFlow::Continue(())
            }
            DATA_MARK => {
                buf.advance(2);
                self.discarding = self.urgent.load(Ordering::Relaxed);
                ControlFlow::Continue(())
            }
            _ => {
                buf.advance(2);
                let read = octet_of(command).and_then(|octet| self.character(octet));
                match read.filter(|_| !self.discarding || !is_discarded(command)) {
                    Some(octet) => ControlFlow::Break(Some(TelnetEvent::Character(octet))),
                    None => ControlFlow::Continue(()),
                }
            }
        }
    }
}

fn is_discarded(command: u8) -> bool {
    matches!(command, IAC | ERASE_CHARACTER | ERASE_LINE)
}

fn octet_of(command: u8) -> Option<u8> {
    match command {
        IAC => Some(IAC),
        INTERRUPT_PROCESS => Some(urf_term::INTERRUPT),
        END_OF_FILE => Some(urf_term::END_OF_FILE),
        SUSPEND => Some(urf_term::SUSPEND),
        ABORT | BREAK => Some(urf_term::QUIT),
        ERASE_CHARACTER => Some(urf_term::BACKSPACE),
        ERASE_LINE => Some(urf_term::KILL_LINE),
        _ => None,
    }
}

fn ended(said: &mut Vec<u8>, buf: &mut BytesMut) -> bool {
    loop {
        let byte = match buf[..] {
            [IAC, SE, ..] => {
                buf.advance(2);
                return true;
            }
            [IAC, command, ..] => {
                buf.advance(2);
                if command != IAC {
                    continue;
                }
                IAC
            }
            [] | [IAC] => return false,
            [byte, ..] => {
                buf.advance(1);
                byte
            }
        };
        if said.len() < LONGEST_KEPT {
            said.push(byte);
        }
    }
}

fn window(said: &[u8]) -> Option<SubnegotiationType> {
    let &[NAWS, c1, c0, r1, r0] = said else { return None };
    let (columns, rows) = (u16::from_be_bytes([c1, c0]), u16::from_be_bytes([r1, r0]));
    Some(SubnegotiationType::WindowSize(columns, rows))
}

fn negotiation(buf: &mut BytesMut, event: fn(TelnetOption) -> TelnetEvent) -> Option<TelnetEvent> {
    let &option = buf.get(2)?;
    buf.advance(3);
    Some(event(TelnetOption::from(option)))
}

pub struct Screen<S> {
    writer: Arc<Mutex<FramedWrite<WriteHalf<S>, nectar::TelnetCodec>>>,
    binary_asked: Arc<AtomicBool>,
}

impl<S> Clone for Screen<S> {
    fn clone(&self) -> Self {
        Self { writer: self.writer.clone(), binary_asked: self.binary_asked.clone() }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Screen<S> {
    async fn say(&self, events: impl IntoIterator<Item = TelnetEvent>) -> Result<(), Error> {
        let mut writer = self.writer.lock().await;
        for event in events {
            writer.send(event).await?;
        }
        Ok(())
    }

    async fn write_raw(&self, data: &[u8]) -> Result<(), Error> {
        let mut escaped = Vec::with_capacity(data.len());
        for &byte in data {
            escaped.push(byte);
            if byte == 0xFF {
                escaped.push(0xFF);
            }
        }
        let mut writer = self.writer.lock().await;
        writer.flush().await?;
        writer.get_mut().write_all(&escaped).await?;
        writer.get_mut().flush().await?;
        Ok(())
    }

    async fn set_binary(&self, binary: bool) -> Result<(), Error> {
        if self.binary_asked.swap(binary, Ordering::Relaxed) == binary {
            return Ok(());
        }
        let ours = if binary { TelnetEvent::Will } else { TelnetEvent::Wont };
        let theirs = if binary { TelnetEvent::Do } else { TelnetEvent::Dont };
        self.say([ours(TelnetOption::Binary), theirs(TelnetOption::Binary)]).await
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Sink for Screen<S> {
    async fn show(&mut self, data: Bytes) -> Result<(), String> {
        self.write_raw(&data).await.map_err(|e| e.to_string())
    }

    async fn set_terminal(&mut self, terminal: Terminal) -> Result<(), String> {
        match terminal {
            Terminal::Binary(binary) => self.set_binary(binary).await.map_err(|e| e.to_string()),
            Terminal::LocalEcho(_) | Terminal::Size(_) => Ok(()),
        }
    }

    async fn finish(&mut self) -> Result<(), String> {
        self.writer.lock().await.get_mut().shutdown().await.map_err(|e| e.to_string())
    }
}

/// Telnet stream wrapper — manages IAC negotiation, echo, and line input.
///
/// Splits the underlying stream into independent read/write halves.
pub struct TelnetStream<S: AsyncRead + AsyncWrite + Unpin> {
    /// Framed reader decoding telnet events from the client.
    pub reader: FramedRead<Either<ReadHalf<S>, Typed>, Decode>,
    pub screen: Screen<S>,
    /// Whether the server is responsible for echoing input back.
    pub echo: bool,
    /// Accumulates characters until a CR or LF completes the line.
    pub line_buf: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> TelnetStream<S> {
    /// Wrap a stream, splitting it into independent read/write halves.
    ///
    /// The reader uses [`Decode`], so each character arrives as a separate
    /// [`TelnetEvent::Character`].  The writer uses `nectar::TelnetCodec`
    /// in character mode (`message_mode = false`).
    pub fn new(stream: S, typed: Option<Typed>) -> Self {
        let (read_half, write_half) = tokio::io::split(stream);

        let mut write_codec = nectar::TelnetCodec::new(MAX_LINE_LENGTH);
        write_codec.message_mode = false;
        let writer = Arc::new(Mutex::new(FramedWrite::new(write_half, write_codec)));
        let urgent = typed.as_ref().map(Typed::urgent).unwrap_or_default();
        let decode = Decode { urgent, ..Decode::default() };
        let binary_asked = decode.binary_asked.clone();

        Self {
            reader: FramedRead::new(typed.map_or(Either::Left(read_half), Either::Right), decode),
            screen: Screen { writer, binary_asked },
            echo: true,
            line_buf: Vec::with_capacity(256),
        }
    }

    /// Send initial telnet negotiation: WILL ECHO + WILL SGA.
    pub async fn negotiate(&mut self) -> Result<(), Error> {
        self.screen
            .say([
                TelnetEvent::Will(TelnetOption::Echo),
                TelnetEvent::Will(TelnetOption::SuppressGoAhead),
            ])
            .await
    }

    pub async fn ask_for_window(&mut self) -> Result<(), Error> {
        self.reader.decoder_mut().window = true;
        self.screen.say([TelnetEvent::Do(TelnetOption::NAWS)]).await
    }

    /// Handle a telnet negotiation event.
    ///
    /// Accepts `DO ECHO` and `DO SGA` (options the server offered via
    /// `WILL` during [`negotiate`](Self::negotiate)), updates echo state
    /// on `DONT ECHO`, and rejects any unsolicited option requests.
    pub async fn answer(&mut self, event: &TelnetEvent) -> Result<(), Error> {
        let Some(refusal) = self.reply(event) else {
            return Ok(());
        };
        self.screen.say([refusal]).await
    }

    fn reply(&mut self, event: &TelnetEvent) -> Option<TelnetEvent> {
        match event {
            TelnetEvent::Do(TelnetOption::Echo) => {
                self.echo = true;
                None
            }
            TelnetEvent::Dont(TelnetOption::Echo) => {
                self.echo = false;
                None
            }
            TelnetEvent::Do(TelnetOption::SuppressGoAhead) => None,
            TelnetEvent::Do(TelnetOption::Binary) | TelnetEvent::Will(TelnetOption::Binary)
                if self.reader.decoder().binary_asked.load(Ordering::Relaxed) =>
            {
                None
            }
            TelnetEvent::Will(TelnetOption::NAWS) if self.reader.decoder().window => None,
            TelnetEvent::Do(opt) => Some(TelnetEvent::Wont(*opt)),
            TelnetEvent::Will(opt) => Some(TelnetEvent::Dont(*opt)),
            _ => None,
        }
    }

    /// Read a single line from the telnet client (CR- or LF-terminated).
    ///
    /// Characters are echoed back to the client when echo is active.
    /// Backspace (0x08, 0x7F) erases the last character.
    pub async fn read_line(&mut self) -> Result<String, Error> {
        self.line_buf.clear();
        loop {
            let event = self.reader.next().await.ok_or(Error::Closed)??;

            match event {
                TelnetEvent::Character(ch) => {
                    if let Some(line) = self.typed(ch, self.echo).await? {
                        return Ok(line);
                    }
                }
                other => self.answer(&other).await?,
            }
        }
    }

    /// Read a password (no echo). Only sends CR+LF when the line completes.
    pub async fn read_password(&mut self) -> Result<String, Error> {
        self.line_buf.clear();
        loop {
            let event = self.reader.next().await.ok_or(Error::Closed)??;

            match event {
                TelnetEvent::Character(ch) => {
                    if let Some(line) = self.typed(ch, false).await? {
                        // Send CR+LF so the cursor advances after Enter.
                        self.write_raw(b"\r\n").await?;
                        return Ok(line);
                    }
                }
                other => self.answer(&other).await?,
            }
        }
    }

    /// Write raw bytes to the client without CR/LF conversion.
    pub async fn write_raw(&mut self, data: &[u8]) -> Result<(), Error> {
        self.screen.write_raw(data).await
    }

    /// Process a single telnet character: accumulate, echo, handle editing.
    ///
    /// Delegates line editing to `urf_term::process_byte` and sends echo bytes
    /// via the telnet writer.  Returns `Some(line)` when CR or LF is received,
    /// completing the line.
    async fn typed(&mut self, ch: u8, echo: bool) -> Result<Option<String>, Error> {
        // Enforce max line length — silently ignore appends beyond the
        // limit, but still allow editing commands (backspace, ^U, ^W).
        if self.line_buf.len() >= MAX_LINE_LENGTH
            && !matches!(ch, 0x08 | 0x7F | 0x15 | 0x17 | 0x0D | 0x0A | 0x00)
        {
            return Ok(None);
        }

        let mut echo_buf = Vec::new();
        urf_term::process_byte(
            &mut self.line_buf,
            ch,
            &mut echo_buf,
            urf_term::LineEnding::CrLf,
            urf_term::Charset::Ascii,
        );

        if echo && !echo_buf.is_empty() {
            self.write_raw(&echo_buf).await?;
        }

        // process_byte appends \n as a line-complete sentinel on CR or LF.
        if self.line_buf.last() == Some(&b'\n') {
            let line_len = self.line_buf.len() - 1;
            let line = String::from_utf8_lossy(&self.line_buf[..line_len]).to_string();
            self.line_buf.clear();
            Ok(Some(line))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::DuplexStream;

    use super::*;

    #[tokio::test]
    async fn read_line_basic() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);

        // Write some characters + CR from the "client" side.
        let (mut client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            // Send raw bytes (no IAC framing needed for plain chars).
            client_write.write_all(b"hello\r").await.unwrap();
        });

        let line = ts.read_line().await.unwrap();
        assert_eq!(line, "hello");

        // Check echo was sent back.
        let mut echo_buf = vec![0u8; 256];
        use tokio::io::AsyncReadExt;
        let n = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            client_read.read(&mut echo_buf),
        )
        .await
        .unwrap()
        .unwrap();
        let echo = String::from_utf8_lossy(&echo_buf[..n]);
        assert_eq!(echo, "hello\r\n");
    }

    #[tokio::test]
    async fn a_line_feed_that_follows_no_carriage_return_ends_a_login_line() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);
        client.write_all(b"kz2x\nsecret\n").await.unwrap();
        client.shutdown().await.unwrap();

        assert_eq!(ts.read_line().await.unwrap(), "kz2x");
        assert_eq!(ts.read_password().await.unwrap(), "secret");

        let mut echo = [0; 8];
        client.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"kz2x\r\n\r\n");
    }

    #[tokio::test]
    async fn read_password_no_echo() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);

        let (mut client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            client_write.write_all(b"secret\r").await.unwrap();
        });

        let line = ts.read_password().await.unwrap();
        assert_eq!(line, "secret");

        // Only CR+LF should be echoed, not the password characters.
        let mut echo_buf = vec![0u8; 256];
        use tokio::io::AsyncReadExt;
        let n = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            client_read.read(&mut echo_buf),
        )
        .await
        .unwrap()
        .unwrap();
        let echo = String::from_utf8_lossy(&echo_buf[..n]);
        assert_eq!(echo, "\r\n");
    }

    #[tokio::test]
    async fn backspace_handling() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);

        let (_client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            // Type "hellp", backspace, "o", CR → "hello"
            client_write.write_all(b"hellp\x08o\r").await.unwrap();
        });

        let line = ts.read_line().await.unwrap();
        assert_eq!(line, "hello");
    }

    #[tokio::test]
    async fn a_typed_multibyte_character_is_echoed_whole() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);
        let (mut client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            client_write.write_all("caf\u{e9}\r".as_bytes()).await.unwrap();
        });

        assert_eq!(ts.read_line().await.unwrap(), "caf\u{e9}");

        use tokio::io::AsyncReadExt;
        let mut echo = vec![0u8; 256];
        let n = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            client_read.read(&mut echo),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(&echo[..n], "caf\u{e9}\r\n".as_bytes());
    }

    #[tokio::test]
    async fn dont_echo_turns_the_echo_off_in_any_phase() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);
        let (_client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            client_write.write_all(&[255, 254, 1, b'h', b'i', b'\r']).await.unwrap();
        });

        assert_eq!(ts.read_line().await.unwrap(), "hi");
        assert!(!ts.echo, "IAC DONT ECHO was answered");
        ts.answer(&TelnetEvent::Do(TelnetOption::Echo)).await.unwrap();
        assert!(ts.echo);
    }

    async fn events_from(chunks: &[&[u8]], count: usize) -> Vec<TelnetEvent> {
        use tokio::io::AsyncWriteExt;
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);
        let (_client_read, mut client_write) = tokio::io::split(client);
        let chunks: Vec<Vec<u8>> = chunks.iter().map(|c| c.to_vec()).collect();
        tokio::spawn(async move {
            for chunk in chunks {
                client_write.write_all(&chunk).await.unwrap();
                client_write.flush().await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            std::future::pending::<()>().await;
        });
        let mut events = Vec::new();
        while events.len() < count {
            let next = tokio::time::timeout(std::time::Duration::from_secs(5), ts.reader.next())
                .await
                .unwrap_or_else(|_| panic!("only {events:?} within five seconds"));
            events.push(next.unwrap().unwrap());
        }
        events
    }

    use nectar::constants::NOP;
    use tokio_util::codec::Decoder as _;

    const BINARY: u8 = 0;

    fn octets(mut decode: Decode, chunks: &[&[u8]]) -> Vec<u8> {
        let mut buf = BytesMut::new();
        let mut octets = Vec::new();
        for chunk in chunks {
            buf.extend_from_slice(chunk);
            while let Some(event) = decode.decode(&mut buf).unwrap() {
                if let TelnetEvent::Character(octet) = event {
                    octets.push(octet);
                }
            }
        }
        octets
    }

    fn typed(chunks: &[&[u8]]) -> Vec<u8> {
        octets(Decode::default(), chunks)
    }

    fn typed_when_asked_for_binary(chunks: &[&[u8]]) -> Vec<u8> {
        octets(Decode { binary_asked: Arc::new(true.into()), ..Decode::default() }, chunks)
    }

    #[test]
    fn cr_lf_is_read_as_one_carriage_return() {
        assert_eq!(typed(&[b"one\r\ntwo\r\n\r\n"]), b"one\rtwo\r\r");
    }

    #[test]
    fn cr_nul_is_read_as_one_carriage_return() {
        assert_eq!(typed(&[b"one\r\0two\r\0\r\0"]), b"one\rtwo\r\r");
    }

    #[test]
    fn a_line_end_split_across_reads_is_read_as_one_carriage_return() {
        assert_eq!(typed(&[b"one\r", b"\ntwo\r", b"\0three"]), b"one\rtwo\rthree");
    }

    #[test]
    fn a_carriage_return_is_read_before_the_octet_after_it_arrives() {
        assert_eq!(typed(&[b"one\r"]), b"one\r");
    }

    #[test]
    fn what_follows_a_lone_carriage_return_is_kept() {
        assert_eq!(typed(&[b"one\rtwo\r\r\n"]), b"one\rtwo\r\r");
        assert_eq!(typed(&[&[b'\r', IAC, IAC, b'\n']]), [b'\r', IAC, b'\n']);
    }

    #[test]
    fn a_line_feed_or_nul_that_follows_no_carriage_return_is_kept() {
        assert_eq!(typed(&[b"\n\0a\nb\0\r\n\r\0\0"]), b"\n\0a\nb\0\r\r\0");
    }

    #[test]
    fn a_line_feed_straight_after_a_pair_is_read_as_a_carriage_return() {
        assert_eq!(typed(&[b"a\r\n\nb"]), b"a\r\rb");
        assert_eq!(typed(&[b"a\r\0\nb"]), b"a\r\rb");
    }

    #[test]
    fn each_line_feed_of_a_run_after_a_pair_is_read_as_a_carriage_return() {
        assert_eq!(typed(&[b"a\r\n\n\n\nb\nc"]), b"a\r\r\r\rb\nc");
    }

    #[test]
    fn a_line_feed_after_a_pair_is_read_as_a_carriage_return_in_a_later_read() {
        assert_eq!(typed(&[b"a\r", b"\n", b"\n"]), b"a\r\r");
        assert_eq!(typed(&[&[b'a', b'\r', b'\n', IAC, NOP, b'\n']]), b"a\r\r");
    }

    #[test]
    fn a_line_feed_after_a_pair_and_another_octet_is_kept() {
        assert_eq!(typed(&[b"\r\n\0\n"]), b"\r\0\n");
        assert_eq!(typed(&[&[b'\r', b'\n', IAC, IAC, b'\n']]), [b'\r', IAC, b'\n']);
    }

    #[test]
    fn a_line_feed_sent_as_binary_after_a_pair_is_kept() {
        assert_eq!(
            typed_when_asked_for_binary(&[&[b'\r', b'\n', IAC, WILL, BINARY, b'\n', b'\n']]),
            b"\r\n\n"
        );
    }

    #[test]
    fn a_command_inside_a_line_end_does_not_make_it_two() {
        assert_eq!(typed(&[&[b'a', b'\r', IAC, NOP, b'\n', b'b']]), b"a\rb");
    }

    #[test]
    fn a_client_that_agreed_to_send_binary_is_read_octet_for_octet_until_it_stops() {
        assert_eq!(
            typed_when_asked_for_binary(&[
                b"a\r\n",
                &[IAC, WILL, BINARY],
                b"b\r\nc\r\0",
                &[IAC, WONT, BINARY],
                b"d\r\ne\r\0",
            ]),
            b"a\rb\r\nc\r\0d\re\r"
        );
    }

    #[test]
    fn binary_begins_and_ends_between_a_carriage_return_and_the_octet_after_it() {
        assert_eq!(
            typed_when_asked_for_binary(&[&[
                b'\r', IAC, WILL, BINARY, b'\n', b'\r', IAC, WONT, BINARY, b'\n',
            ]]),
            b"\r\n\r\n"
        );
    }

    #[test]
    fn a_client_that_offers_binary_unasked_is_not_read_as_sending_it() {
        assert_eq!(typed(&[&[IAC, WILL, BINARY], b"a\r\n"]), b"a\r");
    }

    #[test]
    fn a_client_that_refuses_binary_is_not_read_as_sending_it() {
        assert_eq!(typed_when_asked_for_binary(&[&[IAC, WONT, BINARY], b"a\r\n"]), b"a\r");
    }

    #[test]
    fn a_command_that_stands_for_a_key_is_read_as_the_octet_of_the_key() {
        assert_eq!(typed(&[&[b'a', IAC, 0xF4, b'b']]), b"a\x03b");
        assert_eq!(typed(&[&[b'a', IAC, 0xEC, b'b']]), b"a\x04b");
        assert_eq!(typed(&[&[b'a', IAC, 0xED, b'b']]), b"a\x1Ab");
        assert_eq!(typed(&[&[b'a', IAC, 0xEE, b'b']]), b"a\x1Cb");
        assert_eq!(typed(&[&[b'a', IAC, 0xF3, b'b']]), b"a\x1Cb");
        assert_eq!(typed(&[&[b'a', IAC, 0xF7, b'b']]), b"a\x08b");
        assert_eq!(typed(&[&[b'a', IAC, 0xF8, b'b']]), b"a\x15b");
    }

    #[test]
    fn a_key_sent_as_a_command_ends_the_run_of_line_ends_before_it_as_its_octet_does() {
        for key in [&[0x03][..], &[IAC, 0xF4]] {
            assert_eq!(typed(&[b"\r", key, b"\n"]), b"\r\x03\n");
            assert_eq!(typed(&[b"\r\n", key, b"\n"]), b"\r\x03\n");
        }
    }

    #[test]
    fn a_client_that_sends_binary_can_send_a_key_as_a_command() {
        assert_eq!(
            typed_when_asked_for_binary(&[&[IAC, WILL, BINARY, b'\r', IAC, 0xF4, b'\n']]),
            b"\r\x03\n"
        );
    }

    #[test]
    fn the_data_mark_after_an_interrupt_is_dropped() {
        assert_eq!(typed(&[&[b'a', IAC, 0xF4, IAC, 0xF2, b'b']]), b"a\x03b");
        assert_eq!(typed(&[&[b'a', IAC, 0xF4, IAC], &[0xF2, b'b']]), b"a\x03b");
    }

    struct Read<'a> {
        octets: &'a [u8],
        urgent_after: bool,
    }

    const fn ahead_of_a_mark(octets: &[u8]) -> Read<'_> {
        Read { octets, urgent_after: true }
    }

    const fn from_the_mark(octets: &[u8]) -> Read<'_> {
        Read { octets, urgent_after: false }
    }

    fn events_of(reads: &[Read<'_>]) -> Vec<TelnetEvent> {
        let mut decode = Decode::default();
        let mut buf = BytesMut::new();
        let mut events = Vec::new();
        for read in reads {
            decode.urgent.store(read.urgent_after, Ordering::Relaxed);
            buf.extend_from_slice(read.octets);
            while let Some(event) = decode.decode(&mut buf).unwrap() {
                events.push(event);
            }
        }
        events
    }

    fn characters(octets: &[u8]) -> Vec<TelnetEvent> {
        octets.iter().copied().map(TelnetEvent::Character).collect()
    }

    const AYT: u8 = 0xF6;

    #[test]
    fn data_ahead_of_a_synchs_mark_is_discarded() {
        let reads = [
            ahead_of_a_mark(&[b'l', b's', b'\r', IAC, IAC, b'x', IAC]),
            from_the_mark(&[DATA_MARK, b'w', b'\r']),
        ];
        assert_eq!(events_of(&reads), characters(b"w\r"));
    }

    #[test]
    fn a_command_ahead_of_a_synchs_mark_acts_unless_it_edits_the_data_discarded() {
        for (command, octet) in [
            (INTERRUPT_PROCESS, 0x03),
            (END_OF_FILE, 0x04),
            (SUSPEND, 0x1A),
            (ABORT, 0x1C),
            (BREAK, 0x1C),
        ] {
            let ahead = [b'a', IAC, command, b'b', IAC];
            let reads = [ahead_of_a_mark(&ahead), from_the_mark(&[DATA_MARK, b'c'])];
            assert_eq!(events_of(&reads), characters(&[octet, b'c']), "{command:#x}");
        }
        for command in [ERASE_CHARACTER, ERASE_LINE, NOP, AYT] {
            let ahead = [b'a', IAC, command, b'b', IAC];
            let reads = [ahead_of_a_mark(&ahead), from_the_mark(&[DATA_MARK, b'c'])];
            assert_eq!(events_of(&reads), characters(b"c"), "{command:#x}");
        }
    }

    #[test]
    fn an_option_ahead_of_a_synchs_mark_is_negotiated() {
        let reads = [
            ahead_of_a_mark(&[b'a', IAC, DO, 24, b'b', IAC, WILL]),
            ahead_of_a_mark(&[1, b'c', IAC, SB, 31, 0, 80, 0, 24, IAC, SE, b'd', IAC]),
            from_the_mark(&[DATA_MARK, b'e']),
        ];
        let read = [
            TelnetEvent::Do(TelnetOption::from(24)),
            TelnetEvent::Will(TelnetOption::Echo),
            TelnetEvent::Character(b'e'),
        ];
        assert_eq!(events_of(&reads), read);
    }

    #[test]
    fn a_synch_behind_another_has_the_data_between_their_marks_discarded() {
        let reads = [
            ahead_of_a_mark(&[b'a', IAC]),
            ahead_of_a_mark(&[DATA_MARK, b'b', IAC]),
            from_the_mark(&[DATA_MARK, b'c']),
        ];
        assert_eq!(events_of(&reads), characters(b"c"));
    }

    #[test]
    fn data_is_discarded_as_far_as_the_mark_when_the_urgent_data_ends_before_it() {
        let reads =
            [ahead_of_a_mark(b"a"), from_the_mark(b"b"), from_the_mark(&[IAC, DATA_MARK, b'c'])];
        assert_eq!(events_of(&reads), characters(b"c"));
    }

    #[test]
    fn a_line_end_with_a_synchs_mark_in_it_is_discarded_whole() {
        let reads = [ahead_of_a_mark(&[b'\r', IAC]), from_the_mark(&[DATA_MARK, b'\n', b'a'])];
        assert_eq!(events_of(&reads), characters(b"a"));
    }

    #[test]
    fn a_data_mark_that_is_not_urgent_discards_nothing() {
        assert_eq!(typed(&[&[b'a', IAC, DATA_MARK, b'b']]), b"ab");
    }

    #[tokio::test]
    async fn a_doubled_iac_is_read_as_one_0xff() {
        assert_eq!(
            events_from(&[&[b'a', IAC, IAC, b'b']], 3).await,
            [
                TelnetEvent::Character(b'a'),
                TelnetEvent::Character(IAC),
                TelnetEvent::Character(b'b')
            ]
        );
    }

    #[tokio::test]
    async fn a_doubled_iac_after_a_command_is_read_as_one_0xff() {
        assert_eq!(events_from(&[&[IAC, NOP, IAC, IAC]], 1).await, [TelnetEvent::Character(IAC)]);
    }

    #[tokio::test]
    async fn a_doubled_iac_split_across_reads_is_read_as_one_0xff() {
        assert_eq!(
            events_from(&[&[b'a', IAC], &[IAC, b'b']], 3).await,
            [
                TelnetEvent::Character(b'a'),
                TelnetEvent::Character(IAC),
                TelnetEvent::Character(b'b')
            ]
        );
    }

    #[tokio::test]
    async fn a_subnegotiation_is_passed_over() {
        assert_eq!(
            events_from(&[&[IAC, SB, 31, 0, 80, 0, 24, IAC, SE, b'x']], 1).await,
            [TelnetEvent::Character(b'x')]
        );
    }

    #[tokio::test]
    async fn a_negotiation_split_across_reads_is_read_whole() {
        assert_eq!(
            events_from(&[&[IAC, DO], &[0, b'x']], 2).await,
            [TelnetEvent::Do(TelnetOption::Binary), TelnetEvent::Character(b'x')]
        );
    }

    #[tokio::test]
    async fn each_negotiating_verb_is_read_as_its_event() {
        assert_eq!(
            events_from(&[&[IAC, WILL, 1, IAC, WONT, 3, IAC, DO, 24, IAC, DONT, 31]], 4).await,
            [
                TelnetEvent::Will(TelnetOption::Echo),
                TelnetEvent::Wont(TelnetOption::SuppressGoAhead),
                TelnetEvent::Do(TelnetOption::from(24)),
                TelnetEvent::Dont(TelnetOption::from(31)),
            ]
        );
    }

    #[tokio::test]
    async fn a_subnegotiation_split_inside_its_end_is_passed_over() {
        assert_eq!(
            events_from(&[&[b'a', IAC, SB, 31, 0, 80, IAC], &[SE, b'x']], 2).await,
            [TelnetEvent::Character(b'a'), TelnetEvent::Character(b'x')]
        );
    }

    async fn asked_for_its_window() -> (tokio::io::DuplexStream, TelnetStream<DuplexStream>) {
        use tokio::io::AsyncReadExt;
        let (mut client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);
        ts.ask_for_window().await.unwrap();
        let mut asked = [0; 3];
        client.read_exact(&mut asked).await.unwrap();
        assert_eq!(asked, [IAC, DO, 31]);
        (client, ts)
    }

    async fn next(ts: &mut TelnetStream<DuplexStream>) -> TelnetEvent {
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), ts.reader.next());
        next.await.unwrap().unwrap().unwrap()
    }

    fn window(columns: u16, rows: u16) -> TelnetEvent {
        TelnetEvent::Subnegotiate(SubnegotiationType::WindowSize(columns, rows))
    }

    #[tokio::test]
    async fn a_client_asked_for_its_window_is_read_each_time_it_gives_the_size() {
        use tokio::io::AsyncWriteExt;
        let (mut client, mut ts) = asked_for_its_window().await;
        client.write_all(&[IAC, SB, 31, 0, 80, 0, 24, IAC, SE, b'x']).await.unwrap();
        assert_eq!(next(&mut ts).await, window(80, 24));
        assert_eq!(next(&mut ts).await, TelnetEvent::Character(b'x'));
        client.write_all(&[IAC, SB, 31, 1, 0, 0, IAC, IAC, IAC, SE]).await.unwrap();
        assert_eq!(next(&mut ts).await, window(256, 255));
    }

    #[tokio::test]
    async fn a_window_of_the_wrong_length_and_any_other_subnegotiation_are_passed_over() {
        use tokio::io::AsyncWriteExt;
        let (mut client, mut ts) = asked_for_its_window().await;
        client.write_all(&[IAC, SB, 31, 0, 80, 0, IAC, SE]).await.unwrap();
        client.write_all(&[IAC, SB, 31, 0, 80, 0, 24, 0, IAC, SE]).await.unwrap();
        client.write_all(&[IAC, SB, 24, 0, 80, 0, 24, IAC, SE]).await.unwrap();
        client.write_all(&[IAC, SB, IAC, SE, b'x']).await.unwrap();
        assert_eq!(next(&mut ts).await, TelnetEvent::Character(b'x'));
    }

    #[tokio::test]
    async fn an_offer_of_the_window_is_refused_unless_it_was_asked_for() {
        let (_client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);
        let offered = TelnetEvent::Will(TelnetOption::NAWS);
        assert_eq!(ts.reply(&offered), Some(TelnetEvent::Dont(TelnetOption::NAWS)));
        ts.ask_for_window().await.unwrap();
        assert_eq!(ts.reply(&offered), None);
    }

    #[tokio::test]
    async fn negotiate_sends_will_echo_sga() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server, None);

        ts.negotiate().await.unwrap();
        drop(ts);

        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 64];
        let (mut client_read, _) = tokio::io::split(client);
        let n =
            tokio::time::timeout(std::time::Duration::from_millis(100), client_read.read(&mut buf))
                .await
                .unwrap()
                .unwrap();

        // Should contain IAC WILL ECHO and IAC WILL SGA.
        let data = &buf[..n];
        assert!(data.windows(3).any(|w| w == [255, 251, 1])); // IAC WILL ECHO
        assert!(data.windows(3).any(|w| w == [255, 251, 3])); // IAC WILL SGA
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::sample::Index;
        use tokio_util::codec::Decoder as _;

        use super::super::*;

        fn events(chunks: &[&[u8]]) -> Vec<TelnetEvent> {
            events_from(Decode::default(), chunks)
        }

        fn events_from(mut codec: Decode, chunks: &[&[u8]]) -> Vec<TelnetEvent> {
            let mut buf = BytesMut::new();
            let mut events = Vec::new();
            for chunk in chunks {
                buf.extend_from_slice(chunk);
                while let Some(event) = codec.decode(&mut buf).unwrap() {
                    events.push(event);
                }
            }
            events
        }

        fn stream() -> impl Strategy<Value = Vec<u8>> {
            let byte = prop_oneof![
                4 => any::<u8>(),
                3 => Just(IAC),
                2 => proptest::sample::select(vec![WILL, WONT, DO, DONT, SB, SE]),
                2 => proptest::sample::select(vec![b'\r', b'\n', 0]),
            ];
            prop::collection::vec(byte, 0..64)
        }

        fn data() -> impl Strategy<Value = Vec<u8>> {
            let octet = prop_oneof![
                any::<u8>(),
                Just(IAC),
                proptest::sample::select(vec![b'\r', b'\n', 0]),
            ];
            prop::collection::vec(octet, 0..64)
        }

        fn characters(data: Vec<u8>) -> Vec<TelnetEvent> {
            data.into_iter().map(TelnetEvent::Character).collect()
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn data_with_a_nul_after_each_cr_decodes_to_itself_but_for_the_lfs_straight_after_one(
                data in data(),
            ) {
                let mut sent = Vec::new();
                let mut read = Vec::new();
                for &octet in &data {
                    match octet {
                        b'\r' => sent.extend([b'\r', 0]),
                        IAC => sent.extend([IAC, IAC]),
                        _ => sent.push(octet),
                    }
                    let after_cr = read.last() == Some(&b'\r');
                    read.push(if after_cr && octet == b'\n' { b'\r' } else { octet });
                }
                prop_assert_eq!(events(&[&sent]), characters(read));
            }

            #[test]
            fn binary_data_with_its_iacs_doubled_decodes_to_itself(data in data()) {
                let sent: Vec<u8> = data
                    .iter()
                    .flat_map(|&b| std::iter::repeat_n(b, if b == IAC { 2 } else { 1 }))
                    .collect();
                let agreed = Decode { reading: Reading::Binary, ..Decode::default() };
                prop_assert_eq!(events_from(agreed, &[&sent]), characters(data));
            }

            #[test]
            fn a_window_given_with_its_iacs_doubled_decodes_to_its_size(
                (columns, rows) in any::<(u16, u16)>(),
            ) {
                let size = [columns.to_be_bytes(), rows.to_be_bytes()].concat();
                let doubled = size
                    .into_iter()
                    .flat_map(|b| std::iter::repeat_n(b, if b == IAC { 2 } else { 1 }));
                let sent: Vec<u8> =
                    [IAC, SB, 31].into_iter().chain(doubled).chain([IAC, SE]).collect();
                let asked = Decode { window: true, ..Decode::default() };
                let window = SubnegotiationType::WindowSize(columns, rows);
                prop_assert_eq!(events_from(asked, &[&sent]), [TelnetEvent::Subnegotiate(window)]);
            }

            #[test]
            fn any_bytes_from_a_client_asked_for_its_window_and_binary_decode_the_same_however_split(
                stream in stream(),
                at in any::<Index>(),
            ) {
                let asked = || Decode {
                    window: true,
                    binary_asked: Arc::new(true.into()),
                    ..Decode::default()
                };
                let (first, rest) = stream.split_at(at.index(stream.len() + 1));
                prop_assert_eq!(
                    events_from(asked(), &[first, rest]),
                    events_from(asked(), &[&stream])
                );
            }

            #[test]
            fn any_bytes_decode_the_same_however_they_are_split(
                stream in stream(),
                at in any::<Index>(),
            ) {
                let (first, rest) = stream.split_at(at.index(stream.len() + 1));
                prop_assert_eq!(events(&[first, rest]), events(&[&stream]));
            }
        }
    }
}
