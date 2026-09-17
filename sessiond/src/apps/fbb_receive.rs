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
//! 1. Caller has already exchanged SIDs before calling [`run_fbb_receive`],
//!    and sent the prompt a LinBPQ caller waits for.  The caller
//!    proposes first; we say nothing (LinBPQ BBSUtilities.c:12872).
//! 2. Remote sends proposal lines (`FB`/`FA`/`FC`) followed by `F>`,
//!    whose checksum must cancel the sum of the lines ([`Checksum`]).
//! 3. We reply with `FS`: the forward task decides
//!    ([`ForwardHandle::dispositions`]), declining a known BID.
//! 4. Remote sends message bodies (FBB binary framing) for accepted proposals.
//! 5. We store each received message via [`ForwardHandle::receive_message`].
//! 6. Our turn: `FF`, since we have nothing to propose.
//! 7. Repeat from step 2 until remote sends `FF` (we say `FQ` and wait
//!    for it to hang up) or `FQ` (we hang up).

use std::io;

use crate::core::services::forward::ForwardHandle;
use crate::mail::fbb::bodies::Bodies;
use crate::mail::fbb::proposal::{self, Checksum, Disposition, Proposal};
use crate::mail::fbb::sid::SidFlags;
use crate::mail::fbb::transfer;
use crate::mail::fbb::{HANGUP_WAIT, take_line};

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
/// session `Io` adapter (BBS).  The loop here frames lines and
/// binary bodies itself out of one buffer, so `read` must hand over
/// anything the implementation read ahead before the loop started.
pub trait FbbIo: Send {
    /// Read raw bytes into `buf`, returning how many.  0 means EOF.
    fn read(
        &mut self,
        buf: &mut [u8],
    ) -> impl std::future::Future<Output = Result<usize, io::Error>> + Send;

    /// Send a text line (implementation adds the line ending).
    fn send_line(
        &mut self,
        line: &str,
    ) -> impl std::future::Future<Output = Result<(), io::Error>> + Send;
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
    ours: &SidFlags,
    theirs: &SidFlags,
    forward: Option<&ForwardHandle>,
) -> io::Result<FbbOutcome> {
    let Some(bodies) = ours.bodies(theirs) else {
        return Err(io::Error::other("the partner's SID offers no compressed forwarding"));
    };
    let mut buf = Vec::new();
    loop {
        // Read proposals from the remote.
        let mut proposals: Vec<Proposal> = Vec::new();
        let mut checksum = Checksum::default();
        let batch_done = loop {
            let line = match read_line(io, &mut buf).await? {
                Some(l) => l,
                None => return Ok(FbbOutcome::Quit),
            };

            if line.eq_ignore_ascii_case("FF") {
                break BatchEnd::NoProposals;
            }
            if line.eq_ignore_ascii_case("FQ") {
                break BatchEnd::Quit;
            }
            if line.starts_with("F>") {
                if let Err(e) = checksum.verify(&line) {
                    io.send_line("*** Proposal Checksum Error").await?;
                    return Err(io::Error::other(e.to_string()));
                }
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
                    checksum.add_line(&line);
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
                quit(io, &mut buf).await?;
                return Ok(FbbOutcome::Done);
            }
            BatchEnd::ChecksumReceived => {
                // Process the proposal batch.
            }
        }

        if proposals.is_empty() {
            quit(io, &mut buf).await?;
            return Ok(FbbOutcome::Done);
        }

        let dispositions = match forward {
            Some(fwd) => fwd
                .dispositions(proposals.clone())
                .await
                .map_err(|e| io::Error::other(e.to_string()))?,
            None => vec![Disposition::Reject; proposals.len()],
        };
        let accepted: Vec<Proposal> = proposals
            .into_iter()
            .zip(&dispositions)
            .filter(|(_, d)| matches!(d, Disposition::Accept))
            .map(|(p, _)| p)
            .collect();

        log::info!(
            "{label}: {remote_call} batch: {} proposals, {} accepted",
            dispositions.len(),
            accepted.len(),
        );

        // Send FS response.
        let fs_line = proposal::encode_fs_line(&dispositions);
        io.send_line(&fs_line).await?;

        // Receive bodies for accepted proposals using FBB binary framing.
        if let Some(fwd) = forward {
            receive_bodies(io, &mut buf, label, remote_call, bodies, &accepted, fwd).await?;
        }

        // Our turn: nothing to propose.
        io.send_line("FF").await?;
    }
}

/// The next line, reading more as needed.  `None` at EOF.
async fn read_line(io: &mut impl FbbIo, buf: &mut Vec<u8>) -> io::Result<Option<String>> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(line) = take_line(buf) {
            return Ok(Some(line));
        }
        let n = io.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn quit(io: &mut impl FbbIo, buf: &mut Vec<u8>) -> io::Result<()> {
    io.send_line("FQ").await?;
    let hung_up = async {
        while read_line(io, buf).await?.is_some() {}
        Ok::<(), io::Error>(())
    };
    let _ = tokio::time::timeout(HANGUP_WAIT, hung_up).await;
    Ok(())
}

/// Receive FBB binary-framed message bodies for the accepted proposals
/// and store them via the forward handle.
async fn receive_bodies(
    io: &mut impl FbbIo,
    buf: &mut Vec<u8>,
    label: &str,
    remote_call: &str,
    bodies: Bodies,
    accepted: &[Proposal],
    fwd: &ForwardHandle,
) -> io::Result<()> {
    for prop in accepted {
        let (raw, title) = read_binary_message(io, buf).await?;
        let received = bodies.unpack(prop, title, &raw).map_err(io::Error::other)?;

        log::debug!(
            "{label}: {remote_call} received body for bid={} ({} bytes)",
            received.bid,
            received.body.len(),
        );

        match fwd
            .receive_message(
                received.msg_type,
                received.from.clone(),
                received.to.clone(),
                received.at_bbs,
                received.bid.clone(),
                received.subject,
                received.body,
                received.attachments,
            )
            .await
        {
            Ok(msg_id) => {
                log::info!(
                    "{label}: {remote_call} stored msg #{msg_id} from {} to {} (bid={})",
                    received.from,
                    received.to,
                    received.bid,
                );
            }
            Err(e) => {
                log::warn!("{label}: {remote_call} store rejected bid={}: {e}", received.bid);
            }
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

        let n = io.read(&mut tmp).await?;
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
    use crate::mail::fbb::{lzhuf, sid};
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
        async fn send_line(&mut self, line: &str) -> Result<(), io::Error> {
            self.output.push(line.to_owned());
            Ok(())
        }

        async fn read(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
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
    }

    #[tokio::test]
    async fn a_chunk_of_cr_ended_lines_reads_back_one_line_at_a_time() {
        let mut io = ScriptedIo::new(&[]);
        io.chunk(b"FA P N7LEM VK2DOT\rFS Y\r".to_vec());
        let mut buf = Vec::new();

        assert_eq!(read_line(&mut io, &mut buf).await.unwrap(), Some("FA P N7LEM VK2DOT".into()));
        assert_eq!(read_line(&mut io, &mut buf).await.unwrap(), Some("FS Y".into()));
        assert_eq!(read_line(&mut io, &mut buf).await.unwrap(), None, "input is spent");
    }

    #[tokio::test]
    async fn a_crlf_pair_ends_one_line() {
        let mut io = ScriptedIo::new(&[]);
        io.chunk(b"FF\r\nFQ\r".to_vec());
        let mut buf = Vec::new();

        assert_eq!(read_line(&mut io, &mut buf).await.unwrap(), Some("FF".into()));
        assert_eq!(read_line(&mut io, &mut buf).await.unwrap(), Some("FQ".into()));
    }

    fn fbb() -> SidFlags {
        sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap()
    }

    #[tokio::test]
    async fn a_partner_whose_sid_offers_no_compression_is_refused() {
        let mut io = ScriptedIo::new(&["FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4", "F>"]);
        let theirs = sid::parse_sid("[OLD-1.0-FH$]").unwrap();

        let err =
            run_fbb_receive(&mut io, "test", "N7LEM", &SidFlags::offered_to(None), &theirs, None)
                .await
                .unwrap_err();

        assert_eq!(err.to_string(), "the partner's SID offers no compressed forwarding");
        assert!(io.output.is_empty(), "{:?}", io.output);
    }

    type Stored = (String, String, Vec<u8>);

    /// A forward handle whose task answers every proposal batch with
    /// `dispositions` and records (subject, bid, body) of the messages
    /// it is given, until the handle is dropped.
    fn recording_forward(
        dispositions: Vec<Disposition>,
    ) -> (ForwardHandle, tokio::task::JoinHandle<Vec<Stored>>) {
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::Dispositions { reply, .. } => {
                        let _ = reply.send(dispositions.clone());
                    }
                    ForwardCommand::ReceiveMessage { subject, bid, body, reply, .. } => {
                        let _ = reply.send(Ok(message::Id(2)));
                        got.push((subject, bid, body));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            got
        });
        (ForwardHandle::new(tx), stored)
    }

    #[tokio::test]
    async fn a_known_bid_is_declined_and_no_body_is_expected_for_it() {
        let (forward, stored) = recording_forward(vec![Disposition::Reject, Disposition::Accept]);
        let mut io = ScriptedIo::new(&[
            "FB P N7LEM VK2DOT VK2DOT KNOWN 3",
            "FB P N7LEM VK2DOT VK2DOT NEW 3",
            "F>",
        ]);
        io.chunk(
            transfer::encode_binary_message(
                "Two",
                &lzhuf::compress(b"two", lzhuf::Framing::B0),
                0,
                256,
            )
            .unwrap(),
        );
        io.chunk(b"FQ\r".to_vec());

        let outcome = run_fbb_receive(
            &mut io,
            "test",
            "N7LEM",
            &SidFlags::offered_to(None),
            &fbb(),
            Some(&forward),
        )
        .await
        .unwrap();
        drop(forward);

        assert_eq!(outcome, FbbOutcome::Quit);
        assert_eq!(io.output, vec!["FS -+", "FF"]);
        assert_eq!(
            stored.await.unwrap(),
            vec![("Two".to_owned(), "NEW".to_owned(), b"two".to_vec())]
        );
    }

    #[tokio::test]
    async fn a_wrong_proposal_checksum_is_refused() {
        let (forward, _stored) = recording_forward(vec![Disposition::Accept]);
        let mut io = ScriptedIo::new(&["FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4", "F> 00"]);

        let err = run_fbb_receive(
            &mut io,
            "test",
            "N7LEM",
            &SidFlags::offered_to(None),
            &fbb(),
            Some(&forward),
        )
        .await
        .unwrap_err();

        assert_eq!(err.to_string(), "proposal checksum mismatch: lines sum to A7, trailer 00");
        assert_eq!(io.output, vec!["*** Proposal Checksum Error"]);
    }

    #[tokio::test]
    async fn the_partners_checksum_trailer_is_checked() {
        let (forward, stored) = recording_forward(vec![Disposition::Accept]);
        let mut io = ScriptedIo::new(&["FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4", "F> 59"]);
        io.chunk(
            transfer::encode_binary_message(
                "Fifth try",
                &lzhuf::compress(b"body", lzhuf::Framing::B0),
                0,
                256,
            )
            .unwrap(),
        );
        io.chunk(b"FQ\r".to_vec());

        let outcome = run_fbb_receive(
            &mut io,
            "test",
            "N7LEM",
            &SidFlags::offered_to(None),
            &fbb(),
            Some(&forward),
        )
        .await
        .unwrap();
        drop(forward);

        assert_eq!(outcome, FbbOutcome::Quit);
        assert_eq!(stored.await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_received_bodys_subject_is_its_transfer_title() {
        let (forward, stored) = recording_forward(vec![Disposition::Accept]);
        let mut io = ScriptedIo::new(&["FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4", "F>"]);
        io.chunk(
            transfer::encode_binary_message(
                "Fifth try",
                &lzhuf::compress(b"body", lzhuf::Framing::B0),
                0,
                256,
            )
            .unwrap(),
        );
        io.chunk(b"FQ\r".to_vec());

        let outcome = run_fbb_receive(
            &mut io,
            "test",
            "N7LEM",
            &SidFlags::offered_to(None),
            &fbb(),
            Some(&forward),
        )
        .await
        .unwrap();
        drop(forward);

        assert_eq!(outcome, FbbOutcome::Quit);
        assert_eq!(io.output, vec!["FS +", "FF"]);
        assert_eq!(
            stored.await.unwrap(),
            vec![("Fifth try".to_owned(), "5_N7LEM".to_owned(), b"body".to_vec())]
        );
    }

    #[tokio::test]
    async fn the_partners_ff_in_the_same_chunk_as_the_last_body_is_heard() {
        let (forward, stored) = recording_forward(vec![Disposition::Accept]);
        let mut io = ScriptedIo::new(&["FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4", "F>"]);
        let mut chunk = transfer::encode_binary_message(
            "Fifth try",
            &lzhuf::compress(b"body", lzhuf::Framing::B0),
            0,
            256,
        )
        .unwrap();
        chunk.extend_from_slice(b"FF\r");
        io.chunk(chunk);

        let outcome = run_fbb_receive(
            &mut io,
            "test",
            "N7LEM",
            &SidFlags::offered_to(None),
            &fbb(),
            Some(&forward),
        )
        .await
        .unwrap();
        drop(forward);

        assert_eq!(outcome, FbbOutcome::Done);
        assert_eq!(io.output, vec!["FS +", "FF", "FQ"]);
        assert_eq!(stored.await.unwrap()[0].0, "Fifth try");
    }

    #[tokio::test]
    async fn the_partners_fq_is_not_answered() {
        let mut io = ScriptedIo::new(&["FQ"]);

        let outcome =
            run_fbb_receive(&mut io, "test", "N7LEM", &SidFlags::offered_to(None), &fbb(), None)
                .await
                .unwrap();

        assert_eq!(outcome, FbbOutcome::Quit);
        assert!(io.output.is_empty(), "the caller proposes first; we say nothing: {:?}", io.output);
    }

    #[tokio::test]
    async fn after_saying_fq_the_receiver_waits_for_the_partner_to_hang_up() {
        let mut io = ScriptedIo::new(&["FF"]);

        let outcome =
            run_fbb_receive(&mut io, "test", "N7LEM", &SidFlags::offered_to(None), &fbb(), None)
                .await
                .unwrap();

        assert_eq!(outcome, FbbOutcome::Done);
        assert_eq!(io.output, vec!["FQ"]);
        assert_eq!(io.eofs, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_never_hangs_up_is_given_up_on_after_thirty_seconds() {
        let mut io = ScriptedIo::new(&["FF"]);
        io.stalls = true;
        let t0 = tokio::time::Instant::now();

        let outcome =
            run_fbb_receive(&mut io, "test", "N7LEM", &SidFlags::offered_to(None), &fbb(), None)
                .await
                .unwrap();

        assert_eq!(outcome, FbbOutcome::Done);
        assert_eq!(io.output, vec!["FQ"]);
        assert_eq!(t0.elapsed(), Duration::from_secs(30));
    }
}
