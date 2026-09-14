// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Shared incoming FBB forwarding protocol logic.
//!
//! Implements the receive side of the FBB proposal/transfer protocol,
//! parameterized by an abstract line and byte IO trait ([`FbbIo`]).
//! Both the relay server (raw TCP) and the BBS session (abstract `Io`)
//! use this module to avoid duplicating the proposal loop, FS response
//! generation, and binary transfer decoding.
//!
//! ## Protocol flow
//!
//! 1. Caller has already exchanged SIDs before calling [`run_fbb_receive`].
//! 2. We send `FF` (no outgoing proposals).
//! 3. Remote sends proposal lines (`FB`/`FA`/`FC`) followed by `F>`.
//! 4. We reply with `FS` containing `+` (accept) or `-` (reject/duplicate BID).
//! 5. Remote sends message bodies (FBB binary framing) for accepted proposals.
//! 6. We store each received message via [`ForwardHandle::receive_message`].
//! 7. Repeat from step 2 until remote sends `FF` or `FQ`.

use std::io;

use crate::core::services::forward::ForwardHandle;
use crate::mail::fbb::HANGUP_WAIT;
use crate::mail::fbb::proposal::{self, Disposition, Proposal};
use crate::mail::fbb::transfer;
use crate::store::message as message_store;

/// Outcome of an FBB receive session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbbOutcome {
    /// Remote sent `FF` — no more proposals, session ended cleanly.
    Done,
    /// Remote sent `FQ` — explicit quit, disconnect requested.
    Quit,
}

/// Outcome of reading a proposal batch from the remote.
enum BatchEnd {
    /// Remote sent `FF` — no proposals available.
    NoProposals,
    /// Remote sent `FQ` — session is over.
    Quit,
    /// Remote sent `F>` checksum — proposals are complete.
    ChecksumReceived,
}

/// Abstract IO for the FBB forwarding protocol.
///
/// Implementations wrap either a framed TCP stream (relay) or a
/// session `Io` adapter (BBS), providing line-oriented text IO and
/// raw byte IO for binary transfer framing.
pub trait FbbIo: Send {
    /// Read one line (without trailing CRLF). Returns `None` on EOF.
    fn read_line(
        &mut self,
    ) -> impl std::future::Future<Output = Result<Option<String>, io::Error>> + Send;

    /// Send a text line (implementation adds CRLF).
    fn send_line(
        &mut self,
        line: &str,
    ) -> impl std::future::Future<Output = Result<(), io::Error>> + Send;

    /// Read raw bytes for FBB binary transfer framing.
    ///
    /// Reads binary data from the transport into `buf`, returning the
    /// number of bytes read. Returns 0 on EOF.
    fn read_raw(
        &mut self,
        buf: &mut [u8],
    ) -> impl std::future::Future<Output = Result<usize, io::Error>> + Send;

    /// Return any bytes already buffered by the line codec that have
    /// not yet been consumed. These must be drained before switching
    /// to raw binary reads. Returns an empty slice if nothing is buffered.
    fn drain_read_buffer(&mut self) -> Vec<u8>;
}

/// Run the incoming FBB proposal/receive loop.
///
/// The caller must have already exchanged SIDs before calling this.
/// The `label` string is used for log messages (e.g. "Relay 1.2.3.4:5678"
/// or "BBS VK2DOT").
pub async fn run_fbb_receive(
    io: &mut impl FbbIo,
    label: &str,
    remote_call: &str,
    messages: &message_store::Handle,
    forward: Option<&ForwardHandle>,
) -> io::Result<FbbOutcome> {
    loop {
        // Tell the remote we have no outgoing proposals.
        io.send_line("FF").await?;

        // Read proposals from the remote.
        let mut proposals: Vec<Proposal> = Vec::new();
        let batch_done = loop {
            let line = match io.read_line().await? {
                Some(l) => l,
                None => return Ok(FbbOutcome::Quit),
            };
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }

            if line.eq_ignore_ascii_case("FF") {
                break BatchEnd::NoProposals;
            }
            if line.eq_ignore_ascii_case("FQ") {
                break BatchEnd::Quit;
            }
            if line.starts_with("F>") {
                break BatchEnd::ChecksumReceived;
            }

            match proposal::parse_proposal_line(&line) {
                Ok(prop) => {
                    log::debug!(
                        "{label}: proposal {} {} from={} to={} bid={}",
                        prop.format.as_str(),
                        prop.msg_type.as_char(),
                        prop.from,
                        prop.to,
                        prop.bid,
                    );
                    proposals.push(prop);
                }
                Err(e) => {
                    log::debug!("{label}: ignoring unparseable line: {e}");
                }
            }
        };

        match batch_done {
            BatchEnd::Quit => {
                log::info!("{label}: {remote_call} session complete");
                return Ok(FbbOutcome::Quit);
            }
            BatchEnd::NoProposals => {
                log::info!("{label}: {remote_call} session complete");
                quit(io).await?;
                return Ok(FbbOutcome::Done);
            }
            BatchEnd::ChecksumReceived => {
                // Process the proposal batch.
            }
        }

        if proposals.is_empty() {
            quit(io).await?;
            return Ok(FbbOutcome::Done);
        }

        // Decide accept/reject for each proposal via BID deduplication.
        let dispositions = compute_dispositions(&proposals, messages);
        let accepted_count =
            dispositions.iter().filter(|d| matches!(d, Disposition::Accept)).count();

        log::info!(
            "{label}: {remote_call} batch: {} proposals, {} accepted",
            proposals.len(),
            accepted_count,
        );

        // Send FS response.
        let fs_line = proposal::encode_fs_line(&dispositions);
        io.send_line(&fs_line).await?;

        // Receive bodies for accepted proposals using FBB binary framing.
        if accepted_count > 0 {
            receive_bodies(io, label, remote_call, &proposals, &dispositions, forward).await?;
        }
    }
}

async fn quit(io: &mut impl FbbIo) -> io::Result<()> {
    io.send_line("FQ").await?;
    let hung_up = async {
        while io.read_line().await?.is_some() {}
        Ok::<(), io::Error>(())
    };
    let _ = tokio::time::timeout(HANGUP_WAIT, hung_up).await;
    Ok(())
}

/// Check each proposal's BID against the message store and return
/// accept/reject dispositions.
fn compute_dispositions(
    proposals: &[Proposal],
    messages: &message_store::Handle,
) -> Vec<Disposition> {
    proposals
        .iter()
        .map(|prop| {
            if prop.bid.is_empty() {
                return Disposition::Accept;
            }
            match messages.has_bid(&prop.bid) {
                Ok(true) => Disposition::Reject,
                Ok(false) => Disposition::Accept,
                Err(e) => {
                    log::warn!("BID check failed for {}: {e}, accepting", prop.bid);
                    Disposition::Accept
                }
            }
        })
        .collect()
}

/// Receive FBB binary-framed message bodies for all accepted proposals
/// and store them via the forward handle.
async fn receive_bodies(
    io: &mut impl FbbIo,
    label: &str,
    remote_call: &str,
    proposals: &[Proposal],
    dispositions: &[Disposition],
    forward: Option<&ForwardHandle>,
) -> io::Result<()> {
    let accepted: Vec<usize> = dispositions
        .iter()
        .enumerate()
        .filter(|(_, d)| matches!(d, Disposition::Accept))
        .map(|(i, _)| i)
        .collect();

    // Drain any bytes already buffered by the line codec before switching
    // to raw binary mode.
    let mut raw_buf: Vec<u8> = io.drain_read_buffer();

    for &prop_idx in &accepted {
        let prop = &proposals[prop_idx];

        let (body, title) = read_binary_message(io, &mut raw_buf).await?;

        log::debug!(
            "{label}: {remote_call} received body for bid={} ({} bytes)",
            prop.bid,
            body.len(),
        );

        // Store the message via the forward handle.
        if let Some(fwd) = forward {
            match fwd
                .receive_message(
                    prop.msg_type,
                    prop.from.clone(),
                    prop.to.clone(),
                    prop.at_bbs.clone(),
                    prop.bid.clone(),
                    title,
                    body,
                    Vec::new(),
                )
                .await
            {
                Ok(msg_id) => {
                    log::info!(
                        "{label}: {remote_call} stored msg #{msg_id} from {} to {} (bid={})",
                        prop.from,
                        prop.to,
                        prop.bid,
                    );
                }
                Err(e) => {
                    log::warn!("{label}: {remote_call} store rejected bid={}: {e}", prop.bid);
                }
            }
        } else {
            log::warn!("{label}: {remote_call} forwarding disabled, discarding message");
        }
    }

    Ok(())
}

/// Read a complete FBB binary transfer message from raw byte IO.
///
/// Accumulates bytes in `buf` until a complete frame (header + data
/// blocks + end marker) is decoded. Returns `(body, title)`.
async fn read_binary_message(
    io: &mut impl FbbIo,
    buf: &mut Vec<u8>,
) -> io::Result<(Vec<u8>, String)> {
    let mut tmp = [0u8; 4096];
    loop {
        if !buf.is_empty() {
            match transfer::decode_binary_message_counted(buf) {
                Ok((title, body, _offset, consumed)) => {
                    buf.drain(..consumed);
                    return Ok((body, title));
                }
                Err(transfer::TransferError::TruncatedFrame) => {
                    // Need more data.
                }
                Err(e) => {
                    return Err(io::Error::other(format!("binary transfer decode: {e}")));
                }
            }
        }

        let n = io.read_raw(&mut tmp).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed during binary transfer",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::time::Duration;

    use tokio::sync::mpsc;

    use crate::core::services::forward::ForwardCommand;
    use crate::types::message;

    struct ScriptedIo {
        chunks: VecDeque<Vec<u8>>,
        buf: Vec<u8>,
        output: Vec<String>,
        stalls: bool,
        eofs: usize,
    }

    impl ScriptedIo {
        /// Each line arrives as its own CR-ended chunk.
        fn new(lines: &[&str]) -> Self {
            Self {
                chunks: lines.iter().map(|line| format!("{line}\r").into_bytes()).collect(),
                buf: Vec::new(),
                output: Vec::new(),
                stalls: false,
                eofs: 0,
            }
        }

        fn chunk(&mut self, bytes: Vec<u8>) {
            self.chunks.push_back(bytes);
        }

        async fn next_chunk(&mut self) -> Option<Vec<u8>> {
            match self.chunks.pop_front() {
                Some(chunk) => Some(chunk),
                None if self.stalls => std::future::pending().await,
                None => {
                    self.eofs += 1;
                    None
                }
            }
        }
    }

    impl FbbIo for ScriptedIo {
        async fn read_line(&mut self) -> Result<Option<String>, io::Error> {
            loop {
                if let Some(line) = crate::mail::fbb::take_line(&mut self.buf) {
                    return Ok(Some(line));
                }
                match self.next_chunk().await {
                    Some(chunk) => self.buf.extend_from_slice(&chunk),
                    None => return Ok(None),
                }
            }
        }

        async fn send_line(&mut self, line: &str) -> Result<(), io::Error> {
            self.output.push(line.to_owned());
            Ok(())
        }

        async fn read_raw(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
            if self.buf.is_empty() {
                match self.next_chunk().await {
                    Some(chunk) => self.buf = chunk,
                    None => return Ok(0),
                }
            }
            let n = self.buf.len().min(buf.len());
            buf[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            Ok(n)
        }

        fn drain_read_buffer(&mut self) -> Vec<u8> {
            std::mem::take(&mut self.buf)
        }
    }

    fn store() -> (tempfile::TempDir, message_store::Handle) {
        let dir = tempfile::tempdir().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        (dir, store)
    }

    /// A forward handle whose task records the one message it is given.
    fn recording_forward() -> (ForwardHandle, tokio::task::JoinHandle<(String, String, Vec<u8>)>) {
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            match rx.recv().await {
                Some(ForwardCommand::ReceiveMessage { subject, bid, body, reply, .. }) => {
                    reply.send(Ok(message::Id(2))).unwrap();
                    (subject, bid, body)
                }
                other => panic!("expected ReceiveMessage, got {other:?}"),
            }
        });
        (ForwardHandle::new(tx), stored)
    }

    #[tokio::test]
    async fn a_received_bodys_subject_is_its_transfer_title() {
        let (_dir, store) = store();
        let (forward, stored) = recording_forward();
        let mut io = ScriptedIo::new(&["FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4", "F> 00"]);
        io.chunk(transfer::encode_binary_message("Fifth try", b"body", 0, 256).unwrap());
        io.chunk(b"FQ\r".to_vec());

        let outcome =
            run_fbb_receive(&mut io, "test", "N7LEM", &store, Some(&forward)).await.unwrap();

        assert_eq!(outcome, FbbOutcome::Quit);
        assert_eq!(io.output, vec!["FF", "FS +", "FF"]);
        assert_eq!(
            stored.await.unwrap(),
            ("Fifth try".to_owned(), "5_N7LEM".to_owned(), b"body".to_vec())
        );
    }

    #[tokio::test]
    #[ignore]
    async fn the_partners_ff_in_the_same_chunk_as_the_last_body_is_heard() {
        let (_dir, store) = store();
        let (forward, stored) = recording_forward();
        let mut io = ScriptedIo::new(&["FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4", "F> 00"]);
        let mut chunk = transfer::encode_binary_message("Fifth try", b"body", 0, 256).unwrap();
        chunk.extend_from_slice(b"FF\r");
        io.chunk(chunk);

        let outcome =
            run_fbb_receive(&mut io, "test", "N7LEM", &store, Some(&forward)).await.unwrap();

        assert_eq!(outcome, FbbOutcome::Done);
        assert_eq!(io.output, vec!["FF", "FS +", "FF", "FQ"]);
        assert_eq!(stored.await.unwrap().0, "Fifth try");
    }

    #[tokio::test]
    async fn the_partners_fq_is_not_answered() {
        let (_dir, store) = store();
        let mut io = ScriptedIo::new(&["FQ"]);

        let outcome = run_fbb_receive(&mut io, "test", "N7LEM", &store, None).await.unwrap();

        assert_eq!(outcome, FbbOutcome::Quit);
        assert_eq!(io.output, vec!["FF"]);
    }

    #[tokio::test]
    async fn after_saying_fq_the_receiver_waits_for_the_partner_to_hang_up() {
        let (_dir, store) = store();
        let mut io = ScriptedIo::new(&["FF"]);

        let outcome = run_fbb_receive(&mut io, "test", "N7LEM", &store, None).await.unwrap();

        assert_eq!(outcome, FbbOutcome::Done);
        assert_eq!(io.output, vec!["FF", "FQ"]);
        assert_eq!(io.eofs, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_never_hangs_up_is_given_up_on_after_thirty_seconds() {
        let (_dir, store) = store();
        let mut io = ScriptedIo::new(&["FF"]);
        io.stalls = true;
        let t0 = tokio::time::Instant::now();

        let outcome = run_fbb_receive(&mut io, "test", "N7LEM", &store, None).await.unwrap();

        assert_eq!(outcome, FbbOutcome::Done);
        assert_eq!(io.output, vec!["FF", "FQ"]);
        assert_eq!(t0.elapsed(), Duration::from_secs(30));
    }
}
