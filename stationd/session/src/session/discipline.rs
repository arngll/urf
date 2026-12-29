// SPDX-License-Identifier: ISC

use bstr::BString;
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::station_socket::tty::{self as station_tty, Delivered, Written};
use crate::tty::{Attachment, Terminal, attach};
use urf::circuit::{self, Circuit};
use urf_term::{Applied, Change, Read, TtyReader, TtyWriter};

const CHUNK: usize = 4096;
const REQUESTS: usize = 4;

#[derive(Debug, thiserror::Error)]
#[error("the session has ended")]
pub(super) struct Ended;

impl From<Ended> for tonic::Status {
    fn from(ended: Ended) -> Self {
        Self::unavailable(ended.to_string())
    }
}

enum Request {
    Terminal(oneshot::Sender<station_tty::Terminal>),
    Apply { change: Change, after: Written, reply: oneshot::Sender<Applied> },
    Drain { after: Written, reply: oneshot::Sender<()> },
}

impl Request {
    fn after(&self) -> Written {
        match self {
            Self::Terminal(_) => Written(0),
            Self::Apply { after, .. } | Self::Drain { after, .. } => *after,
        }
    }
}

#[derive(Clone)]
pub(super) struct Discipline {
    requests: mpsc::Sender<Request>,
    writer: TtyWriter,
}

impl Discipline {
    pub(super) async fn tell(&self, text: BString) -> bool {
        let text = Vec::from(text).into();
        self.writer.write_text(text).await.is_ok() && self.writer.flush().await.is_ok()
    }

    async fn ask<T>(
        &self,
        request: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<T, Ended> {
        let (reply, answer) = oneshot::channel();
        self.requests.send(request(reply)).await.map_err(|_| Ended)?;
        answer.await.map_err(|_| Ended)
    }

    pub(super) async fn terminal(&self) -> Result<station_tty::Terminal, Ended> {
        self.ask(Request::Terminal).await
    }

    pub(super) async fn apply(&self, change: Change, after: Written) -> Result<Applied, Ended> {
        self.ask(|reply| Request::Apply { change, after, reply }).await
    }

    pub(super) async fn drain(&self, after: Written) -> Result<(), Ended> {
        self.ask(|reply| Request::Drain { after, reply }).await
    }
}

pub(super) struct Bridged {
    pub(super) discipline: Discipline,
    pub(super) hung_up: CancellationToken,
    pub(super) done: tokio::task::JoinHandle<()>,
}

pub(super) fn start<C>(circuit: Circuit, child: C, terminal: Terminal) -> Bridged
where
    C: AsyncRead + AsyncWrite + Send + 'static,
{
    let line_ending = terminal.config.line_ending;
    let Attachment { reader: tty_reader, writer, sender, hung_up, .. } = attach(circuit, terminal);
    let (from_child, to_child) = tokio::io::split(child);
    tokio::spawn(typed(tty_reader, to_child));
    let (requests, asked) = mpsc::channel(REQUESTS);
    let discipline = Discipline { requests, writer: writer.clone() };
    let output =
        Output { writer: writer.clone(), line_ending, written: Written(0), asked: Some(asked) };
    let ended = CancellationToken::new();
    let hanging_up = tokio::spawn(hang_up_after(ended.clone(), writer, sender));
    let ending = ended.drop_guard();
    let done = tokio::spawn(async move {
        output.run(from_child).await;
        drop(ending);
        let _ = hanging_up.await;
    });
    Bridged { discipline, hung_up, done }
}

async fn hang_up_after(ended: CancellationToken, writer: TtyWriter, sender: circuit::Sender) {
    ended.cancelled().await;
    let _ = writer.flush().await;
    sender.disconnect();
}

async fn typed(mut reader: TtyReader, mut to_child: impl AsyncWrite + Unpin) {
    while let Ok(read) = reader.read(CHUNK).await {
        let written = match read {
            Read::Line(line) => to_child.write_all(&[&line[..], b"\n"].concat()).await,
            Read::Key { typed, key } => to_child.write_all(&[&typed[..], &[key]].concat()).await,
            Read::Part(bytes) | Read::Raw(bytes) => to_child.write_all(&bytes).await,
        };
        if written.is_err() {
            break;
        }
    }
    let _ = to_child.shutdown().await;
}

struct Output {
    writer: TtyWriter,
    line_ending: urf_term::LineEnding,
    written: Written,
    asked: Option<mpsc::Receiver<Request>>,
}

impl Output {
    async fn run(mut self, mut from_child: impl AsyncRead + Unpin) {
        let mut waiting: Option<Request> = None;
        let mut chunk = vec![0; CHUNK];
        loop {
            if let Some(request) = waiting.take_if(|request| request.after() <= self.written) {
                self.answer(request).await;
                continue;
            }
            let room = waiting.as_ref().map_or(CHUNK, |request| {
                usize::try_from(request.after().0 - self.written.0).unwrap_or(CHUNK).min(CHUNK)
            });
            tokio::select! {
                biased;
                asked = next(&mut self.asked), if waiting.is_none() && self.asked.is_some() => {
                    match asked {
                        Some(request) => waiting = Some(request),
                        None => self.asked = None,
                    }
                }
                read = from_child.read(&mut chunk[..room]) => {
                    let Ok(n @ 1..) = read else { break };
                    self.written.0 += u64::try_from(n).unwrap_or(u64::MAX);
                    if self.writer.write_text(Bytes::copy_from_slice(&chunk[..n])).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    async fn answer(&mut self, request: Request) {
        match request {
            Request::Terminal(reply) => {
                if let Ok(settings) = self.writer.settings().await {
                    let _ = reply.send(station_tty::Terminal {
                        mode: settings.mode,
                        echo: settings.echo,
                        line_ending: self.line_ending,
                        charset: settings.charset,
                        delivered: Delivered(settings.read),
                        written: self.written,
                    });
                }
            }
            Request::Apply { change, reply, .. } => {
                if let Ok(applied) = self.writer.apply(change).await {
                    let _ = reply.send(applied);
                }
            }
            Request::Drain { reply, .. } => {
                if self.writer.flush().await.is_ok() {
                    let _ = reply.send(());
                }
            }
        }
    }
}

async fn next(asked: &mut Option<mpsc::Receiver<Request>>) -> Option<Request> {
    match asked {
        Some(asked) => asked.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncBufReadExt;

    use super::*;
    use urf::circuit::Received;
    use urf_term::{Charset, EchoPolicy, Keys, LineEnding, LineOrKey, Mode, Typed};

    struct Parent(Discipline);

    impl urf_term::remote::Control for Parent {
        async fn apply(
            &mut self,
            change: Change,
            written: u64,
        ) -> Result<Applied, urf_term::Error> {
            let applied = self.0.apply(change, Written(written)).await;
            applied.map_err(|_| urf_term::Error::Disconnected)
        }

        async fn drain(&mut self, written: u64) -> Result<(), urf_term::Error> {
            let drained = self.0.drain(Written(written)).await;
            drained.map_err(|_| urf_term::Error::Disconnected)
        }

        async fn echo(&mut self) -> Result<Option<EchoPolicy>, urf_term::Error> {
            let terminal = self.0.terminal().await;
            terminal.map(|terminal| terminal.echo).map_err(|_| urf_term::Error::Disconnected)
        }
    }

    #[tokio::test]
    async fn each_line_is_echoed_once_whether_it_was_read_raw_and_put_back_or_not() {
        let (near, mut far) = urf::circuit::pair(16);
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let config = urf_term::Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        let bridged = start(near, ours, Terminal { config, hold: Duration::ZERO, size: None });
        let (input, output) = tokio::io::split(theirs);
        let parent = Parent(bridged.discipline.clone());
        let mut tty = urf_term::remote::spawn(input, output, parent, Mode::Cooked);

        tty.writer().apply(Change::Mode(Mode::Raw)).await.unwrap();
        far.send(Bytes::from_static(b"hello\r")).await.unwrap();
        let mut typed = [0; 6];
        assert_eq!(tty.read_raw_bytes(&mut typed).await, Ok(6));
        tty.unread(&typed);
        assert_eq!(tty.read_line().await, Ok(typed_line("hello")));
        assert_eq!(heard_during(&mut far, tty.flush()).await, (Ok(()), "hello\r\n".into()));
        far.send(Bytes::from_static(b"bye\r")).await.unwrap();
        assert_eq!(tty.read_line().await, Ok(typed_line("bye")));
        tty.send("73\n").await.unwrap();

        hears(&mut far, "bye\r\n73\r\n").await;
    }

    #[tokio::test]
    async fn a_key_reaches_a_program_that_asks_for_it_before_the_line_it_is_in_ends() {
        let (near, mut far) = urf::circuit::pair(16);
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let config = urf_term::Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        let bridged = start(near, ours, Terminal { config, hold: Duration::ZERO, size: None });
        let (input, output) = tokio::io::split(theirs);
        let parent = Parent(bridged.discipline.clone());
        let mut tty = urf_term::remote::spawn(input, output, parent, Mode::Cooked);

        tty.writer().apply(Change::Keys(Keys::Unix)).await.unwrap();
        far.send(Bytes::from_static(b"ls\x03")).await.unwrap();
        let read = tokio::time::timeout(Duration::from_secs(5), tty.read_line_or_key()).await;
        let typed = Bytes::from_static(b"ls");
        assert_eq!(read.unwrap(), Ok(LineOrKey::Key { typed, key: 0x03 }));
        hears(&mut far, "ls").await;

        tty.writer().apply(Change::Keys(Keys::None)).await.unwrap();
        far.send(Bytes::from_static(b"ps\x03\r")).await.unwrap();
        assert_eq!(tty.read_line().await, Ok(typed_line("ps\x03")));
        hears(&mut far, "ps\x03\r\n").await;
    }

    fn typed_line(line: &'static str) -> Typed {
        Typed::Line(Bytes::from_static(line.as_bytes()))
    }

    #[tokio::test]
    async fn a_program_is_told_of_a_line_that_is_too_long_and_goes_on_reading() {
        let (near, far) = urf::circuit::pair(16);
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let config = urf_term::Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        let bridged = start(near, ours, Terminal { config, hold: Duration::ZERO, size: None });
        let (input, output) = tokio::io::split(theirs);
        let parent = Parent(bridged.discipline.clone());
        let mut tty = urf_term::remote::spawn(input, output, parent, Mode::Cooked);

        far.send(Bytes::from(vec![b'x'; 10_000])).await.unwrap();
        far.send(Bytes::from_static(b"\rnext\r")).await.unwrap();
        assert_eq!(tty.read_line().await, Ok(Typed::TooLong));
        assert_eq!(tty.read_line().await, Ok(typed_line("next")));
    }

    #[tokio::test]
    async fn a_line_longer_than_the_relay_reads_at_a_time_reaches_the_program_whole() {
        let (_bridged, theirs, far) = relayed();
        let long = vec![b'x'; 10_000];
        far.send(Bytes::from([&long[..], b"\rnext\r"].concat())).await.unwrap();
        let mut lines = tokio::io::BufReader::new(theirs).lines();
        assert_eq!(lines.next_line().await.unwrap(), Some(String::from_utf8(long).unwrap()));
        assert_eq!(lines.next_line().await.unwrap(), Some("next".to_owned()));
    }

    async fn heard_during<T>(far: &mut Circuit, doing: impl Future<Output = T>) -> (T, BString) {
        tokio::pin!(doing);
        let mut heard = Vec::new();
        loop {
            let received = tokio::select! {
                done = &mut doing => return (done, heard.into()),
                received = far.recv() => received,
            };
            match received {
                Received::Data(data) => heard.extend_from_slice(&data),
                Received::Terminal(_) => {}
                other => panic!("{other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_programs_flush_fails_once_the_callers_connection_has_gone() {
        let (near, mut far) = urf::circuit::pair(16);
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let config = urf_term::Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        let bridged = start(near, ours, Terminal { config, hold: Duration::ZERO, size: None });
        let (input, output) = tokio::io::split(theirs);
        let parent = Parent(bridged.discipline.clone());
        let mut tty = urf_term::remote::spawn(input, output, parent, Mode::Cooked);

        tty.send("Message 1\n").await.unwrap();
        assert_eq!(heard_during(&mut far, tty.flush()).await, (Ok(()), "Message 1\r\n".into()));
        far.disconnect();
        tty.send("Message 2\n").await.unwrap();
        assert_eq!(tty.flush().await, Err(urf_term::Error::Disconnected));
    }

    fn relayed() -> (Bridged, tokio::io::DuplexStream, Circuit) {
        let (near, far) = urf::circuit::pair(16);
        let (ours, theirs) = tokio::io::duplex(1024);
        let config = urf_term::Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        let bridged = start(near, ours, Terminal { config, hold: Duration::ZERO, size: None });
        (bridged, theirs, far)
    }

    #[tokio::test(start_paused = true)]
    async fn a_programs_flush_waits_until_the_callers_connection_has_taken_its_text() {
        let (bridged, theirs, mut far) = relayed();
        let (input, output) = tokio::io::split(theirs);
        let parent = Parent(bridged.discipline.clone());
        let mut tty = urf_term::remote::spawn(input, output, parent, Mode::Cooked);

        tty.send("Message 1\n").await.unwrap();
        let flushing = tty.flush();
        tokio::pin!(flushing);
        assert!(tokio::time::timeout(Duration::from_secs(60), &mut flushing).await.is_err());
        let (flushed, heard) = heard_during(&mut far, flushing).await;
        assert_eq!((flushed, heard), (Ok(()), "Message 1\r\n".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_programs_flush_fails_when_the_callers_connection_breaks_with_its_text_queued() {
        let (bridged, theirs, far) = relayed();
        let (input, output) = tokio::io::split(theirs);
        let parent = Parent(bridged.discipline.clone());
        let mut tty = urf_term::remote::spawn(input, output, parent, Mode::Cooked);

        tty.send("Message 1\n").await.unwrap();
        let flushing = tty.flush();
        tokio::pin!(flushing);
        assert!(tokio::time::timeout(Duration::from_secs(60), &mut flushing).await.is_err());
        drop(far);
        assert_eq!(flushing.await, Err(urf_term::Error::Disconnected));
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_who_reads_after_the_program_was_given_up_on_hears_it_all_and_is_hung_up_on() {
        let (mut bridged, mut theirs, mut far) = relayed();
        theirs.write_all(b"73\n").await.unwrap();
        drop(theirs);
        assert!(tokio::time::timeout(Duration::from_secs(5), &mut bridged.done).await.is_err());
        bridged.done.abort();
        drop(bridged);
        assert_eq!(far.recv().await, Received::Data(Bytes::from_static(b"73\r\n")));
        let ended = tokio::time::timeout(Duration::from_secs(5), far.recv()).await;
        assert_eq!(ended.unwrap(), Received::Closed(urf::circuit::Close::normal()));
    }

    async fn hears(far: &mut Circuit, expected: &str) {
        let mut heard = Vec::new();
        while heard.len() < expected.len() {
            let received = tokio::time::timeout(Duration::from_secs(5), far.recv()).await;
            match received.expect("the output within five seconds") {
                Received::Data(data) => heard.extend_from_slice(&data),
                Received::Terminal(_) => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(String::from_utf8(heard).unwrap(), expected);
    }

    #[tokio::test]
    async fn a_line_partly_typed_when_the_session_goes_raw_is_echoed_once_if_it_is_put_back() {
        let (near, mut far) = urf::circuit::pair(16);
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let config = urf_term::Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        let bridged = start(near, ours, Terminal { config, hold: Duration::ZERO, size: None });
        let (input, output) = tokio::io::split(theirs);
        let parent = Parent(bridged.discipline.clone());
        let mut tty = urf_term::remote::spawn(input, output, parent, Mode::Cooked);

        far.send(Bytes::from_static(b"hel")).await.unwrap();
        hears(&mut far, "hel").await;
        let mut typed = [0; 6];
        assert_eq!(tty.read_raw_bytes(&mut typed[..3]).await, Ok(3));
        far.send(Bytes::from_static(b"lo\r")).await.unwrap();
        assert_eq!(tty.read_raw_bytes(&mut typed[3..]).await, Ok(3));
        assert_eq!(&typed, b"hello\r");

        tty.unread(&typed);
        assert_eq!(tty.read_line().await, Ok(typed_line("hello")));
        tty.send("73\n").await.unwrap();
        hears(&mut far, "lo\r\n73\r\n").await;
    }

    #[tokio::test]
    async fn a_session_is_told_something_with_its_own_line_ending() {
        for (line_ending, expected) in [
            (LineEnding::CrLf, &b"\r\n*** KZ2X: Tr\xE8s bien\r\n"[..]),
            (LineEnding::Cr, b"\r*** KZ2X: Tr\xE8s bien\r"),
        ] {
            let (near, mut far) = urf::circuit::pair(16);
            let (ours, _theirs) = tokio::net::UnixStream::pair().unwrap();
            let config = urf_term::Config {
                echo: None,
                line_ending,
                mode: Mode::Cooked,
                charset: Charset::Ascii,
            };
            let terminal = Terminal { config, hold: Duration::ZERO, size: None };
            let bridged = start(near, ours, terminal);
            let telling = bridged.discipline.tell(b"\n*** KZ2X: Tr\xE8s bien\n".into());
            let told = heard_during(&mut far, telling).await;
            assert_eq!(told, (true, expected.into()), "{line_ending:?}");
        }
    }
}
