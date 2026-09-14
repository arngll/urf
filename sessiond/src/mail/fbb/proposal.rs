// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! FA/FB proposal line codec and FS disposition response handling.
//!
//! During an FBB forwarding session, the sending station proposes messages via
//! `FA` (ASCII) or `FB` (binary/compressed) lines. Each proposal has exactly
//! 8 space-separated fields:
//!
//! ```text
//! FB P F6FBB N7LEM NOAM 12345_F6FBB 1234 567
//! ```
//!
//! Fields: `format msg_type from to at_bbs bid size compressed_size`
//!
//! The receiving station responds with an `FS` line containing one disposition
//! character per proposal: `+` (accept), `-` (reject), `=` (defer/already have),
//! or `!` (error).
//!
//! After all proposals, the sender emits a checksum line `F> XX` where `XX` is
//! a two-digit hex checksum computed over all proposal line bytes.

use crate::types::message;

/// A single FBB forwarding proposal.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    /// `FA` (ASCII) or `FB` (binary/compressed).
    pub format: ProposalFormat,
    /// Message type: Personal, Bulletin, or Traffic.
    pub msg_type: message::Type,
    /// Originating callsign.
    pub from: String,
    /// Destination callsign or bulletin category.
    pub to: String,
    /// Destination BBS hierarchical address (e.g. `NOAM`).
    pub at_bbs: String,
    /// Bulletin ID for duplicate detection.
    pub bid: String,
    /// Uncompressed message body size in bytes.
    pub size: usize,
    /// Compressed size (0 for FA/ASCII proposals).
    pub compressed_size: usize,
}

/// The proposal format type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProposalFormat {
    /// `FA` — ASCII (uncompressed) transfer.
    Ascii,
    /// `FB` — binary (compressed) transfer.
    Binary,
    /// `FC` — encapsulated message (B2/Winlink) with LZMA compression.
    Encapsulated,
}

impl ProposalFormat {
    /// Return the two-character wire representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            ProposalFormat::Ascii => "FA",
            ProposalFormat::Binary => "FB",
            ProposalFormat::Encapsulated => "FC",
        }
    }
}

/// Per-message disposition in an `FS` response.
///
/// The FBB protocol and its extensions (Winlink, RMS Express, etc.) use
/// several single-character codes in the `FS` response line. The full set
/// recognised by C LinBPQ's `ProcessFBBLine()` is:
///
/// - **Accept**: `+`, `Y`, `H` (FBB hold/accept)
/// - **Reject**: `-`, `N`, `R`, `E`
/// - **Defer**:  `=`, `L` (later)
/// - **Restart**: `!<offset>`, `A<offset>` — accept with resume from byte offset
#[derive(Debug, Clone, PartialEq)]
pub enum Disposition {
    /// `+`, `Y`, `H` — accept the proposed message.
    Accept,
    /// `-`, `N`, `R`, `E` — reject (do not send).
    Reject,
    /// `=`, `L` — defer (already have this BID, or try later).
    Defer,
    /// `!<offset>` or `A<offset>` — accept with restart from the given byte offset.
    /// An offset of 0 means accept from the beginning (equivalent to `Accept`).
    Restart(usize),
}

impl Disposition {
    /// Return the wire representation string.
    ///
    /// For `Accept`, `Reject`, and `Defer` this is a single character.
    /// For `Restart` this is `!` followed by the decimal offset (e.g. `!1234`).
    pub fn to_wire(&self) -> String {
        match self {
            Disposition::Accept => "+".to_string(),
            Disposition::Reject => "-".to_string(),
            Disposition::Defer => "=".to_string(),
            Disposition::Restart(offset) => format!("!{offset}"),
        }
    }

    /// Return the single-character wire representation.
    ///
    /// For `Restart`, returns `!` (the offset is not included).
    /// Use [`to_wire()`](Self::to_wire) to get the full representation.
    pub fn as_char(&self) -> char {
        match self {
            Disposition::Accept => '+',
            Disposition::Reject => '-',
            Disposition::Defer => '=',
            Disposition::Restart(_) => '!',
        }
    }

    /// Parse a single disposition character (without offset).
    ///
    /// This handles: `+`, `Y`, `H` (accept), `-`, `N`, `R`, `E` (reject),
    /// `=`, `L` (defer). For `!` and `A` (restart with offset), use
    /// [`parse_fs_line()`] which handles the trailing digits.
    pub fn from_char(c: char) -> Option<Self> {
        match c {
            '+' | 'Y' | 'y' | 'H' | 'h' => Some(Disposition::Accept),
            '-' | 'N' | 'n' | 'R' | 'r' | 'E' | 'e' => Some(Disposition::Reject),
            '=' | 'L' | 'l' => Some(Disposition::Defer),
            '!' | 'A' | 'a' => Some(Disposition::Restart(0)),
            _ => None,
        }
    }
}

/// Errors that can occur while parsing a proposal line.
#[derive(Debug, PartialEq, Eq)]
pub enum ProposalError {
    /// The format prefix is not `FA` or `FB`.
    InvalidFormat(String),
    /// A required field is missing or cannot be parsed.
    MissingField(String),
    /// The message type character is not `P`, `B`, or `T`.
    InvalidType(char),
    /// The `F>` trailer does not cancel the sum of the proposal lines.
    ChecksumMismatch { sum: u8, trailer: u8 },
    /// The `F>` trailer is not a hex byte.
    BadChecksum(String),
}

impl std::fmt::Display for ProposalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProposalError::InvalidFormat(s) => write!(f, "invalid proposal format: {s}"),
            ProposalError::MissingField(s) => write!(f, "missing field: {s}"),
            ProposalError::InvalidType(c) => write!(f, "invalid message type: {c}"),
            ProposalError::ChecksumMismatch { sum, trailer } => {
                write!(
                    f,
                    "proposal checksum mismatch: lines sum to {sum:02X}, trailer {trailer:02X}"
                )
            }
            ProposalError::BadChecksum(s) => write!(f, "unreadable proposal checksum: {s}"),
        }
    }
}

/// The running sum over a proposal batch, as LinBPQ keeps it: every
/// byte of every proposal line including its CR.  The batch ends with
/// `F> XX`, the negation of the sum, so that adding the trailer to the
/// sum gives zero (FBBRoutines.c:1037-1049, 795-820).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Checksum(u8);

impl Checksum {
    /// Add one proposal line, as written on the wire without its CR.
    pub fn add_line(&mut self, line: &str) {
        let _ = line;
        todo!()
    }

    /// The `F> XX` line that ends the batch.
    pub fn trailer(&self) -> String {
        todo!()
    }

    /// Check the partner's `F>` line.  A bare `F>` is not checked.
    pub fn verify(&self, trailer: &str) -> Result<(), ProposalError> {
        let _ = trailer;
        todo!()
    }
}

impl std::error::Error for ProposalError {}

/// Parse a proposal line into a [`Proposal`].
///
/// FA/FB proposals have 7 space-separated fields:
/// `format msg_type from at_bbs to bid size`
///
/// FC (B2/encapsulated) proposals have 6 fields:
/// `FC EM bid uncompressed_size compressed_size 0`
///
/// # Errors
///
/// Returns [`ProposalError`] if the line has too few fields, an unknown format
/// prefix, an invalid message type, or unparseable size fields.
pub fn parse_proposal_line(line: &str) -> Result<Proposal, ProposalError> {
    let parts: Vec<&str> = line.split_whitespace().collect();

    if parts.is_empty() {
        return Err(ProposalError::MissingField("empty line".into()));
    }

    match parts[0] {
        "FA" | "FB" => parse_fa_fb_proposal(&parts),
        "FC" => parse_fc_proposal(&parts),
        other => Err(ProposalError::InvalidFormat(other.into())),
    }
}

/// Parse an FA or FB proposal line (7 fields).
fn parse_fa_fb_proposal(parts: &[&str]) -> Result<Proposal, ProposalError> {
    if parts.len() < 7 {
        return Err(ProposalError::MissingField(format!("expected 7 fields, got {}", parts.len())));
    }

    let format = match parts[0] {
        "FA" => ProposalFormat::Ascii,
        "FB" => ProposalFormat::Binary,
        other => return Err(ProposalError::InvalidFormat(other.into())),
    };

    let type_char = parts[1]
        .chars()
        .next()
        .ok_or_else(|| ProposalError::MissingField("message type".into()))?;
    let msg_type =
        message::Type::from_char(type_char).ok_or(ProposalError::InvalidType(type_char))?;

    let size = parts[6]
        .parse::<usize>()
        .map_err(|_| ProposalError::MissingField("size (not a number)".into()))?;
    let compressed_size = match parts.get(7) {
        Some(field) => field
            .parse::<usize>()
            .map_err(|_| ProposalError::MissingField("compressed_size (not a number)".into()))?,
        None => 0,
    };

    Ok(Proposal {
        format,
        msg_type,
        from: parts[2].to_string(),
        at_bbs: parts[3].to_string(),
        to: parts[4].to_string(),
        bid: parts[5].to_string(),
        size,
        compressed_size,
    })
}

/// Parse an FC (B2/encapsulated) proposal line.
///
/// Format: `FC EM <bid> <uncompressed_size> <compressed_size> 0`
///
/// FC proposals don't include from/to/at_bbs/msg_type in the proposal line —
/// those fields are inside the encapsulated message (EM) container. The
/// Proposal struct stores empty strings and defaults to Personal type.
fn parse_fc_proposal(parts: &[&str]) -> Result<Proposal, ProposalError> {
    if parts.len() < 6 {
        return Err(ProposalError::MissingField(format!(
            "FC proposal: expected 6 fields, got {}",
            parts.len()
        )));
    }

    if parts[1] != "EM" {
        return Err(ProposalError::MissingField(format!(
            "FC proposal: expected 'EM' in field 2, got '{}'",
            parts[1]
        )));
    }

    let bid = parts[2].to_string();
    let size = parts[3]
        .parse::<usize>()
        .map_err(|_| ProposalError::MissingField("uncompressed_size (not a number)".into()))?;
    let compressed_size = parts[4]
        .parse::<usize>()
        .map_err(|_| ProposalError::MissingField("compressed_size (not a number)".into()))?;

    Ok(Proposal {
        format: ProposalFormat::Encapsulated,
        msg_type: message::Type::Personal, // placeholder — real type is in EM body
        from: String::new(),
        to: String::new(),
        at_bbs: String::new(),
        bid,
        size,
        compressed_size,
    })
}

/// Encode a [`Proposal`] into its wire-format line.
///
/// FA/FB: `FB P F6FBB N7LEM NOAM 12345_F6FBB 1234 567`
/// FC:    `FC EM 12345_F6FBB 1234 567 0`
pub fn encode_proposal_line(p: &Proposal) -> String {
    match p.format {
        ProposalFormat::Encapsulated => encode_fc_proposal(&p.bid, p.size, p.compressed_size),
        _ => {
            format!(
                "{} {} {} {} {} {} {}",
                p.format.as_str(),
                p.msg_type.as_char(),
                p.from,
                p.at_bbs,
                p.to,
                p.bid,
                p.size,
            )
        }
    }
}

/// Encode an FC (B2/encapsulated) proposal line.
///
/// Returns: `FC EM <bid> <uncompressed_size> <compressed_size> 0`
pub fn encode_fc_proposal(bid: &str, uncompressed: usize, compressed: usize) -> String {
    format!("FC EM {bid} {uncompressed} {compressed} 0")
}

/// Parse an `FS` disposition response line.
///
/// Expects a line starting with `FS ` (or `FS`) followed by one disposition
/// character per proposal (e.g. `FS ++-`, `FS Y!1234N`).
///
/// The `!` and `A` codes may be followed by decimal digits indicating a
/// restart byte offset (e.g. `!1234` means restart from byte 1234).
///
/// Returns `None` if the line does not start with `FS`.
pub fn parse_fs_line(line: &str) -> Option<Vec<Disposition>> {
    let line = line.trim();
    if !line.starts_with("FS") {
        return None;
    }
    // Skip "FS" and any following whitespace
    let rest = line[2..].trim_start();

    let mut dispositions = Vec::new();
    let mut chars = rest.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '+' | 'Y' | 'y' | 'H' | 'h' => {
                dispositions.push(Disposition::Accept);
            }
            '-' | 'N' | 'n' | 'R' | 'r' | 'E' | 'e' => {
                dispositions.push(Disposition::Reject);
            }
            '=' | 'L' | 'l' => {
                dispositions.push(Disposition::Defer);
            }
            '!' | 'A' | 'a' => {
                // Consume trailing digits for the restart offset
                let mut num_str = String::new();
                while let Some(&d) = chars.peek() {
                    if d.is_ascii_digit() {
                        num_str.push(d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let offset: usize = num_str.parse().unwrap_or(0);
                dispositions.push(Disposition::Restart(offset));
            }
            ' ' | '\r' | '\n' => {
                // Skip whitespace
            }
            _ => {
                // Unknown character — return None for malformed line
                return None;
            }
        }
    }

    Some(dispositions)
}

/// Encode a list of dispositions into an `FS` response line.
///
/// Returns a string like `FS ++-` or `FS +!1234-`.
pub fn encode_fs_line(dispositions: &[Disposition]) -> String {
    let mut s = String::from("FS ");
    for d in dispositions {
        s.push_str(&d.to_wire());
    }
    s
}

/// Compute the FBB proposal-batch checksum.
///
/// The checksum is the sum of all bytes across all proposal lines (each line
/// as it appears on the wire, without trailing CRLF), modulo 256, XOR'd with
/// `0xFF`.
pub fn compute_checksum(proposal_lines: &[String]) -> u8 {
    let sum: u8 =
        proposal_lines.iter().flat_map(|line| line.bytes()).fold(0u8, |acc, b| acc.wrapping_add(b));
    sum ^ 0xFF
}

/// Encode a batch of proposals into wire-format lines plus a checksum trailer.
///
/// Returns `(lines, checksum_line)` where `lines` contains one string per
/// proposal and `checksum_line` is the `F> XX` checksum line.
pub fn encode_proposals(proposals: &[Proposal]) -> (Vec<String>, String) {
    let lines: Vec<String> = proposals.iter().map(encode_proposal_line).collect();
    let cksum = compute_checksum(&lines);
    let cksum_line = format!("F> {cksum:02X}");
    (lines, cksum_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proposal_is_the_line_linbpq_writes() {
        // FBBRoutines.c:1026 -- "%s %c %s %s %s %s %d\r" over
        // FA/FB, type, From, ATBBS, To, BID, Size.
        let p = Proposal {
            format: ProposalFormat::Binary,
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            at_bbs: "VK2DOT-4".into(),
            bid: "1_N7LEM".into(),
            size: 62,
            compressed_size: 0,
        };
        assert_eq!(encode_proposal_line(&p), "FB P N7LEM VK2DOT-4 VK2DOT 1_N7LEM 62");
        assert_eq!(parse_proposal_line(&encode_proposal_line(&p)).unwrap(), p);
    }

    #[test]
    fn a_proposal_with_a_compressed_size_still_reads() {
        // What we used to write, and what a peer may append.
        let p = parse_proposal_line("FB P F6FBB NOAM N7LEM 12345_F6FBB 1234 567").unwrap();
        assert_eq!((p.from.as_str(), p.at_bbs.as_str(), p.to.as_str()), ("F6FBB", "NOAM", "N7LEM"));
        assert_eq!((p.size, p.compressed_size), (1234, 567));
    }

    #[test]
    fn parse_fb_proposal() {
        let p = parse_proposal_line("FB P F6FBB NOAM N7LEM 12345_F6FBB 1234 567").unwrap();
        assert_eq!(p.format, ProposalFormat::Binary);
        assert_eq!(p.msg_type, message::Type::Personal);
        assert_eq!(p.from, "F6FBB");
        assert_eq!(p.to, "N7LEM");
        assert_eq!(p.at_bbs, "NOAM");
        assert_eq!(p.bid, "12345_F6FBB");
        assert_eq!(p.size, 1234);
        assert_eq!(p.compressed_size, 567);
    }

    #[test]
    fn parse_fa_bulletin() {
        let p = parse_proposal_line("FA B W1AW AMPR ARRL 99_W1AW 500 0").unwrap();
        assert_eq!(p.format, ProposalFormat::Ascii);
        assert_eq!(p.msg_type, message::Type::Bulletin);
        assert_eq!(p.from, "W1AW");
        assert_eq!(p.to, "ARRL");
        assert_eq!(p.at_bbs, "AMPR");
        assert_eq!(p.bid, "99_W1AW");
        assert_eq!(p.size, 500);
        assert_eq!(p.compressed_size, 0);
    }

    #[test]
    fn parse_traffic_proposal() {
        let p = parse_proposal_line("FB T N0ARY K6BP NOCAL 7777_N0ARY 256 128").unwrap();
        assert_eq!(p.msg_type, message::Type::Traffic);
    }

    #[test]
    fn encode_decode_roundtrip() {
        let original = Proposal {
            format: ProposalFormat::Binary,
            msg_type: message::Type::Personal,
            from: "F6FBB".into(),
            to: "N7LEM".into(),
            at_bbs: "NOAM".into(),
            bid: "12345_F6FBB".into(),
            size: 1234,
            compressed_size: 0,
        };
        let line = encode_proposal_line(&original);
        let parsed = parse_proposal_line(&line).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn too_few_fields_error() {
        let err = parse_proposal_line("FB P F6FBB N7LEM NOAM").unwrap_err();
        match err {
            ProposalError::MissingField(_) => {}
            other => panic!("expected MissingField, got {:?}", other),
        }
    }

    #[test]
    fn invalid_format_error() {
        let err = parse_proposal_line("FD P F6FBB N7LEM NOAM BID 100 0").unwrap_err();
        match err {
            ProposalError::InvalidFormat(s) => assert_eq!(s, "FD"),
            other => panic!("expected InvalidFormat, got {:?}", other),
        }
    }

    #[test]
    fn invalid_type_error() {
        let err = parse_proposal_line("FB X F6FBB N7LEM NOAM BID 100 0").unwrap_err();
        match err {
            ProposalError::InvalidType('X') => {}
            other => panic!("expected InvalidType('X'), got {:?}", other),
        }
    }

    #[test]
    fn parse_fs_accept_reject() {
        let ds = parse_fs_line("FS ++-").unwrap();
        assert_eq!(ds, vec![Disposition::Accept, Disposition::Accept, Disposition::Reject]);
    }

    #[test]
    fn parse_fs_all_basic_types() {
        let ds = parse_fs_line("FS +-=!").unwrap();
        assert_eq!(
            ds,
            vec![
                Disposition::Accept,
                Disposition::Reject,
                Disposition::Defer,
                Disposition::Restart(0),
            ]
        );
    }

    #[test]
    fn parse_fs_extended_accept_codes() {
        // Y and H are accept codes
        let ds = parse_fs_line("FS YH+").unwrap();
        assert_eq!(ds, vec![Disposition::Accept, Disposition::Accept, Disposition::Accept]);
    }

    #[test]
    fn parse_fs_extended_reject_codes() {
        // N, R, E are reject codes
        let ds = parse_fs_line("FS NRE-").unwrap();
        assert_eq!(
            ds,
            vec![
                Disposition::Reject,
                Disposition::Reject,
                Disposition::Reject,
                Disposition::Reject,
            ]
        );
    }

    #[test]
    fn parse_fs_defer_l_code() {
        // L is a defer code
        let ds = parse_fs_line("FS =L").unwrap();
        assert_eq!(ds, vec![Disposition::Defer, Disposition::Defer]);
    }

    #[test]
    fn parse_fs_restart_with_offset() {
        // ! followed by digits is restart with offset
        let ds = parse_fs_line("FS +!1234-").unwrap();
        assert_eq!(ds, vec![Disposition::Accept, Disposition::Restart(1234), Disposition::Reject,]);
    }

    #[test]
    fn parse_fs_restart_a_with_offset() {
        // A followed by digits is restart with offset
        let ds = parse_fs_line("FS A5678+").unwrap();
        assert_eq!(ds, vec![Disposition::Restart(5678), Disposition::Accept,]);
    }

    #[test]
    fn parse_fs_restart_no_offset() {
        // ! without digits means restart from 0
        let ds = parse_fs_line("FS !+").unwrap();
        assert_eq!(ds, vec![Disposition::Restart(0), Disposition::Accept,]);
    }

    #[test]
    fn parse_fs_not_fs_line() {
        assert!(parse_fs_line("FB P F6FBB N7LEM NOAM BID 100 0").is_none());
    }

    #[test]
    fn encode_fs_roundtrip() {
        let dispositions = vec![Disposition::Accept, Disposition::Defer, Disposition::Reject];
        let line = encode_fs_line(&dispositions);
        assert_eq!(line, "FS +=-");
        let parsed = parse_fs_line(&line).unwrap();
        assert_eq!(parsed, dispositions);
    }

    #[test]
    fn encode_fs_with_restart() {
        let dispositions =
            vec![Disposition::Accept, Disposition::Restart(1234), Disposition::Reject];
        let line = encode_fs_line(&dispositions);
        assert_eq!(line, "FS +!1234-");
        let parsed = parse_fs_line(&line).unwrap();
        assert_eq!(parsed, dispositions);
    }

    #[test]
    fn parse_fs_case_insensitive() {
        // Lower-case variants should work
        let ds = parse_fs_line("FS ynrel").unwrap();
        assert_eq!(
            ds,
            vec![
                Disposition::Accept,
                Disposition::Reject,
                Disposition::Reject,
                Disposition::Reject,
                Disposition::Defer,
            ]
        );
    }

    #[test]
    #[ignore]
    fn the_trailer_is_the_negated_sum_of_the_lines_with_their_cr() {
        let mut sum = Checksum::default();
        sum.add_line("FB P F6FBB NOAM N7LEM BID1 100");
        sum.add_line("FA B W1AW AMPR ARRL BID2 200");
        assert_eq!(sum.trailer(), "F> 4C");

        let mut one = Checksum::default();
        one.add_line("FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4");
        assert_eq!(one.trailer(), "F> 59");
    }

    #[test]
    #[ignore]
    fn an_empty_batch_has_the_trailer_00() {
        assert_eq!(Checksum::default().trailer(), "F> 00");
    }

    #[test]
    #[ignore]
    fn the_partners_trailer_must_cancel_the_sum() {
        let mut sum = Checksum::default();
        sum.add_line("FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4");

        assert_eq!(sum.verify("F> 59"), Ok(()));
        assert_eq!(sum.verify("F>"), Ok(()), "a bare prompt is not checked");
        assert_eq!(
            sum.verify("F> 00"),
            Err(ProposalError::ChecksumMismatch { sum: 0xA7, trailer: 0x00 })
        );
        assert_eq!(sum.verify("F> zz"), Err(ProposalError::BadChecksum("zz".into())));
    }

    #[test]
    fn checksum_single_line() {
        let lines = vec!["FB P F6FBB N7LEM NOAM 12345_F6FBB 1234 567".to_string()];
        let cksum = compute_checksum(&lines);
        // Verify it's the XOR-inverted byte sum.
        let expected: u8 = lines[0].bytes().fold(0u8, |a, b| a.wrapping_add(b)) ^ 0xFF;
        assert_eq!(cksum, expected);
    }

    #[test]
    fn checksum_multiple_lines() {
        let lines = vec![
            "FB P F6FBB N7LEM NOAM BID1 100 50".to_string(),
            "FA B W1AW ARRL AMPR BID2 200 0".to_string(),
        ];
        let cksum = compute_checksum(&lines);
        let expected: u8 =
            lines.iter().flat_map(|l| l.bytes()).fold(0u8, |a, b| a.wrapping_add(b)) ^ 0xFF;
        assert_eq!(cksum, expected);
    }

    #[test]
    fn encode_proposals_batch() {
        let proposals = vec![
            Proposal {
                format: ProposalFormat::Binary,
                msg_type: message::Type::Personal,
                from: "F6FBB".into(),
                to: "N7LEM".into(),
                at_bbs: "NOAM".into(),
                bid: "BID1".into(),
                size: 100,
                compressed_size: 50,
            },
            Proposal {
                format: ProposalFormat::Ascii,
                msg_type: message::Type::Bulletin,
                from: "W1AW".into(),
                to: "ARRL".into(),
                at_bbs: "AMPR".into(),
                bid: "BID2".into(),
                size: 200,
                compressed_size: 0,
            },
        ];
        let (lines, cksum_line) = encode_proposals(&proposals);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "FB P F6FBB NOAM N7LEM BID1 100");
        assert_eq!(lines[1], "FA B W1AW AMPR ARRL BID2 200");
        assert!(cksum_line.starts_with("F> "));
        assert_eq!(cksum_line.len(), 5); // "F> XX"

        // Verify checksum value.
        let cksum = compute_checksum(&lines);
        assert_eq!(cksum_line, format!("F> {:02X}", cksum));
    }

    #[test]
    fn encode_proposals_empty_batch() {
        let (lines, cksum_line) = encode_proposals(&[]);
        assert!(lines.is_empty());
        // Empty checksum: 0 ^ 0xFF = 0xFF.
        assert_eq!(cksum_line, "F> FF");
    }

    // --- FC (B2/encapsulated) proposal tests ---

    #[test]
    fn parse_fc_proposal() {
        let p = parse_proposal_line("FC EM 12345_N7LEM 5000 1234 0").unwrap();
        assert_eq!(p.format, ProposalFormat::Encapsulated);
        assert_eq!(p.bid, "12345_N7LEM");
        assert_eq!(p.size, 5000);
        assert_eq!(p.compressed_size, 1234);
        // FC proposals have placeholder from/to/at_bbs
        assert!(p.from.is_empty());
        assert!(p.to.is_empty());
        assert!(p.at_bbs.is_empty());
    }

    #[test]
    fn encode_fc_proposal_format() {
        let line = encode_fc_proposal("BID_W1AW", 2000, 800);
        assert_eq!(line, "FC EM BID_W1AW 2000 800 0");
    }

    #[test]
    fn fc_encode_decode_roundtrip() {
        let original = Proposal {
            format: ProposalFormat::Encapsulated,
            msg_type: message::Type::Personal,
            from: String::new(),
            to: String::new(),
            at_bbs: String::new(),
            bid: "TESTBID_123".into(),
            size: 4096,
            compressed_size: 1500,
        };
        let line = encode_proposal_line(&original);
        assert_eq!(line, "FC EM TESTBID_123 4096 1500 0");
        let parsed = parse_proposal_line(&line).unwrap();
        assert_eq!(parsed.format, ProposalFormat::Encapsulated);
        assert_eq!(parsed.bid, "TESTBID_123");
        assert_eq!(parsed.size, 4096);
        assert_eq!(parsed.compressed_size, 1500);
    }

    #[test]
    fn fc_missing_em_keyword() {
        let err = parse_proposal_line("FC XX BID 100 50 0").unwrap_err();
        match err {
            ProposalError::MissingField(s) => assert!(s.contains("EM")),
            other => panic!("expected MissingField about EM, got {:?}", other),
        }
    }

    #[test]
    fn fc_too_few_fields() {
        let err = parse_proposal_line("FC EM BID 100").unwrap_err();
        match err {
            ProposalError::MissingField(s) => assert!(s.contains("6 fields")),
            other => panic!("expected MissingField, got {:?}", other),
        }
    }

    #[test]
    fn mixed_fa_fb_fc_batch_checksum() {
        let proposals = vec![
            Proposal {
                format: ProposalFormat::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: "VK2DOT".into(),
                at_bbs: "OCEANA".into(),
                bid: "BID1".into(),
                size: 100,
                compressed_size: 50,
            },
            Proposal {
                format: ProposalFormat::Encapsulated,
                msg_type: message::Type::Personal,
                from: String::new(),
                to: String::new(),
                at_bbs: String::new(),
                bid: "BID2".into(),
                size: 2000,
                compressed_size: 800,
            },
            Proposal {
                format: ProposalFormat::Ascii,
                msg_type: message::Type::Bulletin,
                from: "W1AW".into(),
                to: "ARRL".into(),
                at_bbs: "USA".into(),
                bid: "BID3".into(),
                size: 300,
                compressed_size: 0,
            },
        ];
        let (lines, cksum_line) = encode_proposals(&proposals);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("FB "));
        assert!(lines[1].starts_with("FC EM "));
        assert!(lines[2].starts_with("FA "));
        // Verify checksum covers all lines
        let cksum = compute_checksum(&lines);
        assert_eq!(cksum_line, format!("F> {:02X}", cksum));
    }

    #[test]
    fn fc_proposal_format_as_str() {
        assert_eq!(ProposalFormat::Encapsulated.as_str(), "FC");
    }
}
