// SPDX-License-Identifier: ISC

//! FA/FB proposal line codec and FS disposition response handling.
//!
//! During an FBB forwarding session, the sending station proposes messages via
//! `FA` (ASCII) or `FB` (binary/compressed) lines. Each proposal has seven
//! space-separated fields, and a partner may append an eighth, the compressed
//! size:
//!
//! ```text
//! FB P F6FBB NOAM N7LEM 12345_F6FBB 1234 567
//! ```
//!
//! Fields: `format msg_type from at_bbs to bid size [compressed_size]`
//!
//! The receiving station responds with an `FS` line containing one disposition
//! character per proposal: `+` (accept), `-` (reject), `=` (defer/already have),
//! or `!` (accept, restarting at a byte offset). [`Disposition`] lists the
//! other characters that are recognized.
//!
//! After all proposals, the sender emits a checksum line `F> XX` where `XX`
//! is the negated byte sum of the proposal lines, each with its CR
//! ([`Checksum`]).

use bstr::{BStr, BString, ByteSlice};
use urf_mail::message;
use urf_mail::message::Bid;
use urf_mail::octets;
use winnow::ascii::{Caseless, digit0, multispace0};
use winnow::combinator::{alt, opt, preceded, repeat, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{one_of, take_while};

/// A single FBB forwarding proposal: a message named by its header
/// (`FA` or `FB`), or a B2 encapsulated message named by its BID and
/// sizes (`FC`), whose header travels inside the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposal {
    Message(Message),
    Encapsulated { bid: Bid, size: usize, compressed_size: usize },
}

impl Proposal {
    pub fn bid(&self) -> &Bid {
        match self {
            Self::Message(message) => &message.header.bid,
            Self::Encapsulated { bid, .. } => bid,
        }
    }

    pub(crate) fn size(&self) -> usize {
        match self {
            Self::Message(message) => message.size,
            Self::Encapsulated { size, compressed_size, .. } => *size.max(compressed_size),
        }
    }
}

/// An `FA` or `FB` proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub format: Kind,
    pub header: Header,
    /// Uncompressed message body size in bytes.
    pub size: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Header {
    /// Message type: Personal, Bulletin, or Traffic.
    pub msg_type: message::Type,
    pub from: message::Originator,
    /// Destination callsign or bulletin category.
    #[serde(with = "message::word")]
    pub to: message::Recipient,
    /// Destination BBS hierarchical address (e.g. `NOAM`).
    #[serde(rename = "at", with = "message::blank_or")]
    pub at_bbs: Option<message::At>,
    /// Bulletin ID for duplicate detection.
    #[serde(with = "a_character_an_octet")]
    pub bid: Bid,
}

mod a_character_an_octet {
    use super::Bid;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bid: &Bid, serializer: S) -> Result<S::Ok, S::Error> {
        let text: String = bid.iter().copied().map(char::from).collect();
        serializer.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Bid, D::Error> {
        let text = String::deserialize(deserializer)?;
        let octets: Option<Vec<u8>> = text.chars().map(|c| u8::try_from(c).ok()).collect();
        octets
            .and_then(Bid::new)
            .ok_or_else(|| de::Error::custom(format_args!("{text:?} is not a BID")))
    }
}

impl Header {
    pub fn dst(&self) -> message::Destination {
        message::Destination::Station { to: self.to.clone(), at: self.at_bbs.clone() }
    }

    pub fn delivery(&self, subject: message::Subject, body: bytes::Bytes) -> urf_mail::Delivery {
        urf_mail::Delivery {
            msg_type: self.msg_type,
            from: self.from.clone(),
            dst: self.dst(),
            bid: Some(self.bid.clone()),
            subject,
            body,
            attachments: Vec::new(),
        }
    }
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
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ascii => "FA",
            Self::Binary => "FB",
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
    pub(crate) fn to_wire(&self) -> String {
        match self {
            Self::Accept => "+".to_string(),
            Self::Reject => "-".to_string(),
            Self::Defer => "=".to_string(),
            Self::Restart(offset) => format!("!{offset}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Proposal,
    Trailer,
    Answers,
    Finished,
    Quit,
}

impl Command {
    pub(crate) fn of(line: &[u8]) -> Option<Self> {
        let (code, rest) = line.split_at_checked(2)?;
        let is_whole_word = rest.first().is_none_or(u8::is_ascii_whitespace);
        match code.to_ascii_uppercase().as_slice() {
            b"F>" => Some(Self::Trailer),
            b"FS" => Some(Self::Answers),
            b"FA" | b"FB" | b"FC" if is_whole_word => Some(Self::Proposal),
            b"FF" if is_whole_word => Some(Self::Finished),
            b"FQ" if is_whole_word => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Errors that can occur while parsing a proposal line.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProposalError {
    /// The format prefix is not `FA`, `FB` or `FC`.
    #[error("invalid proposal format: {0:?}")]
    InvalidFormat(BString),
    /// A required field is missing or cannot be parsed.
    #[error("missing field: {0}")]
    MissingField(String),
    /// The `F>` trailer does not cancel the sum of the proposal lines.
    #[error("proposal checksum mismatch: lines sum to {sum:02X}, trailer {trailer:02X}")]
    ChecksumMismatch { sum: u8, trailer: u8 },
    /// The `F>` trailer is not a hex byte.
    #[error("unreadable proposal checksum: {0:?}")]
    BadChecksum(BString),
    #[error("cannot read the answers in {0:?}")]
    Answers(BString),
    #[error(transparent)]
    Name(#[from] NotAName),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a name")]
pub struct NotAName(pub BString);

/// The running sum over a proposal batch, as LinBPQ keeps it: every
/// byte of every proposal line including its CR.  The batch ends with
/// `F> XX`, the negation of the sum, so that adding the trailer to the
/// sum gives zero (FBBRoutines.c:1037-1049, 795-820).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Checksum(u8);

impl Checksum {
    /// Add one proposal line, as written on the wire without its CR.
    pub fn add_line(&mut self, line: &[u8]) {
        self.0 = line.iter().copied().chain(*b"\r").fold(self.0, u8::wrapping_add);
    }

    /// The `F> XX` line that ends the batch.
    pub(crate) fn trailer(self) -> String {
        format!("F> {:02X}", 0u8.wrapping_sub(self.0))
    }

    /// Check the partner's `F>` line.  A bare `F>` is not checked.
    pub fn verify(self, trailer: impl AsRef<[u8]>) -> Result<(), ProposalError> {
        let trailer = trailer.as_ref();
        let value = trailer.trim_ascii().strip_prefix(b"F>").unwrap_or(trailer).trim_ascii();
        if value.is_empty() {
            return Ok(());
        }
        let trailer = value
            .to_str()
            .ok()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok())
            .ok_or_else(|| ProposalError::BadChecksum(value.into()))?;
        if self.0.wrapping_add(trailer) == 0 {
            Ok(())
        } else {
            Err(ProposalError::ChecksumMismatch { sum: self.0, trailer })
        }
    }
}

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
/// prefix, a name or a message type that is not one, or unparseable size fields.
pub fn parse_proposal_line(line: impl AsRef<[u8]>) -> Result<Proposal, ProposalError> {
    let mut input = line.as_ref().trim_ascii_start();
    let prefix =
        take_while::<_, &[u8], ContextError>(0.., |octet: u8| !octet.is_ascii_whitespace())
            .parse_next(&mut input)
            .unwrap_or_default();
    match prefix.to_ascii_uppercase().as_slice() {
        b"FA" => message_proposal(Kind::Ascii, &mut input),
        b"FB" => message_proposal(Kind::Binary, &mut input),
        b"FC" => encapsulated_proposal(&mut input),
        _ => Err(ProposalError::InvalidFormat(prefix.into())),
    }
}

fn field<'a>(input: &mut &'a [u8]) -> ModalResult<&'a [u8]> {
    preceded(
        take_while(1.., |octet: u8| octet.is_ascii_whitespace()),
        take_while(1.., |octet: u8| !octet.is_ascii_whitespace()),
    )
    .parse_next(input)
}

fn size(text: &[u8], what: &str) -> Result<usize, ProposalError> {
    octets::parse(text).ok_or_else(|| ProposalError::MissingField(format!("{what} (not a number)")))
}

fn name<T>(text: &[u8], read: Option<T>) -> Result<T, NotAName> {
    read.ok_or_else(|| NotAName(text.into()))
}

fn message_proposal(format: Kind, input: &mut &[u8]) -> Result<Proposal, ProposalError> {
    let (ty, from, at_bbs, to, bid, size_text) = (field, field, field, field, field, field)
        .parse_next(input)
        .map_err(|_| ProposalError::MissingField("expected 7 fields".into()))?;
    let size = size(size_text, "size")?;
    if let Some(compressed) = opt(field).parse_next(input).unwrap_or(None) {
        self::size(compressed, "compressed_size")?;
    }
    let header = Header {
        msg_type: name(ty, ty.chars().next().and_then(message::Type::from_char))?,
        from: name(from, message::Originator::parse(from).ok())?,
        to: name(to, message::Recipient::new(to))?,
        at_bbs: Some(name(at_bbs, message::At::new(at_bbs))?),
        bid: name(bid, Bid::new(bid))?,
    };
    Ok(Proposal::Message(Message { format, header, size }))
}

fn encapsulated_proposal(input: &mut &[u8]) -> Result<Proposal, ProposalError> {
    let (em, bid, size_text, compressed_text, _zero) = (field, field, field, field, field)
        .parse_next(input)
        .map_err(|_| ProposalError::MissingField("FC proposal: expected 6 fields".into()))?;
    if em != b"EM" {
        return Err(ProposalError::MissingField(format!(
            "FC proposal: expected \"EM\" in field 2, got {:?}",
            BStr::new(em)
        )));
    }
    let size = size(size_text, "uncompressed_size")?;
    let compressed_size = self::size(compressed_text, "compressed_size")?;
    let bid = name(bid, Bid::new(bid))?;
    Ok(Proposal::Encapsulated { bid, size, compressed_size })
}

/// Encode a [`Proposal`] into its wire-format line.
///
/// FA/FB: `FB P F6FBB NOAM N7LEM 12345_F6FBB 1234`
/// FC:    `FC EM 12345_F6FBB 1234 567 0`
pub fn encode_proposal_line(p: &Proposal) -> BString {
    match p {
        Proposal::Encapsulated { bid, size, compressed_size } => {
            encode_fc_proposal(bid, *size, *compressed_size)
        }
        Proposal::Message(Message { format, header, size }) => {
            let kind = format!("{} {}", format.as_str(), header.msg_type);
            let size = size.to_string();
            let fields: [&[u8]; 6] = [
                kind.as_bytes(),
                proposed_from(&header.from),
                header.at_bbs.as_deref().unwrap_or_default(),
                &header.to,
                &header.bid,
                size.as_bytes(),
            ];
            fields.join(&b' ').into()
        }
    }
}

pub(crate) fn proposed_from(from: &message::Originator) -> &[u8] {
    match from {
        message::Originator::Station(sender) => sender,
        message::Originator::Email(_) => b"SMTP:",
    }
}

/// Encode an FC (B2/encapsulated) proposal line.
///
/// Returns: `FC EM <bid> <uncompressed_size> <compressed_size> 0`
pub(crate) fn encode_fc_proposal(bid: &[u8], uncompressed: usize, compressed: usize) -> BString {
    [b"FC EM ", bid, format!(" {uncompressed} {compressed} 0").as_bytes()].concat().into()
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
pub fn parse_fs_line(line: impl AsRef<[u8]>) -> Option<Vec<Disposition>> {
    fs_line.parse(line.as_ref().trim_ascii()).ok()
}

fn fs_line(input: &mut &[u8]) -> ModalResult<Vec<Disposition>> {
    preceded((Caseless("FS"), multispace0), repeat(0.., terminated(disposition, multispace0)))
        .parse_next(input)
}

fn disposition(input: &mut &[u8]) -> ModalResult<Disposition> {
    alt((
        one_of(['+', 'Y', 'y', 'H', 'h']).value(Disposition::Accept),
        one_of(['-', 'N', 'n', 'R', 'r', 'E', 'e']).value(Disposition::Reject),
        one_of(['=', 'L', 'l']).value(Disposition::Defer),
        preceded(one_of(['!', 'A', 'a']), digit0)
            .map(|digits: &[u8]| Disposition::Restart(octets::parse(digits).unwrap_or(0))),
    ))
    .parse_next(input)
}

/// Encode a list of dispositions into an `FS` response line.
///
/// Returns a string like `FS ++-` or `FS +!1234-`.
pub(crate) fn encode_fs_line(dispositions: &[Disposition]) -> String {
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
pub fn encode_proposals(proposals: &[Proposal]) -> (Vec<BString>, BString) {
    let lines: Vec<BString> = proposals.iter().map(encode_proposal_line).collect();
    let mut sum = Checksum::default();
    for line in &lines {
        sum.add_line(line);
    }
    (lines, sum.trailer().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf_mail::message::testing::{originator, recipient};

    fn not_a_name(text: &str) -> Result<Proposal, ProposalError> {
        Err(NotAName(text.into()).into())
    }

    #[test]
    fn a_proposal_with_a_name_that_is_not_one_names_it() {
        assert_eq!(
            parse_proposal_line("FB P N7\u{1b}LEM NOAM VK2DOT 1_N7LEM 4"),
            not_a_name("N7\u{1b}LEM")
        );
        assert_eq!(
            parse_proposal_line("FB P N7LEM NOAM VK2\0DOT 1_N7LEM 4"),
            not_a_name("VK2\0DOT")
        );
        assert_eq!(
            parse_proposal_line("FB P N7LEM NOAM VK2DOT 1234567_N7LEM 4"),
            not_a_name("1234567_N7LEM")
        );
        assert_eq!(
            parse_proposal_line("FB P N7LEM W1\u{1b}AW VK2DOT 1_N7LEM 4"),
            not_a_name("W1\u{1b}AW")
        );
        assert_eq!(
            parse_proposal_line("FB P N7LEM NOAM VK2DOT 1_\u{7}N7LEM 4"),
            not_a_name("1_\u{7}N7LEM")
        );
        assert_eq!(
            parse_proposal_line("FC EM 1234567_N7LEM 5000 1234 0"),
            not_a_name("1234567_N7LEM")
        );
        assert_eq!(parse_proposal_line("FB X N7LEM NOAM VK2DOT 1_N7LEM 4"), not_a_name("X"));
        assert_eq!(NotAName("N7\u{1b}LEM".into()).to_string(), r#""N7\x1bLEM" is not a name"#);
    }

    #[test]
    fn a_proposals_names_are_the_octets_that_the_partner_wrote() {
        let line = b"FB B M\xDCLLER M\xDCNCHEN J\xD6RG 1_M\xDCLLER 4";
        let proposal = Proposal::Message(Message {
            format: Kind::Binary,
            header: Header {
                msg_type: message::Type::Bulletin,
                from: originator(b"M\xDCLLER"),
                to: recipient(b"J\xD6RG"),
                at_bbs: message::At::new(b"M\xDCNCHEN"),
                bid: Bid::new(b"1_M\xDCLLER").unwrap(),
            },
            size: 4,
        });
        assert_eq!(parse_proposal_line(line).as_ref(), Ok(&proposal));
        assert_eq!(encode_proposal_line(&proposal), line);
        let encapsulated = b"FC EM 1_M\xDCLLER 5000 1234 0";
        let read = parse_proposal_line(encapsulated).unwrap();
        assert_eq!(read.bid().as_bstr(), b"1_M\xDCLLER");
        assert_eq!(encode_proposal_line(&read), encapsulated);
    }

    #[test]
    fn u_fffd_is_three_octets_like_any_others() {
        let proposal = parse_proposal_line("FB P N7\u{fffd}LEM NOAM VK2DOT 1_N7LEM 4").unwrap();
        let Proposal::Message(Message { header, .. }) = proposal else { panic!("{proposal:?}") };
        assert_eq!(header.from.to_bstring(), b"N7\xEF\xBF\xBDLEM");
    }

    #[test]
    fn a_line_of_the_wrong_shape_is_malformed_whatever_its_names_are() {
        assert_eq!(
            parse_proposal_line("FB P N7\u{1b}LEM NOAM VK2DOT 1_N7LEM four"),
            Err(ProposalError::MissingField("size (not a number)".into()))
        );
        assert_eq!(
            parse_proposal_line("FB P N7\u{1b}LEM NOAM VK2DOT 1_N7LEM 4 two"),
            Err(ProposalError::MissingField("compressed_size (not a number)".into()))
        );
        assert_eq!(
            parse_proposal_line("FB X N7LEM NOAM VK2DOT 1_N7LEM four"),
            Err(ProposalError::MissingField("size (not a number)".into()))
        );
        assert_eq!(
            parse_proposal_line("FC EM 1234567_N7LEM 5000 lots 0"),
            Err(ProposalError::MissingField("compressed_size (not a number)".into()))
        );
    }

    #[test]
    fn a_space_in_a_senders_name_moves_the_fields_and_the_proposal_is_refused() {
        assert_eq!(
            parse_proposal_line("FB P N7 LEM NOAM VK2DOT 1_N7LEM 4"),
            Err(ProposalError::MissingField("size (not a number)".into()))
        );
    }

    #[test]
    fn a_proposed_message_is_delivered_from_its_sender_to_its_address_under_its_bid() {
        let Ok(Proposal::Message(proposed)) =
            parse_proposal_line("FB P N7LEM NOAM VK2DOT 12345_N7LEM 4")
        else {
            panic!("an FB proposal")
        };
        assert_eq!(
            proposed.header.delivery("Hi".into(), bytes::Bytes::from_static(b"body")),
            urf_mail::Delivery {
                msg_type: message::Type::Personal,
                from: originator("N7LEM"),
                dst: urf_mail::message::testing::station("VK2DOT", "NOAM"),
                bid: message::Bid::new("12345_N7LEM"),
                subject: "Hi".into(),
                body: bytes::Bytes::from_static(b"body"),
                attachments: Vec::new(),
            }
        );
    }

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
            header: crate::fbb::proposal::Header {
                msg_type,
                from: originator(from),
                to: recipient(to),
                at_bbs: urf_mail::message::At::new(at_bbs),
                bid: urf_mail::message::Bid::new(bid).unwrap(),
            },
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
        assert_eq!(parse_proposal_line(encode_proposal_line(&p)).unwrap(), p);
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
        let p = Proposal::Encapsulated {
            bid: urf_mail::message::Bid::new("12345_N7LEM").unwrap(),
            size: 5000,
            compressed_size: 1234,
        };
        assert_eq!(encode_proposal_line(&p), "FC EM 12345_N7LEM 5000 1234 0");
        assert_eq!(parse_proposal_line("FC EM 12345_N7LEM 5000 1234 0").unwrap(), p);
        assert_eq!(p.bid().as_bstr(), "12345_N7LEM");
        assert_eq!(encode_fc_proposal(b"BID_W1AW", 2000, 800), "FC EM BID_W1AW 2000 800 0");
    }

    #[test]
    fn a_batch_is_its_lines_and_their_checksum() {
        let proposals = vec![
            named(Kind::Binary, message::Type::Personal, "F6FBB", "NOAM", "N7LEM", "BID1", 100),
            Proposal::Encapsulated {
                bid: urf_mail::message::Bid::new("BID2").unwrap(),
                size: 2000,
                compressed_size: 800,
            },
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
        assert_eq!(
            parse_proposal_line("FB P F6FBB N7LEM NOAM"),
            Err(ProposalError::MissingField("expected 7 fields".into()))
        );
    }

    #[test]
    fn invalid_format_error() {
        assert_eq!(
            parse_proposal_line("FD P F6FBB N7LEM NOAM BID 100 0"),
            Err(ProposalError::InvalidFormat("FD".into()))
        );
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
        sum.add_line(b"FB P F6FBB NOAM N7LEM BID1 100");
        sum.add_line(b"FA B W1AW AMPR ARRL BID2 200");
        assert_eq!(sum.trailer(), "F> 4C");

        let mut one = Checksum::default();
        one.add_line(b"FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4");
        assert_eq!(one.trailer(), "F> 59");
    }

    #[test]
    fn an_empty_batch_has_the_trailer_00() {
        assert_eq!(Checksum::default().trailer(), "F> 00");
    }

    fn hex_digit(nibble: u8, upper: bool) -> char {
        let digit = char::from_digit(u32::from(nibble), 16).unwrap();
        if upper { digit.to_ascii_uppercase() } else { digit }
    }

    #[test]
    fn every_trailer_in_either_case_verifies_against_every_sum_exactly_when_it_cancels_it() {
        for sum in 0..=u8::MAX {
            for trailer in 0..=u8::MAX {
                for (high, low) in [(false, false), (false, true), (true, false), (true, true)] {
                    let line = format!(
                        "F> {}{}",
                        hex_digit(trailer >> 4, high),
                        hex_digit(trailer & 0xF, low)
                    );
                    let expected = if (u16::from(sum) + u16::from(trailer)) % 256 == 0 {
                        Ok(())
                    } else {
                        Err(ProposalError::ChecksumMismatch { sum, trailer })
                    };
                    assert_eq!(Checksum(sum).verify(&line), expected, "{line} against {sum:02X}");
                }
            }
        }
    }

    #[test]
    fn the_partners_trailer_must_cancel_the_sum() {
        let mut sum = Checksum::default();
        sum.add_line(b"FB P N7LEM VK2DOT VK2DOT 5_N7LEM 4");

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
        assert_eq!(
            parse_proposal_line("FC XX BID 100 50 0"),
            Err(ProposalError::MissingField(
                "FC proposal: expected \"EM\" in field 2, got \"XX\"".into()
            ))
        );
    }

    #[test]
    fn fc_too_few_fields() {
        assert_eq!(
            parse_proposal_line("FC EM BID 100"),
            Err(ProposalError::MissingField("FC proposal: expected 6 fields".into()))
        );
    }
}

#[cfg(test)]
mod properties;
