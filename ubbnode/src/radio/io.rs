// SPDX-License-Identifier: ISC

//! Radio transport handle and bridging task for the TTY layer.
//!
//! [`RadioNetworkHandle`] implements
//! [`tty::NetworkHandle`], writing
//! TTY output back to the radio link through the circuit's
//! [`Sender`].  `radio_bridge` reads inbound data from its
//! [`Reader`] and feeds it into the TTY's feed channel.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::session::Paclen;
use urf::circuit::Reader;
use urf::circuit::Received;
use urf::circuit::Sender;
use urf::circuit::Terminal;
use urf::sessions::Tell;
use urf::tty;

/// TTY network handle for radio (AX.25 / NET/ROM) connections.
pub(crate) struct RadioNetworkHandle {
    out: mpsc::Sender<Out>,
}

enum Out {
    Write(Bytes),
    Flush(oneshot::Sender<()>),
    Mode(bool),
}

impl RadioNetworkHandle {
    pub(crate) fn new(sender: Sender, paclen: Paclen, hold: Duration) -> Self {
        let (out, queued) = mpsc::channel(16);
        tokio::spawn(write_out(Held { sender, paclen, bytes: BytesMut::new() }, hold, queued));
        Self { out }
    }
}

impl tty::NetworkHandle for RadioNetworkHandle {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.out.send(Out::Write(Bytes::copy_from_slice(data))).await;
    }

    async fn flush(&mut self) {
        let (done, sent) = oneshot::channel();
        if self.out.send(Out::Flush(done)).await.is_ok() {
            let _ = sent.await;
        }
    }

    async fn set_mode(&mut self, mode: tty::Mode) {
        let _ = self.out.send(Out::Mode(mode == tty::Mode::Raw)).await;
    }
}

struct Held {
    sender: Sender,
    paclen: Paclen,
    bytes: BytesMut,
}

impl Held {
    async fn send_full(&mut self) -> bool {
        let Some(size) = self.paclen.get().map(|length| usize::from(length.get())) else {
            return true;
        };
        while self.bytes.len() >= size {
            let piece = self.bytes.split_to(size).freeze();
            if self.sender.send(piece).await.is_err() {
                return false;
            }
        }
        true
    }

    async fn send_all(&mut self) -> bool {
        if !self.send_full().await {
            return false;
        }
        if self.bytes.is_empty() {
            return true;
        }
        let rest = self.bytes.split().freeze();
        self.sender.send(rest).await.is_ok()
    }
}

async fn write_out(mut held: Held, hold: Duration, mut queued: mpsc::Receiver<Out>) {
    let mut due: Option<Instant> = None;
    loop {
        let next = match due {
            Some(at) => tokio::select! {
                next = queued.recv() => next,
                () = tokio::time::sleep_until(at) => {
                    due = None;
                    if held.send_all().await {
                        continue;
                    }
                    return;
                }
            },
            None => queued.recv().await,
        };
        let sent = match next {
            Some(Out::Write(bytes)) => {
                held.bytes.extend_from_slice(&bytes);
                if hold.is_zero() { held.send_all().await } else { held.send_full().await }
            }
            Some(Out::Flush(done)) => {
                let sent = held.send_all().await;
                let _ = done.send(());
                sent
            }
            Some(Out::Mode(binary)) => {
                held.send_all().await
                    && held.sender.set_terminal(Terminal::Binary(binary)).await.is_ok()
            }
            None => {
                let _ = held.send_all().await;
                return;
            }
        };
        if !sent {
            return;
        }
        due =
            if held.bytes.is_empty() { None } else { due.or_else(|| Some(Instant::now() + hold)) };
    }
}

/// Bridge inbound circuit data into the TTY task.
///
/// Exits on disconnect or channel closure, which triggers TTY and
/// session shutdown.
pub(super) async fn radio_bridge(
    mut reader: Box<dyn Reader>,
    feed_tx: mpsc::Sender<Bytes>,
    tty: tty::TtyWriter,
) {
    // Anything but data — a close or our own disconnect — ends the bridge.
    loop {
        match reader.recv().await {
            Ok(Received::Data(data)) => {
                if feed_tx.send(data).await.is_err() {
                    break;
                }
            }
            Ok(Received::Reset(reset)) => {
                log::info!("radio session: link reset {reset}");
            }
            Ok(Received::Lost(loss)) => {
                log::warn!("radio session: data lost, {loss}");
                if !tty.tell("*** Data lost; please send it again\n").await {
                    break;
                }
            }
            Ok(Received::Terminal(Terminal::LocalEcho(echoes))) => {
                let echo = (!echoes).then_some(tty::EchoPolicy::Character);
                if tty.set_echo(echo).await.is_err() {
                    break;
                }
            }
            Ok(Received::Terminal(Terminal::Binary(_))) => {}
            Ok(Received::Closed(_)) | Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Paclen;
    use urf::circuit::Close;
    use urf::circuit::Loss;
    use urf::circuit::LossReason;
    use urf::circuit::pair;
    use urf::test_util::Scripted;
    use urf::tty::NetworkHandle;

    #[tokio::test]
    async fn a_caller_taking_up_its_own_echo_stops_the_ttys_and_giving_it_up_restarts_it() {
        let (near, mut far) = pair(16);
        let (sender, reader) = near.split();
        let network = RadioNetworkHandle::new(sender, Paclen::default(), std::time::Duration::ZERO);
        let config = urf::tty::Config {
            echo: Some(urf::tty::EchoPolicy::Character),
            line_ending: urf::tty::LineEnding::CrLf,
            mode: urf::tty::Mode::Cooked,
            charset: urf::tty::Charset::Ascii,
        };
        let (tty_reader, tty_writer, feed_tx) = urf::tty::spawn(config, network);
        tokio::spawn(radio_bridge(reader, feed_tx, tty_writer.clone()));
        let mut tty = urf::tty::Tty::new(tty_reader, tty_writer);
        let far_sender = far.sender();
        let mut heard = Vec::new();
        let mut hear_until = async |far: &mut urf::circuit::Circuit, needle: &[u8]| {
            while !heard.windows(needle.len()).any(|w| w == needle) {
                match tokio::time::timeout(std::time::Duration::from_secs(5), far.recv()).await {
                    Ok(Ok(Received::Data(data))) => heard.extend_from_slice(&data),
                    other => panic!("{other:?} before {needle:?} in {heard:?}"),
                }
            }
            std::mem::take(&mut heard)
        };

        far_sender.set_terminal(urf::circuit::Terminal::LocalEcho(true)).await.unwrap();
        far.send(Bytes::from_static(b"quiet\r")).await.unwrap();
        assert_eq!(tty.read_line().await.unwrap(), "quiet");
        tty.send("one\n").await.unwrap();
        assert_eq!(hear_until(&mut far, b"one\r\n").await, b"one\r\n");

        far_sender.set_terminal(urf::circuit::Terminal::LocalEcho(false)).await.unwrap();
        far.send(Bytes::from_static(b"loud\r")).await.unwrap();
        assert_eq!(tty.read_line().await.unwrap(), "loud");
        tty.send("two\n").await.unwrap();
        assert_eq!(hear_until(&mut far, b"two\r\n").await, b"loud\r\ntwo\r\n");
    }

    async fn hear(far: &mut urf::circuit::Circuit) -> Received {
        tokio::time::timeout(std::time::Duration::from_secs(3600), far.recv())
            .await
            .expect("the circuit hears something within the hour")
            .expect("the circuit is up")
    }

    fn data(bytes: &'static [u8]) -> Received {
        Received::Data(Bytes::from_static(bytes))
    }

    const HOLD: std::time::Duration = std::time::Duration::from_millis(20);

    #[tokio::test(start_paused = true)]
    async fn writes_within_the_hold_go_out_as_one_packet_when_it_ends() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        let began = tokio::time::Instant::now();
        handle.write(b"hel").await;
        handle.write(b"lo").await;
        assert_eq!(hear(&mut far).await, data(b"hello"));
        assert_eq!(began.elapsed(), HOLD);
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_paclen_goes_at_once_and_the_rest_when_the_hold_ends() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let paclen = Paclen::default();
        paclen.set(std::num::NonZeroU16::new(4).unwrap());
        let mut handle = RadioNetworkHandle::new(sender, paclen, HOLD);
        let began = tokio::time::Instant::now();
        handle.write(b"hello w").await;
        assert_eq!(hear(&mut far).await, data(b"hell"));
        assert_eq!(began.elapsed(), std::time::Duration::ZERO);
        assert_eq!(hear(&mut far).await, data(b"o w"));
        assert_eq!(began.elapsed(), HOLD);
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_sends_what_is_held_at_once() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        let began = tokio::time::Instant::now();
        handle.write(b"prompt> ").await;
        handle.flush().await;
        assert_eq!(hear(&mut far).await, data(b"prompt> "));
        assert_eq!(began.elapsed(), std::time::Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_switch_of_mode_sends_what_is_held_ahead_of_it() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        handle.write(b"go\r").await;
        handle.write(b"ahead\r").await;
        handle.set_mode(urf::tty::Mode::Raw).await;
        assert_eq!(hear(&mut far).await, data(b"go\rahead\r"));
        assert_eq!(hear(&mut far).await, Received::Terminal(urf::circuit::Terminal::Binary(true)));
    }

    #[tokio::test]
    async fn a_switch_of_mode_tells_the_circuit_whether_it_carries_binary() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle =
            RadioNetworkHandle::new(sender, Paclen::default(), std::time::Duration::ZERO);
        handle.set_mode(urf::tty::Mode::Raw).await;
        handle.set_mode(urf::tty::Mode::Cooked).await;
        assert_eq!(far.recv().await, Ok(Received::Terminal(urf::circuit::Terminal::Binary(true))));
        assert_eq!(far.recv().await, Ok(Received::Terminal(urf::circuit::Terminal::Binary(false))));
    }

    #[tokio::test]
    async fn a_write_longer_than_paclen_goes_out_in_paclen_sized_pieces() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let paclen = Paclen::default();
        paclen.set(std::num::NonZeroU16::new(4).unwrap());
        let mut handle = RadioNetworkHandle::new(sender, paclen, std::time::Duration::ZERO);
        handle.write(b"hello world").await;
        let mut pieces = Vec::new();
        for _ in 0..3 {
            match far.recv().await {
                Ok(Received::Data(piece)) => pieces.push(piece),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(pieces, [&b"hell"[..], b"o wo", b"rld"]);
    }

    #[tokio::test]
    async fn without_a_paclen_a_write_goes_out_whole() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle =
            RadioNetworkHandle::new(sender, Paclen::default(), std::time::Duration::ZERO);
        handle.write(b"hello world").await;
        assert!(
            matches!(far.recv().await, Ok(Received::Data(data)) if &data[..] == b"hello world")
        );
    }

    #[tokio::test]
    async fn a_write_to_a_circuit_the_far_end_hung_up_sends_nothing() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let paclen = Paclen::default();
        paclen.set(std::num::NonZeroU16::new(4).unwrap());
        let mut handle = RadioNetworkHandle::new(sender, paclen, std::time::Duration::ZERO);
        far.disconnect();
        handle.write(b"hello world").await;
        handle.out.closed().await;
        assert_eq!(far.recv().await, Ok(Received::Closed(Close::normal())));
    }

    #[tokio::test(start_paused = true)]
    async fn output_held_for_a_circuit_the_far_end_hung_up_ends_the_writer_when_the_hold_does() {
        let (near, far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        let began = tokio::time::Instant::now();
        handle.write(b"held").await;
        far.disconnect();
        handle.out.closed().await;
        assert_eq!(began.elapsed(), HOLD);
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_to_a_circuit_the_far_end_hung_up_returns_and_ends_the_writer() {
        let (near, far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        handle.write(b"held").await;
        far.disconnect();
        handle.flush().await;
        handle.out.closed().await;
        handle.flush().await;
    }

    #[tokio::test]
    async fn a_flush_queued_behind_a_write_that_fails_returns() {
        let (near, far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle =
            RadioNetworkHandle::new(sender, Paclen::default(), std::time::Duration::ZERO);
        far.disconnect();
        handle.write(b"lost").await;
        handle.flush().await;
        assert!(handle.out.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_switch_of_mode_on_a_circuit_the_far_end_hung_up_ends_the_writer() {
        let (near, far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        handle.write(b"held").await;
        far.disconnect();
        handle.set_mode(urf::tty::Mode::Raw).await;
        handle.out.closed().await;

        let (near, far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        far.disconnect();
        handle.set_mode(urf::tty::Mode::Raw).await;
        handle.out.closed().await;
    }

    #[tokio::test(start_paused = true)]
    async fn output_held_when_the_tty_lets_go_of_its_handle_goes_at_once() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default(), HOLD);
        let began = tokio::time::Instant::now();
        handle.write(b"73").await;
        drop(handle);
        assert_eq!(hear(&mut far).await, data(b"73"));
        assert_eq!(began.elapsed(), std::time::Duration::ZERO);
    }

    struct Unheard;

    impl NetworkHandle for Unheard {
        async fn write(&mut self, _data: &[u8]) {}
        async fn flush(&mut self) {}
        async fn set_mode(&mut self, _mode: urf::tty::Mode) {}
    }

    fn config() -> urf::tty::Config {
        urf::tty::Config {
            echo: None,
            line_ending: urf::tty::LineEnding::Cr,
            mode: urf::tty::Mode::Cooked,
            charset: urf::tty::Charset::Ascii,
        }
    }

    fn a_writer_whose_tty_has_ended() -> urf::tty::TtyWriter {
        std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let (_reader, writer, _feed) =
                runtime.block_on(async { urf::tty::spawn(config(), Unheard) });
            writer
        })
        .join()
        .unwrap()
    }

    type Step = Result<Received, urf::circuit::Error>;

    struct Script(std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<Step>>>);

    #[async_trait::async_trait]
    impl urf::circuit::Reader for Script {
        async fn recv(&mut self) -> Step {
            self.0.lock().unwrap().pop_front().unwrap_or(Err(urf::circuit::Error::Disconnected))
        }
    }

    async fn bridged(
        script: Vec<Step>,
        tty: urf::tty::TtyWriter,
        fed: bool,
    ) -> (Vec<Bytes>, usize) {
        let unread = std::sync::Arc::new(std::sync::Mutex::new(script.into()));
        let (feed_tx, mut feed_rx) = mpsc::channel(8);
        if !fed {
            feed_rx.close();
        }
        radio_bridge(Box::new(Script(std::sync::Arc::clone(&unread))), feed_tx, tty).await;
        let mut taken = Vec::new();
        while let Some(bytes) = feed_rx.recv().await {
            taken.push(bytes);
        }
        let left = unread.lock().unwrap().len();
        (taken, left)
    }

    #[tokio::test]
    async fn the_bridge_feeds_data_past_a_reset_and_a_mode_until_the_circuit_is_gone() {
        let (_reader, tty, _feed) = urf::tty::spawn(config(), Unheard);
        let reset = urf::circuit::Reset {
            reason: urf::circuit::ResetReason::Remote,
            detail: String::new(),
        };
        let script = vec![
            Ok(data(b"one")),
            Ok(Received::Reset(reset)),
            Ok(Received::Terminal(urf::circuit::Terminal::Binary(true))),
            Ok(data(b"two")),
            Err(urf::circuit::Error::Disconnected),
            Ok(data(b"never")),
        ];
        let fed = vec![Bytes::from_static(b"one"), Bytes::from_static(b"two")];
        assert_eq!(bridged(script, tty, true).await, (fed, 1));
    }

    #[tokio::test]
    async fn the_bridge_ends_when_its_tty_no_longer_takes_input() {
        let (_reader, tty, _feed) = urf::tty::spawn(config(), Unheard);
        let script = vec![Ok(data(b"one")), Ok(data(b"never"))];
        assert_eq!(bridged(script, tty, false).await, (Vec::new(), 1));
    }

    #[tokio::test]
    async fn the_bridge_ends_when_its_tty_cannot_be_told_of_a_loss() {
        let loss = Loss { reason: LossReason::Reassembly, detail: String::new() };
        let script = vec![Ok(Received::Lost(loss)), Ok(data(b"never"))];
        assert_eq!(bridged(script, a_writer_whose_tty_has_ended(), true).await, (Vec::new(), 1));
    }

    #[tokio::test]
    async fn the_bridge_ends_when_its_tty_cannot_take_the_callers_echo() {
        let script = vec![
            Ok(Received::Terminal(urf::circuit::Terminal::LocalEcho(true))),
            Ok(data(b"never")),
        ];
        assert_eq!(bridged(script, a_writer_whose_tty_has_ended(), true).await, (Vec::new(), 1));
    }

    #[tokio::test]
    async fn data_the_engine_lost_asks_the_user_to_send_it_again() {
        let (script, received) = mpsc::channel(4);
        let (feed_tx, mut feed_rx) = mpsc::channel(4);
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let config = urf::tty::Config {
            echo: None,
            line_ending: urf::tty::LineEnding::Cr,
            mode: urf::tty::Mode::Cooked,
            charset: urf::tty::Charset::Ascii,
        };
        let network = RadioNetworkHandle::new(sender, Paclen::default(), std::time::Duration::ZERO);
        let (_tty_reader, tty_writer, _feed) = urf::tty::spawn(config, network);
        let loss = Loss { reason: LossReason::Reassembly, detail: String::new() };
        script.send(Ok(Received::Lost(loss))).await.unwrap();
        script.send(Ok(Received::Data(Bytes::from_static(b"B\r")))).await.unwrap();
        script.send(Ok(Received::Closed(Close::normal()))).await.unwrap();

        radio_bridge(Box::new(Scripted(received)), feed_tx, tty_writer).await;

        assert_eq!(
            far.recv().await,
            Ok(Received::Data(Bytes::from_static(b"*** Data lost; please send it again\r")))
        );
        assert_eq!(feed_rx.recv().await, Some(Bytes::from_static(b"B\r")));
        assert_eq!(feed_rx.recv().await, None);
    }
}
