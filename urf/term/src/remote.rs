// SPDX-License-Identifier: ISC

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{
    CMD_CHANNEL_CAP, Change, Charset, Cmd, Config, EchoPolicy, Edited, Error, LineEnding, Mode,
    Read, ReadRequest, Tty, TtyReader, TtyState, TtyWriter, edit, held_raw,
};

const CHUNK: usize = 4096;

pub trait Control: Send + 'static {
    fn apply(
        &mut self,
        change: Change,
        written: u64,
    ) -> impl std::future::Future<Output = Result<u64, Error>> + Send;

    fn drain(
        &mut self,
        written: u64,
    ) -> impl std::future::Future<Output = Result<(), Error>> + Send;
}

struct Remote<I, O, C> {
    input: I,
    output: O,
    control: C,
    state: TtyState,
    received: u64,
    written: u64,
}

impl<I, O, C> Remote<I, O, C>
where
    I: AsyncRead + Unpin + Send + 'static,
    O: AsyncWrite + Unpin + Send + 'static,
    C: Control,
{
    fn take(&mut self, max_size: usize) -> Result<Option<Read>, Error> {
        match self.state.mode {
            Mode::Cooked => {
                let (_, edited) = edit(&mut self.state, max_size);
                match edited {
                    Edited::Line(line) => Ok(Some(Read::Line(line.into()))),
                    Edited::TooLong => {
                        self.state.line_buf.clear();
                        Err(Error::LineTooLong)
                    }
                    Edited::Short => Ok(None),
                }
            }
            Mode::Raw => Ok(held_raw(&mut self.state, max_size).map(Read::Raw)),
        }
    }

    async fn receive(&mut self, chunk: &mut [u8]) -> Result<(), Error> {
        let Ok(n @ 1..) = self.input.read(chunk).await else {
            return Err(Error::Disconnected);
        };
        self.received += u64::try_from(n).unwrap_or(u64::MAX);
        let received = &mut chunk[..n];
        if self.state.mode == Mode::Cooked {
            for byte in received.iter_mut().filter(|byte| **byte == b'\n') {
                *byte = b'\r';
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
        }
    }

    async fn change(&mut self, change: Change) {
        let _ = self.output.flush().await;
        let Ok(delivered) = self.control.apply(change, self.written).await else {
            return;
        };
        match change {
            Change::Mode(mode) => {
                let _ = self.receive_up_to(delivered).await;
                self.state.mode = mode;
            }
            Change::Echo(echo) => self.state.echo = echo,
            Change::Charset(charset) => self.state.charset = charset,
        }
    }

    async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Write { data, .. } => self.write(&data).await,
            Cmd::Unread(data) => self.state.put_back(&data),
            Cmd::SetMode(mode) => self.change(Change::Mode(mode)).await,
            Cmd::SetEcho(echo) => self.change(Change::Echo(echo)).await,
            Cmd::Flush(done) => {
                let _ = self.output.flush().await;
                let _ = self.control.drain(self.written).await;
                let _ = done.send(());
            }
            Cmd::Apply(change, done) => {
                self.change(change).await;
                let _ = done.send(self.state.read);
            }
            Cmd::Settings(done) => {
                let _ = done.send(self.state.settings());
            }
        }
    }

    async fn read(
        &mut self,
        max_size: usize,
        commands: &mut mpsc::Receiver<Cmd>,
    ) -> Result<Read, Error> {
        let mut chunk = vec![0; CHUNK];
        loop {
            if let Some(read) = self.take(max_size)? {
                return Ok(read);
            }
            tokio::select! {
                biased;
                cmd = commands.recv() => match cmd {
                    Some(cmd) => self.command(cmd).await,
                    None => return Err(Error::Disconnected),
                },
                received = self.receive(&mut chunk) => received?,
            }
        }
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
                    let Some(ReadRequest { max_size, reply }) = request else {
                        reading = false;
                        continue;
                    };
                    let result = self.read(max_size, &mut commands).await;
                    if let Ok(read) = &result {
                        self.state.taken(read);
                    }
                    let _ = reply.send(result);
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
        received: 0,
        written: 0,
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

    #[derive(Clone, Default)]
    struct Parent {
        asked: Arc<Mutex<Vec<String>>>,
        delivered: Arc<AtomicU64>,
        echo: Arc<Mutex<Option<EchoPolicy>>>,
    }

    impl Parent {
        fn has_delivered(&self, bytes: u64) {
            self.delivered.store(bytes, Ordering::Relaxed);
        }

        fn echoes(&self, echo: EchoPolicy) {
            *self.echo.lock().unwrap() = Some(echo);
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl Control for Parent {
        async fn apply(&mut self, change: Change, written: u64) -> Result<u64, Error> {
            self.asked.lock().unwrap().push(format!("{change:?} after {written}"));
            if let Change::Echo(echo) = change {
                *self.echo.lock().unwrap() = echo;
            }
            Ok(self.delivered.load(Ordering::Relaxed))
        }

        async fn drain(&mut self, written: u64) -> Result<(), Error> {
            self.asked.lock().unwrap().push(format!("drain {written}"));
            Ok(())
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
        read.await.expect("a line within five seconds").unwrap()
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
        assert_eq!(tty.read_line().await, Ok(Bytes::from_static(b"hello")));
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
    async fn an_empty_line_from_the_parent_is_an_empty_line() {
        let (mut caller, _parent, mut tty) = session(Mode::Cooked);
        caller.write_all(b"a\n\nb\n").await.unwrap();
        assert_eq!(line(&mut tty).await, "a");
        assert_eq!(line(&mut tty).await, "");
        assert_eq!(line(&mut tty).await, "b");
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
}
