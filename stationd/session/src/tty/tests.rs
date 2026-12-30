// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;

use super::*;
use urf::circuit::testing::{Script, Scripted};
use urf::circuit::{Close, Loss, Reason, Reset, ResetReason, Sent};
use urf_term::{Change, Charset, Error, LineEnding, Read};

fn attached() -> (Attachment, Circuit) {
    let (near, far) = urf::circuit::pair(16);
    (attach(near, Terminal::radio()), far)
}

async fn hear(far: &mut Circuit) -> Received {
    tokio::time::timeout(Duration::from_secs(3600), far.recv())
        .await
        .expect("the circuit hears something within the hour")
}

#[tokio::test(start_paused = true)]
async fn a_flush_is_answered_when_the_text_ahead_of_it_has_been_read() {
    let (attachment, mut far) = attached();
    let began = tokio::time::Instant::now();
    attachment.writer.write_str("prompt> ").await.unwrap();
    let flushing = attachment.writer.flush();
    tokio::pin!(flushing);
    let heard = tokio::select! {
        heard = hear(&mut far) => heard,
        flushed = &mut flushing => panic!("{flushed:?} before the text was read"),
    };
    assert_eq!(heard, Received::Data(Bytes::from_static(b"prompt> ")));
    assert_eq!(began.elapsed(), Duration::ZERO);
    let flushed = tokio::select! {
        flushed = &mut flushing => flushed,
        more = hear(&mut far) => panic!("{more:?}"),
    };
    assert_eq!(flushed, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn a_flush_fails_when_the_circuit_ends_with_the_text_still_queued() {
    let (attachment, far) = attached();
    attachment.writer.write_str("one\n").await.unwrap();
    let flushing = attachment.writer.flush();
    tokio::pin!(flushing);
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut flushing).await.is_err());
    drop(far);
    assert_eq!(flushing.await, Err(Error::Disconnected));
}

#[tokio::test(start_paused = true)]
async fn a_flush_fails_when_the_circuit_has_ended_with_text_ahead_of_it() {
    let (attachment, far) = attached();
    attachment.writer.write_str("prompt> ").await.unwrap();
    far.disconnect();
    assert_eq!(attachment.writer.flush().await, Err(Error::Disconnected));
}

#[tokio::test]
async fn a_flush_with_nothing_queued_fails_when_the_circuit_has_ended() {
    let (attachment, far) = attached();
    drop(far);
    attachment.writer.write_str("one\n").await.unwrap();
    assert_eq!(attachment.writer.flush().await, Err(Error::Disconnected));
}

#[tokio::test(start_paused = true)]
async fn a_switch_of_mode_goes_out_behind_the_text_written_before_it() {
    let (attachment, mut far) = attached();
    let began = tokio::time::Instant::now();
    attachment.writer.write_str("go ahead\n").await.unwrap();
    attachment.writer.apply(Change::Mode(Mode::Raw)).await.unwrap();
    assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"go ahead\r")));
    let binary = urf::circuit::Terminal::Binary(true);
    assert_eq!(hear(&mut far).await, Received::Terminal(binary));
    assert_eq!(began.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn output_goes_out_as_it_is_written() {
    let (attachment, mut far) = attached();
    let began = tokio::time::Instant::now();
    attachment.writer.write_str("one\n").await.unwrap();
    attachment.writer.write_str("two\n").await.unwrap();
    assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"one\r")));
    assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"two\r")));
    assert_eq!(began.elapsed(), Duration::ZERO);
}

#[test]
fn a_radio_terminal_echoes_nothing_and_ends_its_lines_with_a_cr() {
    let Terminal { config, size } = Terminal::radio();
    assert_eq!(
        (config.echo, config.line_ending, config.mode, config.charset, size),
        (None, LineEnding::Cr, Mode::Cooked, Charset::Ascii, None)
    );
}

#[tokio::test]
async fn a_line_typed_on_a_radio_circuit_is_read_once_and_not_echoed() {
    let (mut attachment, mut far) = attached();
    far.send(Bytes::from_static(b"US")).await.unwrap();
    far.send(Bytes::from_static(b"ERS\r")).await.unwrap();
    let read = attachment.reader.read(80).await;
    assert_eq!(read, Ok(Read::Line(Bytes::from_static(b"USERS"))));
    attachment.writer.write_str("done\n").await.unwrap();
    assert_eq!(hear(&mut far).await, Received::Data(Bytes::from_static(b"done\r")));
}

fn scripted() -> (Attachment, Script, mpsc::Receiver<Sent>) {
    let (script, received) = mpsc::channel(4);
    let (sent, written) = mpsc::channel(4);
    let sender = Sender::new(sent, CancellationToken::new());
    let circuit = Circuit::new(sender, Box::new(Scripted(received)));
    (attach(circuit, Terminal::radio()), script, written)
}

fn reset() -> Received {
    Received::Reset(Reset { reason: ResetReason::Remote, detail: String::new() })
}

async fn next_written(written: &mut mpsc::Receiver<Sent>) -> Bytes {
    match written.recv().await {
        Some(Sent::Data(data)) => data,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_listing_and_its_prompt_are_given_to_the_circuit_as_written_with_one_flush_behind_them() {
    let (attachment, _script, mut written) = scripted();
    let writer = attachment.writer.clone();
    tokio::spawn(async move {
        for text in ["NODES\n", "KZ2X-7\n", "> "] {
            writer.write_str(text).await.unwrap();
        }
        writer.flush().await
    });
    for text in ["NODES\r", "KZ2X-7\r", "> "] {
        assert_eq!(next_written(&mut written).await, text);
    }
    assert!(matches!(written.recv().await, Some(Sent::Flush(_))));
}

#[tokio::test]
async fn a_caller_is_told_of_a_reset_and_of_a_loss_and_the_session_goes_on() {
    let (mut attachment, script, mut written) = scripted();
    script.send(reset()).await.unwrap();
    let told = Bytes::from_static(b"*** Reset (by remote); text may be missing.\r");
    assert_eq!(next_written(&mut written).await, told);
    script.send(Received::Lost(Loss::Reassembly)).await.unwrap();
    let told = Bytes::from_static(b"*** Text was lost (reassembly failed).\r");
    assert_eq!(next_written(&mut written).await, told);

    script.send(Received::Data(Bytes::from_static(b"USERS\r"))).await.unwrap();
    let read = attachment.reader.read(80).await;
    assert_eq!(read, Ok(Read::Line(Bytes::from_static(b"USERS"))));
}

#[tokio::test]
async fn whoever_has_the_terminal_hears_of_each_reset_and_of_no_loss() {
    let (mut attachment, script, _written) = scripted();
    script.send(Received::Lost(Loss::Reassembly)).await.unwrap();
    for heard in [1, 2] {
        script.send(reset()).await.unwrap();
        attachment.resets.changed().await.unwrap();
        assert_eq!(*attachment.resets.borrow_and_update(), heard);
    }
}

#[tokio::test(start_paused = true)]
async fn a_reset_or_a_loss_ends_the_session_of_a_program_that_reads_a_raw_terminal() {
    for gap in [reset(), Received::Lost(Loss::Reassembly)] {
        let (mut attachment, script, mut written) = scripted();
        attachment.writer.apply(Change::Mode(Mode::Raw)).await.unwrap();
        let raw = written.recv().await;
        assert!(matches!(raw, Some(Sent::Terminal(circuit::Terminal::Binary(true)))));
        let data = |text| Received::Data(Bytes::from_static(text));
        for next in [data(b"before"), gap.clone(), data(b"after")] {
            script.try_send(next).unwrap();
        }

        let hung_up = attachment.hung_up.cancelled();
        let hung_up = tokio::time::timeout(Duration::from_secs(3600), hung_up).await;
        hung_up.expect("the session is hung up on");
        let read = attachment.reader.read(80).await;
        assert_eq!(read, Ok(Read::Raw(Bytes::from_static(b"before"))), "{gap:?}");
        assert_eq!(attachment.reader.read(80).await, Err(Error::Disconnected), "{gap:?}");
        assert!(attachment.sender.send(Bytes::from_static(b"more")).await.is_err(), "{gap:?}");
        assert!(written.try_recv().is_err(), "{gap:?}");
        assert_eq!(*attachment.resets.borrow(), 0, "{gap:?}");
    }
}

#[tokio::test]
async fn a_circuit_that_ends_hangs_up_and_its_reader_is_disconnected() {
    let (mut attachment, far) = attached();
    far.sender().close(Close { reason: Reason::Timeout, detail: String::new() });
    attachment.hung_up.cancelled().await;
    assert_eq!(attachment.reader.read(80).await, Err(Error::Disconnected));
}

#[tokio::test(start_paused = true)]
async fn a_session_that_stops_hearing_lets_go_of_a_circuit_with_input_it_has_not_read() {
    let (attachment, far) = attached();
    let typing = async { while far.send(Bytes::from_static(b"more\r")).await.is_ok() {} };
    tokio::pin!(typing);
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut typing).await.is_err());
    attachment.hearing.abort();
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut typing).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_session_that_reads_no_input_is_hung_up_on_a_minute_after_its_circuit_ends() {
    let (attachment, far) = attached();
    let typing = async { while far.send(Bytes::from_static(b"more\r")).await.is_ok() {} };
    assert!(tokio::time::timeout(Duration::from_secs(600), typing).await.is_err());
    assert!(!attachment.hung_up.is_cancelled());

    let gone = tokio::time::Instant::now();
    drop(far);
    let hung_up = attachment.hung_up.cancelled();
    let hung_up = tokio::time::timeout(Duration::from_secs(600), hung_up).await;
    hung_up.expect("the session is hung up on");
    assert_eq!(gone.elapsed().as_secs(), 60);
}
