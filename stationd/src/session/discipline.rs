// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use urf::circuit::{self, Circuit};
use urf::station::tty::{Delivered, Terminal, Written};
use urf::tty::{self, Change, EchoPolicy, Mode, NetworkHandle, Read, TtyReader, TtyWriter};
use urf::types::circuit::Received;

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
    Terminal(oneshot::Sender<Terminal>),
    Apply { change: Change, after: Written, reply: oneshot::Sender<Delivered> },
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

#[async_trait::async_trait]
impl stationd::table::Tell for Discipline {
    async fn tell(&self, text: &str) -> bool {
        self.writer.write_str(text).await.is_ok() && self.writer.flush().await.is_ok()
    }
}

impl Discipline {
    async fn ask<T>(
        &self,
        request: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<T, Ended> {
        let (reply, answer) = oneshot::channel();
        self.requests.send(request(reply)).await.map_err(|_| Ended)?;
        answer.await.map_err(|_| Ended)
    }

    pub(super) async fn terminal(&self) -> Result<Terminal, Ended> {
        self.ask(Request::Terminal).await
    }

    pub(super) async fn apply(&self, change: Change, after: Written) -> Result<Delivered, Ended> {
        self.ask(|reply| Request::Apply { change, after, reply }).await
    }

    pub(super) async fn drain(&self, after: Written) -> Result<(), Ended> {
        self.ask(|reply| Request::Drain { after, reply }).await
    }
}

struct Network {
    sender: circuit::Sender,
}

impl NetworkHandle for Network {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.sender.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self) {}

    async fn set_mode(&mut self, mode: Mode) {
        let binary = urf::types::circuit::Terminal::Binary(mode == Mode::Raw);
        let _ = self.sender.set_terminal(binary).await;
    }
}

pub(super) struct Bridged {
    pub(super) discipline: Discipline,
    pub(super) hung_up: CancellationToken,
    pub(super) done: tokio::task::JoinHandle<()>,
}

pub(crate) struct Attachment {
    pub(crate) reader: TtyReader,
    pub(crate) writer: TtyWriter,
    pub(crate) sender: circuit::Sender,
    pub(crate) hung_up: CancellationToken,
}

pub(crate) fn attach(circuit: Circuit, config: tty::Config) -> Attachment {
    let (sender, reader) = circuit.split();
    let (tty_reader, writer, feed) = tty::spawn(config, Network { sender: sender.clone() });
    let hung_up = CancellationToken::new();
    tokio::spawn(heard(reader, feed, writer.clone(), hung_up.clone()));
    Attachment { reader: tty_reader, writer, sender, hung_up }
}

pub(super) fn start<C>(circuit: Circuit, child: C, config: tty::Config) -> Bridged
where
    C: AsyncRead + AsyncWrite + Send + 'static,
{
    let line_ending = config.line_ending;
    let Attachment { reader: tty_reader, writer, sender, hung_up } = attach(circuit, config);
    let (from_child, to_child) = tokio::io::split(child);
    tokio::spawn(typed(tty_reader, to_child));
    let (requests, asked) = mpsc::channel(REQUESTS);
    let discipline = Discipline { requests, writer: writer.clone() };
    let output = Output { writer, line_ending, written: Written(0), asked: Some(asked) };
    let done = tokio::spawn(async move {
        output.run(from_child).await;
        sender.disconnect();
    });
    Bridged { discipline, hung_up, done }
}

async fn heard(
    mut reader: Box<dyn circuit::Reader>,
    feed: mpsc::Sender<Bytes>,
    writer: TtyWriter,
    hung_up: CancellationToken,
) {
    loop {
        match reader.recv().await {
            Ok(Received::Data(data)) => {
                if feed.send(data).await.is_err() {
                    break;
                }
            }
            Ok(Received::Terminal(urf::types::circuit::Terminal::LocalEcho(local))) => {
                let echo = (!local).then_some(EchoPolicy::Character);
                let _ = writer.set_echo(echo).await;
            }
            Ok(Received::Terminal(_) | Received::Reset(_) | Received::Lost(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => break,
        }
    }
    hung_up.cancel();
}

async fn typed(mut reader: TtyReader, mut to_child: impl AsyncWrite + Unpin) {
    while let Ok(read) = reader.read(CHUNK).await {
        let written = match read {
            Read::Line(line) => to_child.write_all(&[&line[..], b"\n"].concat()).await,
            Read::Raw(bytes) => to_child.write_all(&bytes).await,
        };
        if written.is_err() {
            break;
        }
    }
    let _ = to_child.shutdown().await;
}

struct Output {
    writer: TtyWriter,
    line_ending: tty::LineEnding,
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
        let _ = self.writer.flush().await;
    }

    async fn answer(&mut self, request: Request) {
        match request {
            Request::Terminal(reply) => {
                if let Ok(settings) = self.writer.settings().await {
                    let _ = reply.send(Terminal {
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
                if let Ok(read) = self.writer.apply(change).await {
                    let _ = reply.send(Delivered(read));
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
    use super::*;
    use stationd::table::Tell;
    use urf::tty::{Charset, LineEnding};

    #[tokio::test]
    async fn a_session_is_told_something_with_its_own_line_ending() {
        for (line_ending, expected) in [
            (LineEnding::CrLf, "\r\n*** KZ2X: call from VK2DOT?\r\n"),
            (LineEnding::Cr, "\r*** KZ2X: call from VK2DOT?\r"),
        ] {
            let (near, mut far) = urf::circuit::pair(16);
            let (ours, _theirs) = tokio::net::UnixStream::pair().unwrap();
            let config = tty::Config {
                echo: None,
                line_ending,
                mode: Mode::Cooked,
                charset: Charset::Ascii,
            };
            let terminal = Terminal { config, hold: Duration::ZERO };
            let bridged = start(near, ours, terminal);
            assert!(bridged.discipline.tell("\n*** KZ2X: call from VK2DOT?\n").await);
            let mut heard = Vec::new();
            while heard.len() < expected.len() {
                match far.recv().await {
                    Ok(Received::Data(data)) => heard.extend_from_slice(&data),
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!(String::from_utf8(heard).unwrap(), expected, "{line_ending:?}");
        }
    }

    const HOLD: Duration = Duration::from_millis(20);

    fn attached(hold: Duration) -> (Attachment, Circuit) {
        let (near, far) = urf::circuit::pair(16);
        let config = tty::Config {
            echo: None,
            line_ending: LineEnding::Cr,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        (attach(near, Terminal { config, hold }), far)
    }

    async fn hear(far: &mut Circuit) -> Received {
        tokio::time::timeout(Duration::from_secs(3600), far.recv())
            .await
            .expect("the circuit hears something within the hour")
            .expect("the circuit is up")
    }

    #[tokio::test(start_paused = true)]
    async fn writes_within_the_hold_go_out_together_when_it_ends() {
        let (attachment, mut far) = attached(HOLD);
        let began = tokio::time::Instant::now();
        attachment.writer.write_str("one\n").await.unwrap();
        attachment.writer.write_str("two\n").await.unwrap();
        assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"one\rtwo\r")));
        assert_eq!(began.elapsed(), HOLD);
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_sends_what_is_held_at_once() {
        let (attachment, mut far) = attached(HOLD);
        let began = tokio::time::Instant::now();
        attachment.writer.write_str("prompt> ").await.unwrap();
        attachment.writer.flush().await.unwrap();
        assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"prompt> ")));
        assert_eq!(began.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_switch_of_mode_sends_what_is_held_ahead_of_it() {
        let (attachment, mut far) = attached(HOLD);
        let began = tokio::time::Instant::now();
        attachment.writer.write_str("go ahead\n").await.unwrap();
        attachment.writer.apply(Change::Mode(Mode::Raw)).await.unwrap();
        assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"go ahead\r")));
        let binary = urf::types::circuit::Terminal::Binary(true);
        assert_eq!(hear(&mut far).await, Received::Terminal(binary));
        assert_eq!(began.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn as_much_output_as_can_be_held_goes_at_once() {
        let (attachment, mut far) = attached(HOLD);
        let began = tokio::time::Instant::now();
        let output = Bytes::from(vec![b'x'; 4096]);
        attachment.writer.write_text(output.clone()).await.unwrap();
        assert_eq!(hear(&mut far).await, Received::Data(output));
        assert_eq!(began.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn output_with_no_hold_goes_out_as_it_is_written() {
        let (attachment, mut far) = attached(Duration::ZERO);
        let began = tokio::time::Instant::now();
        attachment.writer.write_str("one\n").await.unwrap();
        attachment.writer.write_str("two\n").await.unwrap();
        assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"one\r")));
        assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"two\r")));
        assert_eq!(began.elapsed(), Duration::ZERO);
    }
}
