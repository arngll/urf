// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::ops::Range;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{
    Applied, CMD_CHANNEL_CAP, Change, Charset, Cmd, Config, EchoPolicy, Error, LineEnding, Mode,
    Read, ReadRequest, Tty, TtyReader, TtyState, TtyWriter, edit, held_raw,
};

const CHUNK: usize = 4096;

pub trait Control: Send + 'static {
    fn apply(
        &mut self,
        change: Change,
        written: u64,
    ) -> impl std::future::Future<Output = Result<Applied, Error>> + Send;

    fn drain(
        &mut self,
        written: u64,
    ) -> impl std::future::Future<Output = Result<(), Error>> + Send;

    fn echo(
        &mut self,
    ) -> impl std::future::Future<Output = Result<Option<EchoPolicy>, Error>> + Send;
}

struct Run {
    length: usize,
    echoed: bool,
}

#[derive(Default)]
struct Unechoed(VecDeque<Range<u64>>);

impl Unechoed {
    fn add(&mut self, received: Range<u64>) {
        match self.0.back_mut() {
            Some(last) if last.end == received.start => last.end = received.end,
            _ => self.0.push_back(received),
        }
    }

    fn remove_before(&mut self, offset: u64) {
        while let Some(first) = self.0.front_mut() {
            if first.end > offset {
                first.start = first.start.max(offset);
                break;
            }
            self.0.pop_front();
        }
    }

    fn run_at(&self, offset: u64) -> Run {
        let length = |end: u64| usize::try_from(end - offset).unwrap_or(usize::MAX);
        match self.0.iter().find(|range| range.end > offset) {
            Some(range) if range.start > offset => {
                Run { length: length(range.start), echoed: true }
            }
            Some(range) => Run { length: length(range.end), echoed: false },
            None => Run { length: usize::MAX, echoed: true },
        }
    }
}

struct Remote<I, O, C> {
    input: I,
    output: O,
    control: C,
    state: TtyState,
    unechoed: Unechoed,
    parent_edited_to: u64,
    received: u64,
    written: u64,
    write_failed: bool,
}

impl<I, O, C> Remote<I, O, C>
where
    I: AsyncRead + Unpin + Send + 'static,
    O: AsyncWrite + Unpin + Send + 'static,
    C: Control,
{
    async fn take(&mut self, max_size: usize) -> Option<Read> {
        match self.state.mode {
            Mode::Cooked => self.take_cooked(max_size).await,
            Mode::Raw => held_raw(&mut self.state, max_size).map(Read::Raw),
        }
    }

    async fn take_cooked(&mut self, max_size: usize) -> Option<Read> {
        while !self.state.input.is_empty() {
            let run = self.unechoed.run_at(self.next_offset());
            if !run.echoed {
                self.state.echo = self.control.echo().await.unwrap_or(None);
            }
            let (echo, read) = edit(&mut self.state, run.length, max_size);
            if !run.echoed {
                self.write(&echo).await;
            }
            self.unechoed.remove_before(self.next_offset());
            if read.is_some() {
                return read;
            }
        }
        None
    }

    fn next_offset(&self) -> u64 {
        let held = u64::try_from(self.state.input.len()).unwrap_or(u64::MAX);
        self.received.saturating_sub(held)
    }

    async fn receive(&mut self, chunk: &mut [u8]) -> Result<(), Error> {
        let Ok(n @ 1..) = self.input.read(chunk).await else {
            return Err(Error::Disconnected);
        };
        let start = self.received;
        self.received += u64::try_from(n).unwrap_or(u64::MAX);
        let received = &mut chunk[..n];
        match self.state.mode {
            Mode::Cooked => {
                for byte in received.iter_mut().filter(|byte| **byte == b'\n') {
                    *byte = b'\r';
                }
            }
            Mode::Raw => {
                let start = start.max(self.parent_edited_to);
                if start < self.received {
                    self.unechoed.add(start..self.received);
                }
            }
        }
        self.state.input.extend_from_slice(received);
        Ok(())
    }

    async fn receive_up_to(&mut self, offset: u64) -> Result<(), Error> {
        let mut chunk = vec![0; CHUNK];
        while let Some(due @ 1..) = offset.checked_sub(self.received) {
            let room = usize::try_from(due).unwrap_or(CHUNK).min(CHUNK);
            self.receive(&mut chunk[..room]).await?;
        }
        Ok(())
    }

    async fn write(&mut self, data: &[u8]) {
        if self.output.write_all(data).await.is_ok() && self.output.flush().await.is_ok() {
            self.written += u64::try_from(data.len()).unwrap_or(u64::MAX);
        } else {
            self.write_failed = true;
        }
    }

    async fn drain(&mut self) -> Result<(), Error> {
        let flushed = self.output.flush().await;
        self.control.drain(self.written).await?;
        if self.write_failed || flushed.is_err() { Err(Error::Disconnected) } else { Ok(()) }
    }

    async fn change(&mut self, change: Change) {
        let _ = self.output.flush().await;
        let Ok(Applied { read, partial_line }) = self.control.apply(change, self.written).await
        else {
            return;
        };
        match change {
            Change::Mode(mode) => {
                let _ = self.receive_up_to(read).await;
                self.parent_edited_to = read.saturating_add(partial_line);
                self.state.mode = mode;
            }
            Change::Echo(echo) => self.state.echo = echo,
            Change::Charset(charset) => self.state.charset = charset,
            Change::Keys(keys) => self.state.keys = keys,
        }
    }

    async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Write { data, .. } => self.write(&data).await,
            Cmd::Unread(data) => self.state.put_back(&data),
            Cmd::Flush(done) => {
                if self.drain().await.is_ok() {
                    let _ = done.send(());
                }
            }
            Cmd::Apply(change, done) => {
                self.change(change).await;
                let _ = done.send(self.state.applied());
            }
            Cmd::Settings(done) => {
                let _ = done.send(self.state.settings());
            }
        }
    }

    async fn read(
        &mut self,
        request: &mut ReadRequest,
        commands: &mut mpsc::Receiver<Cmd>,
    ) -> Result<Read, Error> {
        let mut chunk = vec![0; CHUNK];
        while !request.reply.is_closed() {
            if let Some(read) = self.take(request.max_size).await {
                return Ok(read);
            }
            tokio::select! {
                biased;
                cmd = commands.recv() => match cmd {
                    Some(cmd) => self.command(cmd).await,
                    None => return Err(Error::Disconnected),
                },
                () = request.reply.closed() => {}
                received = self.receive(&mut chunk) => received?,
            }
        }
        Err(Error::Disconnected)
    }

    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Cmd>,
        mut reads: mpsc::Receiver<ReadRequest>,
    ) {
        let mut reading = true;
        loop {
            tokio::select! {
                biased;
                cmd = commands.recv() => match cmd {
                    Some(cmd) => self.command(cmd).await,
                    None => break,
                },
                request = reads.recv(), if reading => {
                    let Some(mut request) = request else {
                        reading = false;
                        continue;
                    };
                    let result = self.read(&mut request, &mut commands).await;
                    self.state.answer(request, result);
                }
            }
        }
        let _ = self.output.shutdown().await;
    }
}

pub fn spawn<I, O, C>(input: I, output: O, control: C, mode: Mode) -> Tty
where
    I: AsyncRead + Unpin + Send + 'static,
    O: AsyncWrite + Unpin + Send + 'static,
    C: Control,
{
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAP);
    let (read_tx, read_rx) = mpsc::channel(1);
    let remote = Remote {
        input,
        output,
        control,
        state: TtyState::new(Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::Lf,
            mode,
            charset: Charset::Ascii,
        }),
        unechoed: Unechoed::default(),
        parent_edited_to: 0,
        received: 0,
        written: 0,
        write_failed: false,
    };
    tokio::spawn(remote.run(cmd_rx, read_rx));
    Tty::new(TtyReader { cmd_tx: cmd_tx.clone(), read_tx, pending: None }, TtyWriter { cmd_tx })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    use super::*;
    use crate::{LineOrKey, Typed};

    #[derive(Clone, Default)]
    struct Parent {
        asked: Arc<Mutex<Vec<String>>>,
        delivered: Arc<AtomicU64>,
        partial_line: Arc<AtomicU64>,
        echo: Arc<Mutex<Option<EchoPolicy>>>,
        gone: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Parent {
        fn has_delivered(&self, bytes: u64) {
            self.delivered.store(bytes, Ordering::Relaxed);
        }

        fn is_editing(&self, bytes: u64) {
            self.partial_line.store(bytes, Ordering::Relaxed);
        }

        fn echoes(&self, echo: EchoPolicy) {
            *self.echo.lock().unwrap() = Some(echo);
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl Control for Parent {
        async fn apply(&mut self, change: Change, written: u64) -> Result<Applied, Error> {
            self.asked.lock().unwrap().push(format!("{change:?} after {written}"));
            if let Change::Echo(echo) = change {
                *self.echo.lock().unwrap() = echo;
            }
            Ok(Applied {
                read: self.delivered.load(Ordering::Relaxed),
                partial_line: self.partial_line.load(Ordering::Relaxed),
            })
        }

        async fn drain(&mut self, written: u64) -> Result<(), Error> {
            self.asked.lock().unwrap().push(format!("drain {written}"));
            if self.gone.load(Ordering::Relaxed) { Err(Error::Disconnected) } else { Ok(()) }
        }

        async fn echo(&mut self) -> Result<Option<EchoPolicy>, Error> {
            Ok(*self.echo.lock().unwrap())
        }
    }

    fn session(mode: Mode) -> (DuplexStream, Parent, Tty) {
        let (caller, ours) = tokio::io::duplex(256);
        let (input, output) = tokio::io::split(ours);
        let parent = Parent::default();
        let tty = spawn(input, output, parent.clone(), mode);
        (caller, parent, tty)
    }

    async fn line(tty: &mut Tty) -> Bytes {
        let read = tokio::time::timeout(Duration::from_secs(5), tty.read_line());
        match read.await.expect("a line within five seconds").unwrap() {
            Typed::Line(line) => line,
            Typed::TooLong => panic!("the line is too long"),
        }
    }

    async fn raw(tty: &mut Tty) -> Vec<u8> {
        let mut buf = [0; 64];
        let read = tokio::time::timeout(Duration::from_secs(5), tty.read_raw_bytes(&mut buf));
        let n = read.await.expect("bytes within five seconds").unwrap();
        buf[..n].to_vec()
    }

    async fn heard(mut caller: DuplexStream, tty: Tty) -> String {
        drop(tty);
        let mut heard = String::new();
        let read = tokio::time::timeout(Duration::from_secs(5), caller.read_to_string(&mut heard));
        read.await.expect("the output ends within five seconds").unwrap();
        heard
    }

    #[tokio::test]
    async fn lines_come_from_standard_input_and_a_mode_is_set_after_what_was_written() {
        let (mut caller, parent, mut tty) = session(Mode::Cooked);

        caller.write_all(b"hello\nab\x15").await.unwrap();
        assert_eq!(line(&mut tty).await, "hello");
        tty.send("prompt>\n").await.unwrap();
        parent.has_delivered(6);
        tty.set_mode(Mode::Raw);
        let mut buf = [0; 16];
        let n = tty.read_raw_bytes(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ab\x15");
        tty.flush().await.unwrap();
        let mut heard = [0; 8];
        caller.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"prompt>\n");
        assert_eq!(parent.asked(), ["Mode(Raw) after 8", "drain 8"]);
        drop(caller);
        assert_eq!(tty.read_raw_bytes(&mut buf).await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn a_flush_fails_when_the_parent_does_not_say_the_output_has_gone() {
        let (_caller, parent, mut tty) = session(Mode::Cooked);
        tty.send("one\n").await.unwrap();
        assert_eq!(tty.flush().await, Ok(()));
        parent.gone.store(true, Ordering::Relaxed);
        assert_eq!(tty.flush().await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn a_flush_fails_once_a_write_to_the_parent_has() {
        let (caller, _parent, mut tty) = session(Mode::Cooked);
        drop(caller);
        tty.send("one\n").await.unwrap();
        assert_eq!(tty.flush().await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn an_empty_line_from_the_parent_is_an_empty_line() {
        let (mut caller, _parent, mut tty) = session(Mode::Cooked);
        caller.write_all(b"a\n\nb\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "a");
        assert_eq!(line(&mut tty).await, "");
        assert_eq!(line(&mut tty).await, "b");
    }

    #[tokio::test]
    async fn a_line_too_long_from_the_parent_is_not_taken_and_the_next_one_is() {
        let (mut caller, _parent, mut tty) = session(Mode::Cooked);
        let feeding = tokio::spawn(async move {
            caller.write_all(&[&[b'x'; 4097][..], b"\nnext\n"].concat()).await.unwrap();
            caller
        });
        assert_eq!(tty.read_line().await, Ok(Typed::TooLong));
        assert_eq!(line(&mut tty).await, "next");
        feeding.await.unwrap();
    }

    #[tokio::test]
    async fn a_line_typed_ahead_with_cr_alone_is_one_line_after_it_is_put_back() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        caller.write_all(b"hello\r").await.unwrap();
        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"hello\r");

        parent.has_delivered(6);
        tty.unread(&typed);
        caller.write_all(b"bye\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(line(&mut tty).await, "bye");
    }

    #[tokio::test]
    async fn the_lf_of_a_pair_read_raw_and_put_back_ends_no_line() {
        let (mut caller, parent, mut tty) = session(Mode::Cooked);
        caller.write_all(b"C N7LEM\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "C N7LEM");

        parent.has_delivered(8);
        tty.set_mode(Mode::Raw);
        caller.write_all(b"\nhello\r\n").await.unwrap();
        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"\nhello\r\n");

        parent.has_delivered(16);
        tty.unread(&typed);
        caller.write_all(b"bye\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(line(&mut tty).await, "bye");
    }

    #[tokio::test]
    async fn an_empty_line_typed_after_a_line_put_back_is_an_empty_line() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        caller.write_all(b"hello\r").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(6);
        tty.unread(&typed);
        caller.write_all(b"\nbye\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(line(&mut tty).await, "");
        assert_eq!(line(&mut tty).await, "bye");
    }

    #[tokio::test]
    async fn the_editing_characters_in_what_is_put_back_edit_it() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        caller.write_all(b"junk\x15helx\x08lp\x7fo you\x17\r").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(20);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "hello ");
    }

    #[tokio::test]
    async fn a_backspace_put_back_erases_a_whole_character_once_the_session_says_utf_8() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        caller.write_all("caf\u{e9}\x08e\r".as_bytes()).await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(8);
        tty.writer().apply(Change::Charset(Charset::Utf8)).await.unwrap();
        assert_eq!(tty.writer().settings().await.unwrap().charset, Charset::Utf8);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "cafe");
    }

    #[tokio::test]
    async fn what_the_parent_sent_raw_before_it_went_cooked_is_read_as_typed() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        caller.write_all(b"a").await.unwrap();
        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"a");

        caller.write_all(b"b\r\nc\n").await.unwrap();
        parent.has_delivered(4);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "ab");
        assert_eq!(line(&mut tty).await, "c");
    }

    #[tokio::test]
    async fn what_was_on_its_way_when_the_mode_changed_follows_what_is_put_back() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"a").await.unwrap();
        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"a");
        let mut buf = [0; 64];
        tokio::select! {
            biased;
            read = tty.read_raw_bytes(&mut buf) => panic!("{read:?}"),
            () = tokio::task::yield_now() => {}
        }

        caller.write_all(b"b\r").await.unwrap();
        parent.has_delivered(3);
        tty.set_mode(Mode::Cooked);
        tty.unread(&typed);
        tty.send("Connected\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "ab");
        assert_eq!(heard(caller, tty).await, "Connected\nab\n");
    }

    #[tokio::test]
    async fn a_line_held_when_the_session_goes_raw_is_read_with_a_cr() {
        let (mut caller, parent, mut tty) = session(Mode::Cooked);
        caller.write_all(b"one\ntwo\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "one");
        parent.has_delivered(8);
        assert_eq!(raw(&mut tty).await, b"two\r");
    }

    #[tokio::test]
    async fn a_session_that_starts_raw_reads_every_byte_as_it_came_and_still_asks_for_raw() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        caller.write_all(b"\n\0\r\n\x08\n").await.unwrap();
        parent.has_delivered(6);
        assert_eq!(raw(&mut tty).await, b"\n\0\r\n\x08\n");
        assert_eq!(parent.asked(), ["Mode(Raw) after 0"]);
    }

    #[tokio::test]
    async fn what_is_put_back_is_echoed_as_it_is_edited_when_the_parent_echoes_characters() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"helx\x08lo\r\nbye\r").await.unwrap();
        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"helx\x08lo\r\nbye\r");

        parent.has_delivered(13);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "hello");
        tty.send("Connect canceled\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "bye");
        assert_eq!(heard(caller, tty).await, "helx\x08 \x08lo\nConnect canceled\nbye\n");
    }

    #[tokio::test]
    async fn what_is_put_back_is_echoed_a_line_at_a_time_when_the_parent_echoes_lines() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        parent.echoes(EchoPolicy::Line);
        caller.write_all(b"helx\x08lo\r").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(8);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(heard(caller, tty).await, "hello\n");
    }

    #[tokio::test]
    async fn what_is_put_back_is_not_echoed_when_the_parent_does_not_echo() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        caller.write_all(b"hello\r").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(6);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(heard(caller, tty).await, "");
    }

    #[tokio::test]
    async fn what_is_put_back_is_not_echoed_once_the_session_has_turned_echo_off() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"secret\r").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(7);
        tty.writer().set_echo(None).await.unwrap();
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "secret");
        assert_eq!(heard(caller, tty).await, "");
    }

    #[tokio::test]
    async fn a_line_the_parent_edited_is_not_echoed_after_it_is_read_raw_and_put_back() {
        let (mut caller, parent, mut tty) = session(Mode::Cooked);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"one\ntwo\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "one");

        parent.has_delivered(8);
        assert_eq!(raw(&mut tty).await, b"two\r");
        caller.write_all(b"x\r").await.unwrap();
        assert_eq!(raw(&mut tty).await, b"x\r");

        parent.has_delivered(10);
        tty.unread(b"two\rx\r");
        assert_eq!(line(&mut tty).await, "two");
        assert_eq!(line(&mut tty).await, "x");
        assert_eq!(heard(caller, tty).await, "x\n");
    }

    #[tokio::test]
    async fn only_the_part_of_a_line_that_was_read_raw_is_echoed() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"hel").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(3);
        tty.unread(&typed);
        caller.write_all(b"lo\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(heard(caller, tty).await, "hel");
    }

    #[tokio::test]
    async fn the_part_of_a_line_the_parent_had_edited_when_the_session_went_raw_is_not_echoed() {
        let (mut caller, parent, mut tty) = session(Mode::Cooked);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"one\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "one");
        parent.has_delivered(4);
        parent.is_editing(3);
        caller.write_all(b"hello\r").await.unwrap();
        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"hello\r");

        parent.has_delivered(10);
        parent.is_editing(0);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(heard(caller, tty).await, "lo\n");
    }

    #[tokio::test]
    async fn what_was_echoed_is_not_echoed_again_when_it_is_put_back_again() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"hel").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(3);
        tty.unread(&typed);
        let mut echoed = [0; 3];
        tokio::select! {
            read = caller.read_exact(&mut echoed) => read.unwrap(),
            line = tty.read_line() => panic!("{line:?}"),
        };
        assert_eq!(&echoed, b"hel");

        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"hel");
        tty.unread(&typed);
        caller.write_all(b"lo\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "hello");
        assert_eq!(heard(caller, tty).await, "");
    }

    #[tokio::test]
    async fn the_echo_counts_as_output_written_before_the_next_change() {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"hello\r").await.unwrap();
        let typed = raw(&mut tty).await;

        parent.has_delivered(6);
        tty.unread(&typed);
        assert_eq!(line(&mut tty).await, "hello");
        tty.writer().apply(Change::Mode(Mode::Raw)).await.unwrap();
        assert_eq!(
            parent.asked(),
            ["Mode(Raw) after 0", "Mode(Cooked) after 0", "Mode(Raw) after 6"]
        );
    }

    async fn key(tty: &mut Tty) -> (Bytes, u8) {
        let read = tokio::time::timeout(Duration::from_secs(5), tty.read_line_or_key());
        match read.await.expect("a key within five seconds").unwrap() {
            LineOrKey::Key { typed, key } => (typed, key),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_key_from_the_parent_ends_the_read_and_what_follows_it_is_the_next_line() {
        let (mut caller, parent, mut tty) = session(Mode::Cooked);
        parent.echoes(EchoPolicy::Character);
        caller.write_all(b"ls\x03\x04\x1a\x1cpwd\n").await.unwrap();
        assert_eq!(key(&mut tty).await, (Bytes::from_static(b"ls"), 0x03));
        assert_eq!(key(&mut tty).await, (Bytes::new(), 0x04));
        assert_eq!(key(&mut tty).await, (Bytes::new(), 0x1A));
        assert_eq!(key(&mut tty).await, (Bytes::new(), 0x1C));
        assert_eq!(line(&mut tty).await, "pwd");
        assert_eq!(parent.asked(), ["Keys(Unix) after 0", "Keys(None) after 0"]);
        assert_eq!(heard(caller, tty).await, "");
    }

    #[tokio::test]
    async fn a_session_that_reads_lines_asks_the_parent_for_no_keys_and_keeps_them_in_the_line() {
        let (mut caller, parent, mut tty) = session(Mode::Cooked);
        caller.write_all(b"ls\x03\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "ls\x03");
        assert_eq!(parent.asked(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_key_after_the_longest_line_from_the_parent_is_taken_with_it() {
        let (mut caller, _parent, mut tty) = session(Mode::Cooked);
        let feeding = tokio::spawn(async move {
            caller.write_all(&[&[b'x'; 4096][..], b"\x03"].concat()).await.unwrap();
            caller
        });
        assert_eq!(key(&mut tty).await, (Bytes::from(vec![b'x'; 4096]), 0x03));
        feeding.await.unwrap();
    }

    async fn echo_of_a_key_put_back(echo: Option<EchoPolicy>) -> String {
        let (mut caller, parent, mut tty) = session(Mode::Raw);
        if let Some(echo) = echo {
            parent.echoes(echo);
        }
        caller.write_all(b"ls\x03").await.unwrap();
        let typed = raw(&mut tty).await;
        assert_eq!(typed, b"ls\x03");

        parent.has_delivered(3);
        tty.unread(&typed);
        assert_eq!(key(&mut tty).await, (Bytes::from_static(b"ls"), 0x03));
        heard(caller, tty).await
    }

    #[tokio::test]
    async fn what_is_put_back_before_a_key_is_echoed_without_it_when_the_parent_echoes_characters()
    {
        assert_eq!(echo_of_a_key_put_back(Some(EchoPolicy::Character)).await, "ls");
    }

    #[tokio::test]
    async fn what_is_put_back_before_a_key_is_echoed_without_it_when_the_parent_echoes_lines() {
        assert_eq!(echo_of_a_key_put_back(Some(EchoPolicy::Line)).await, "ls");
    }

    #[tokio::test]
    async fn what_is_put_back_before_a_key_is_not_echoed_when_the_parent_does_not_echo() {
        assert_eq!(echo_of_a_key_put_back(None).await, "");
    }
}
