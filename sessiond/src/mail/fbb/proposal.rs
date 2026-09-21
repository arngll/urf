// SPDX-License-Identifier: MIT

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
//! After all proposals, the sender emits a checksum line `F> XX` where `XX`
//! is the negated byte sum of the proposal lines, each with its CR
//! ([`Checksum`]).

use crate::types::message;

/// A single FBB forwarding proposal: a message named by its header
/// (`FA` or `FB`), or a B2 encapsulated message named by its BID and
/// sizes (`FC`), whose header travels inside the container.
#[derive(Debug, Clone, PartialEq)]
pub enum Proposal {
    Message(Message),
    Encapsulated { bid: String, size: usize, compressed_size: usize },
}

impl Proposal {
    pub fn bid(&self) -> &str {
        match self {
            Self::Message(message) => &message.bid,
            Self::Encapsulated { bid, .. } => bid,
        }
    }

    pub fn size(&self) -> usize {
        match self {
            Self::Message(message) => message.size,
            Self::Encapsulated { size, .. } => *size,
        }
    }
}

/// An `FA` or `FB` proposal.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub format: Kind,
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
}

/// The proposal format type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `FA` — ASCII (uncompressed) transfer.
    Ascii,
    /// `FB` — binary (compressed) transfer.
    Binary,
}

impl Kind {
    /// Return the two-character wire representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Ascii => "FA",
            Kind::Binary => "FB",
        }
    }
}

/// Per-message disposition in an `FS` response.
///
/// The FBB protocol and its extensions (Winlink, RMS Express, etc.) use
/// several single-character codes in the `FS` response line. The full set
/// recognized by C LinBPQ's `ProcessFBBLine()` is:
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
        self.0 = line.bytes().chain(*b"\r").fold(self.0, u8::wrapping_add);
    }

    /// The `F> XX` line that ends the batch.
    pub fn trailer(&self) -> String {
        format!("F> {:02X}", 0u8.wrapping_sub(self.0))
    }

    /// Check the partner's `F>` line.  A bare `F>` is not checked.
    pub fn verify(&self, trailer: &str) -> Result<(), ProposalError> {
        let value = trailer.trim().strip_prefix("F>").unwrap_or(trailer).trim();
        if value.is_empty() {
            return Ok(());
        }
        let trailer =
            u8::from_str_radix(value, 16).map_err(|_| ProposalError::BadChecksum(value.into()))?;
        if self.0.wrapping_add(trailer) == 0 {
            Ok(())
        } else {
            Err(ProposalError::ChecksumMismatch { sum: self.0, trailer })
        }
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
        "FA" => Kind::Ascii,
        "FB" => Kind::Binary,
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
    if let Some(field) = parts.get(7) {
        field
            .parse::<usize>()
            .map_err(|_| ProposalError::MissingField("compressed_size (not a number)".into()))?;
    }

    Ok(Proposal::Message(Message {
        format,
        msg_type,
        from: parts[2].to_string(),
        at_bbs: parts[3].to_string(),
        to: parts[4].to_string(),
        bid: parts[5].to_string(),
        size,
    }))
}

/// Parse an FC (B2/encapsulated) proposal line.
///
/// Format: `FC EM <bid> <uncompressed_size> <compressed_size> 0`
///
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

    Ok(Proposal::Encapsulated { bid, size, compressed_size })
}

/// Encode a [`Proposal`] into its wire-format line.
///
/// FA/FB: `FB P F6FBB N7LEM NOAM 12345_F6FBB 1234 567`
/// FC:    `FC EM 12345_F6FBB 1234 567 0`
pub fn encode_proposal_line(p: &Proposal) -> String {
    match p {
        Proposal::Encapsulated { bid, size, compressed_size } => {
            encode_fc_proposal(bid, *size, *compressed_size)
        }
        Proposal::Message(m) => format!(
            "{} {} {} {} {} {} {}",
            m.format.as_str(),
            m.msg_type.as_char(),
            m.from,
            m.at_bbs,
            m.to,
            m.bid,
            m.size,
        ),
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

/// Encode a batch of proposals into wire-format lines plus a checksum trailer.
///
/// Returns `(lines, checksum_line)` where `lines` contains one string per
/// proposal and `checksum_line` is the `F> XX` checksum line.
pub fn encode_proposals(proposals: &[Proposal]) -> (Vec<String>, String) {
    let lines: Vec<String> = proposals.iter().map(encode_proposal_line).collect();
    let mut sum = Checksum::default();
    for line in &lines {
        sum.add_line(line);
    }
    (lines, sum.trailer())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(
        format: Kind,
        msg_type: message::Type,
        from: &str,
        at_bbs: &str,
        to: &str,
        bid: &str,
        size: usize,
    ) -> Proposal {
        Proposal::Message(Message {
            format,
            msg_type,
            from: from.into(),
            to: to.into(),
            at_bbs: at_bbs.into(),
            bid: bid.into(),
            size,
        })
    }

    #[test]
    fn a_proposal_is_the_line_linbpq_writes() {
        // FBBRoutines.c:1026 -- "%s %c %s %s %s %s %d\r" over
        // FA/FB, type, From, ATBBS, To, BID, Size.
        let p = named(
            Kind::Binary,
            message::Type::Personal,
            "N7LEM",
            "VK2DOT-4",
            "VK2DOT",
            "1_N7LEM",
            62,
        );
        assert_eq!(encode_proposal_line(&p), "FB P N7LEM VK2DOT-4 VK2DOT 1_N7LEM 62");
        assert_eq!(parse_proposal_line(&encode_proposal_line(&p)).unwrap(), p);
        assert_eq!(Kind::Ascii.as_str(), "FA");
    }

    #[test]
    fn a_proposal_line_reads_as_the_message_it_names() {
        assert_eq!(
            parse_proposal_line("FB P F6FBB NOAM N7LEM 12345_F6FBB 1234 567").unwrap(),
            named(
                Kind::Binary,
                message::Type::Personal,
                "F6FBB",
                "NOAM",
                "N7LEM",
                "12345_F6FBB",
                1234
            ),
            "a compressed size, which we used to write and a peer may append, is read past"
        );
        assert_eq!(
            parse_proposal_line("FA B W1AW AMPR ARRL 99_W1AW 500 0").unwrap(),
            named(Kind::Ascii, message::Type::Bulletin, "W1AW", "AMPR", "ARRL", "99_W1AW", 500)
        );
        assert_eq!(
            parse_proposal_line("FB T N0ARY K6BP NOCAL 7777_N0ARY 256 128").unwrap(),
            named(
                Kind::Binary,
                message::Type::Traffic,
                "N0ARY",
                "K6BP",
                "NOCAL",
                "7777_N0ARY",
                256
            )
        );
    }

    #[test]
    fn an_fc_proposal_names_only_its_bid_and_sizes() {
        let p =
            Proposal::Encapsulated { bid: "12345_N7LEM".into(), size: 5000, compressed_size: 1234 };
        assert_eq!(encode_proposal_line(&p), "FC EM 12345_N7LEM 5000 1234 0");
        assert_eq!(parse_proposal_line("FC EM 12345_N7LEM 5000 1234 0").unwrap(), p);
        assert_eq!((p.bid(), p.size()), ("12345_N7LEM", 5000));
        assert_eq!(encode_fc_proposal("BID_W1AW", 2000, 800), "FC EM BID_W1AW 2000 800 0");
    }

    #[test]
    fn a_batch_is_its_lines_and_their_checksum() {
        let proposals = vec![
            named(Kind::Binary, message::Type::Personal, "F6FBB", "NOAM", "N7LEM", "BID1", 100),
            Proposal::Encapsulated { bid: "BID2".into(), size: 2000, compressed_size: 800 },
            named(Kind::Ascii, message::Type::Bulletin, "W1AW", "AMPR", "ARRL", "BID3", 200),
        ];
        let (lines, trailer) = encode_proposals(&proposals);
        assert_eq!(
            lines,
            [
                "FB P F6FBB NOAM N7LEM BID1 100",
                "FC EM BID2 2000 800 0",
                "FA B W1AW AMPR ARRL BID3 200"
            ]
        );
        let mut sum = Checksum::default();
        for line in &lines {
            sum.add_line(line);
        }
        assert_eq!(trailer, sum.trailer());
        assert_eq!(sum.verify(&trailer), Ok(()));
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
    fn an_empty_batch_has_the_trailer_00() {
        assert_eq!(Checksum::default().trailer(), "F> 00");
    }

    #[test]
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
    fn encode_proposals_empty_batch() {
        let (lines, cksum_line) = encode_proposals(&[]);
        assert!(lines.is_empty());
        assert_eq!(cksum_line, "F> 00");
    }

    // --- FC (B2/encapsulated) proposal tests ---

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
}
