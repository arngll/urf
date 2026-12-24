// SPDX-License-Identifier: ISC

use bytes::BytesMut;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{
    CMD_CHANNEL_CAP, Change, Cmd, EchoPolicy, Error, LineEnding, Mode, Read, ReadRequest, Settings,
    Tty, TtyReader, TtyWriter,
};

const CHUNK: usize = 4096;

pub trait Control: Send + 'static {
    fn apply(
        &mut self,
        change: Change,
        written: u64,
    ) -> impl std::future::Future<Output = Result<(), Error>> + Send;

    fn drain(
        &mut self,
        written: u64,
    ) -> impl std::future::Future<Output = Result<(), Error>> + Send;
}

struct Remote<I, O, C> {
    input: I,
    output: O,
    control: C,
    held: BytesMut,
    mode: Mode,
    echo: Option<EchoPolicy>,
    written: u64,
    read: u64,
}

enum Taken {
    Read(Read),
    More,
}

impl<I, O, C> Remote<I, O, C>
where
    I: AsyncRead + Unpin + Send + 'static,
    O: AsyncWrite + Unpin + Send + 'static,
    C: Control,
{
    fn take(&mut self, max_size: usize) -> Result<Taken, Error> {
        match self.mode {
            Mode::Cooked => match self.held.iter().position(|&b| b == b'\n') {
                Some(end) if end > max_size => Err(Error::LineTooLong),
                Some(end) => {
                    let mut line = self.held.split_to(end + 1);
                    line.truncate(end);
                    if line.last() == Some(&b'\r') {
                        line.truncate(end - 1);
                    }
                    Ok(Taken::Read(Read::Line(line.freeze())))
                }
                None if self.held.len() > max_size => Err(Error::LineTooLong),
                None => Ok(Taken::More),
            },
            Mode::Raw if self.held.is_empty() => Ok(Taken::More),
            Mode::Raw => {
                let n = self.held.len().min(max_size);
                Ok(Taken::Read(Read::Raw(self.held.split_to(n).freeze())))
            }
        }
    }

    async fn write(&mut self, data: &[u8]) {
        if self.output.write_all(data).await.is_ok() && self.output.flush().await.is_ok() {
            self.written += u64::try_from(data.len()).unwrap_or(u64::MAX);
        }
    }

    async fn change(&mut self, change: Change) {
        let _ = self.output.flush().await;
        if self.control.apply(change, self.written).await.is_ok() {
            match change {
                Change::Mode(mode) => self.mode = mode,
                Change::Echo(echo) => self.echo = echo,
                Change::Charset(_) => {}
            }
        }
    }

    async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Write { data, .. } => self.write(&data).await,
            Cmd::Unread(data) => {
                let mut held = BytesMut::with_capacity(data.len() + self.held.len());
                held.extend_from_slice(&data);
                held.extend_from_slice(&self.held);
                self.held = held;
            }
            Cmd::SetMode(mode) if mode != self.mode => self.change(Change::Mode(mode)).await,
            Cmd::SetMode(_) => {}
            Cmd::SetEcho(echo) => self.change(Change::Echo(echo)).await,
            Cmd::Flush(done) => {
                let _ = self.output.flush().await;
                let _ = self.control.drain(self.written).await;
                let _ = done.send(());
            }
            Cmd::Apply(change, done) => {
                self.change(change).await;
                let _ = done.send(self.read);
            }
            Cmd::Settings(done) => {
                let _ = done.send(Settings {
                    mode: self.mode,
                    echo: self.echo,
                    line_ending: LineEnding::Lf,
                    charset: super::Charset::Ascii,
                    read: self.read,
                });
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
            if let Taken::Read(read) = self.take(max_size)? {
                return Ok(read);
            }
            tokio::select! {
                biased;
                cmd = commands.recv() => match cmd {
                    Some(cmd) => self.command(cmd).await,
                    None => return Err(Error::Disconnected),
                },
                got = self.input.read(&mut chunk) => match got {
                    Ok(n @ 1..) => self.held.extend_from_slice(&chunk[..n]),
                    Ok(0) | Err(_) => return Err(Error::Disconnected),
                },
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
                        self.read += read.counted();
                    }
                    let _ = reply.send(result);
                }
            }
        }
        let _ = self.output.shutdown().await;
    }
}

pub fn spawn<I, O, C>(input: I, output: O, control: C) -> Tty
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
        held: BytesMut::new(),
        mode: Mode::Cooked,
        echo: Some(EchoPolicy::Character),
        written: 0,
        read: 0,
    };
    tokio::spawn(remote.run(cmd_rx, read_rx));
    Tty::new(TtyReader { cmd_tx: cmd_tx.clone(), read_tx, pending: None }, TtyWriter { cmd_tx })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use bytes::Bytes;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[derive(Clone, Default)]
    struct Recorded(Arc<Mutex<Vec<String>>>);

    impl Control for Recorded {
        async fn apply(&mut self, change: Change, written: u64) -> Result<(), Error> {
            self.0.lock().unwrap().push(format!("{change:?} after {written}"));
            Ok(())
        }

        async fn drain(&mut self, written: u64) -> Result<(), Error> {
            self.0.lock().unwrap().push(format!("drain {written}"));
            Ok(())
        }
    }

    #[tokio::test]
    async fn lines_come_from_standard_input_and_a_mode_is_set_after_what_was_written() {
        let (mut caller, ours) = tokio::io::duplex(256);
        let (input, output) = tokio::io::split(ours);
        let recorded = Recorded::default();
        let mut tty = spawn(input, output, recorded.clone());

        caller.write_all(b"hello\nab\x15").await.unwrap();
        assert_eq!(tty.read_line().await, Ok(Bytes::from_static(b"hello")));
        tty.send("prompt>\n").await.unwrap();
        tty.set_mode(Mode::Raw);
        let mut buf = [0; 16];
        let n = tty.read_raw_bytes(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ab\x15");
        tty.flush().await.unwrap();
        let mut heard = [0; 8];
        caller.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"prompt>\n");
        assert_eq!(*recorded.0.lock().unwrap(), ["Mode(Raw) after 8", "drain 8"]);
        drop(caller);
        assert_eq!(tty.read_raw_bytes(&mut buf).await, Err(Error::Disconnected));
    }
}
