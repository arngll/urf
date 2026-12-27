// SPDX-License-Identifier: ISC

//! DIDADIT block encoding, decoding, and CRC-16.
//!
//! Each DIDADIT block consists of a fixed 8-byte header followed by a
//! variable-length payload. An additional 16-byte MD5 field follows the
//! header on the wire for compatibility, but is not validated on receive.
//!
//! # Block Header Layout (8 bytes)
//!
//! ```text
//! [0]     block_type: u8
//! [1..3]  length: u16 LE (payload length)
//! [3..5]  crc16: u16 LE (CRC of payload)
//! [5..7]  reserved: u16 (zero)
//! [7]     reserved: u8 (zero)
//! ```
//!
//! # CRC-16 (THP Variant)
//!
//! Uses the CCITT polynomial (0x1021) with the THP update order:
//! `crc = table[crc >> 8] ^ ((crc << 8) | byte)`. This differs from
//! standard CRC-16/XMODEM in how the byte is incorporated.

use std::fmt::Write as _;

use winnow::Parser;
use winnow::binary::{be_u8, le_u16};
use winnow::combinator::separated;
use winnow::error::ContextError;
use winnow::token::{take, take_till};

/// Size of the wire header (8 bytes) plus 16-byte MD5 placeholder.
const WIRE_HEADER_SIZE: usize = 24;

pub(crate) const LONGEST: usize = WIRE_HEADER_SIZE + u16::MAX as usize;

/// DIDADIT block types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, num_enum::TryFromPrimitive)]
#[strum(serialize_all = "UPPERCASE")]
#[num_enum(error_type(name = BlockError, constructor = BlockError::UnknownBlockType))]
#[repr(u8)]
pub enum BlockType {
    /// Metadata about the file being transferred.
    Info = 1,
    /// Resume/start parameters from receiver.
    Start = 2,
    /// Error message.
    Err = 3,
    /// File data payload.
    Data = 4,
    /// Sender indicates all data has been sent.
    Fin = 5,
    /// Retransmit request (offset/length pairs).
    Req = 6,
    /// Acknowledgment of completed transfer.
    FinAck = 7,
    /// Echo request (keepalive).
    EchoReq = 9,
    /// Echo reply (keepalive).
    EchoRep = 10,
    /// Transfer aborted.
    Abort = 11,
    /// Interactive chat message.
    Chat = 12,
}

/// A decoded DIDADIT block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The type of this block.
    pub block_type: BlockType,
    /// The payload bytes.
    pub payload: Vec<u8>,
}

impl Block {
    /// Serialize this block to wire format (header + MD5 placeholder + payload).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let crc = crc16_thp(&self.payload);
        let len = u16::try_from(self.payload.len()).expect("a block payload fits its u16 length");

        let mut out = Vec::with_capacity(WIRE_HEADER_SIZE + self.payload.len());

        // 8-byte header.
        out.push(self.block_type as u8);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&[0u8; 3]); // Reserved.

        // 16-byte MD5 placeholder (zeros).
        out.extend_from_slice(&[0u8; 16]);

        out.extend_from_slice(&self.payload);
        out
    }

    /// Parse a block from wire bytes.
    ///
    /// Validates the CRC-16 against the payload.
    pub fn decode(data: &[u8]) -> Result<Self, BlockError> {
        let mut input = data;

        // Parse 8-byte header + 16-byte MD5 placeholder.
        let type_byte = be_u8::<_, ContextError>
            .parse_next(&mut input)
            .map_err(|_| BlockError::TooShort { need: WIRE_HEADER_SIZE, got: data.len() })?;
        let length = le_u16::<_, ContextError>
            .parse_next(&mut input)
            .map_err(|_| BlockError::TooShort { need: WIRE_HEADER_SIZE, got: data.len() })?
            as usize;
        let expected_crc = le_u16::<_, ContextError>
            .parse_next(&mut input)
            .map_err(|_| BlockError::TooShort { need: WIRE_HEADER_SIZE, got: data.len() })?;
        // Skip 3 reserved bytes + 16 MD5 placeholder bytes.
        take::<_, _, ContextError>(19usize)
            .parse_next(&mut input)
            .map_err(|_| BlockError::TooShort { need: WIRE_HEADER_SIZE, got: data.len() })?;

        let block_type = BlockType::try_from(type_byte)?;

        let payload: &[u8] =
            take::<_, _, ContextError>(length).parse_next(&mut input).map_err(|_| {
                BlockError::TooShort { need: WIRE_HEADER_SIZE + length, got: data.len() }
            })?;

        let actual_crc = crc16_thp(payload);
        if actual_crc != expected_crc {
            return Err(BlockError::CrcMismatch { expected: expected_crc, actual: actual_crc });
        }

        Ok(Self { block_type, payload: payload.to_vec() })
    }
}

/// An MD5 digest, written on the wire as thirty-two hex digits in
/// either case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digest(pub(crate) [u8; 16]);

impl Digest {
    pub(crate) fn of(data: &[u8]) -> Self {
        Self(<md5::Md5 as md5::Digest>::digest(data).into())
    }

    pub(crate) fn finish(hasher: md5::Md5) -> Self {
        Self(<md5::Md5 as md5::Digest>::finalize(hasher).into())
    }
}

impl std::str::FromStr for Digest {
    type Err = hex::FromHexError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut octets = [0; 16];
        hex::decode_to_slice(text, &mut octets)?;
        Ok(Self(octets))
    }
}

impl std::fmt::Display for Digest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

/// Metadata exchanged in the INFO block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoFields {
    /// Name of the file being transferred.
    pub filename: String,
    /// Total file size in bytes.
    pub file_size: u32,
    /// MD5 digest of the complete file.
    pub file_md5: Digest,
    /// Unix timestamp of the file (optional).
    pub file_date: Option<u64>,
    /// Protocol version advertised by the sender.
    pub protocol_version: u8,
}

/// The body is longer than DIDADIT's 32-bit offsets can address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} bytes is more than DIDADIT offsets address")]
pub struct TooLarge(pub usize);

impl InfoFields {
    /// The INFO for sending `body` as `filename`.
    pub fn for_body(
        filename: String,
        body: &[u8],
        file_date: Option<u64>,
    ) -> Result<Self, TooLarge> {
        Ok(Self {
            filename,
            file_size: u32::try_from(body.len()).map_err(|_| TooLarge(body.len()))?,
            file_md5: Digest::of(body),
            file_date,
            protocol_version: 1,
        })
    }
}

/// Resume parameters exchanged in the START block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartFields {
    /// Byte offset to resume from (0 for a new transfer).
    pub offset: u32,
    /// MD5 of the partial file up to `offset` (for resume validation).
    pub part_md5: Option<Digest>,
}

/// Build an INFO block from metadata fields.
///
/// The payload uses `TAG=VALUE\r` text format.
pub(crate) fn encode_info(fields: &InfoFields) -> Block {
    let mut payload = String::new();
    let _ = write!(payload, "FILENAME={}\r", fields.filename);
    let _ = write!(payload, "FILESIZE={}\r", fields.file_size);
    let _ = write!(payload, "FILEMD5={}\r", fields.file_md5);
    if let Some(date) = fields.file_date {
        let _ = write!(payload, "FILEDATE={date}\r");
    }
    let _ = write!(payload, "VERSION={}\r", fields.protocol_version);
    Block { block_type: BlockType::Info, payload: payload.into_bytes() }
}

/// The CR-ended lines of a payload.
fn crlines<'a>(input: &mut &'a str) -> winnow::ModalResult<Vec<&'a str>> {
    separated(0.., take_till(0.., '\r'), '\r').parse_next(input)
}

/// The `TAG=VALUE` records of an INFO or START payload, one to a
/// CR-ended line.  A line without `=` is ignored.
fn records(payload: &[u8]) -> Result<Vec<(&str, &str)>, BlockError> {
    let text = std::str::from_utf8(payload).map_err(|_| BlockError::InvalidText)?;
    let lines = crlines.parse(text).map_err(|_| BlockError::InvalidText)?;
    Ok(lines.into_iter().filter_map(|line| line.trim().split_once('=')).collect())
}

/// Parse the value of `tag`.
fn field<T: std::str::FromStr>(tag: &'static str, value: &str) -> Result<T, BlockError> {
    value.parse().map_err(|_| BlockError::InvalidField(tag))
}

/// Parse an INFO block payload into metadata fields.
pub fn decode_info(payload: &[u8]) -> Result<InfoFields, BlockError> {
    let mut filename = None;
    let mut file_size = None;
    let mut file_md5 = None;
    let mut file_date = None;
    let mut protocol_version = None;

    for (tag, value) in records(payload)? {
        match tag {
            "FILENAME" => filename = Some(value.to_owned()),
            "FILESIZE" => file_size = Some(field("FILESIZE", value)?),
            "FILEMD5" => file_md5 = Some(field("FILEMD5", value)?),
            "FILEDATE" => file_date = Some(field("FILEDATE", value)?),
            "VERSION" => protocol_version = Some(field("VERSION", value)?),
            _ => {} // Ignore unknown tags for forward compatibility.
        }
    }

    Ok(InfoFields {
        filename: filename.ok_or(BlockError::MissingField("FILENAME"))?,
        file_size: file_size.ok_or(BlockError::MissingField("FILESIZE"))?,
        file_md5: file_md5.ok_or(BlockError::MissingField("FILEMD5"))?,
        file_date,
        protocol_version: protocol_version.ok_or(BlockError::MissingField("VERSION"))?,
    })
}

/// Build a START block from resume parameters.
pub(crate) fn encode_start(fields: &StartFields) -> Block {
    let mut payload = String::new();
    let _ = write!(payload, "OFFSET={}\r", fields.offset);
    if let Some(ref md5) = fields.part_md5 {
        let _ = write!(payload, "PARTMD5={md5}\r");
    }
    Block { block_type: BlockType::Start, payload: payload.into_bytes() }
}

/// Parse a START block payload into resume parameters.
pub fn decode_start(payload: &[u8]) -> Result<StartFields, BlockError> {
    let mut offset = None;
    let mut part_md5 = None;
    for (tag, value) in records(payload)? {
        match tag {
            "OFFSET" => offset = Some(field("OFFSET", value)?),
            "PARTMD5" => part_md5 = Some(field("PARTMD5", value)?),
            _ => {}
        }
    }

    Ok(StartFields { offset: offset.ok_or(BlockError::MissingField("OFFSET"))?, part_md5 })
}

/// Build a DATA block with a file offset and payload.
///
/// The first 4 bytes of the payload encode the offset as a little-endian
/// `u32`, followed by the file data.
pub(crate) fn encode_data(offset: u32, data: &[u8]) -> Block {
    let mut payload = Vec::with_capacity(4 + data.len());
    payload.extend_from_slice(&offset.to_le_bytes());
    payload.extend_from_slice(data);
    Block { block_type: BlockType::Data, payload }
}

/// Parse a DATA block payload into (offset, file_data).
pub fn decode_data(payload: &[u8]) -> Result<(u32, Vec<u8>), BlockError> {
    let mut input = payload;
    let offset = winnow::binary::le_u32::<_, ContextError>
        .parse_next(&mut input)
        .map_err(|_| BlockError::TooShort { need: 4, got: payload.len() })?;
    Ok((offset, input.to_vec()))
}

/// Build a REQ (retransmit request) block.
///
/// Each entry is an (offset, length) pair encoded as two little-endian `u32`s.
pub(crate) fn encode_req(entries: &[(u32, u32)]) -> Block {
    let mut payload = Vec::with_capacity(entries.len() * 8);
    for &(offset, length) in entries {
        payload.extend_from_slice(&offset.to_le_bytes());
        payload.extend_from_slice(&length.to_le_bytes());
    }
    Block { block_type: BlockType::Req, payload }
}

/// Parse a REQ block payload into (offset, length) pairs.
pub fn decode_req(payload: &[u8]) -> Result<Vec<(u32, u32)>, BlockError> {
    winnow::combinator::repeat::<_, _, Vec<_>, ContextError, _>(
        0..,
        (winnow::binary::le_u32, winnow::binary::le_u32),
    )
    .parse(payload)
    .map_err(|_| BlockError::InvalidReqLength(payload.len()))
}

/// Build a FIN block (sender signals all data sent).
pub(crate) fn encode_fin() -> Block {
    Block { block_type: BlockType::Fin, payload: Vec::new() }
}

/// Build a FINACK block (receiver confirms transfer complete).
pub(crate) fn encode_fin_ack() -> Block {
    Block { block_type: BlockType::FinAck, payload: Vec::new() }
}

/// Build an ERR block with a human-readable message.
pub(crate) fn encode_err(msg: &str) -> Block {
    Block { block_type: BlockType::Err, payload: msg.as_bytes().to_vec() }
}

/// Extract the error message from an ERR block payload.
pub fn decode_err(payload: &[u8]) -> String {
    String::from_utf8_lossy(payload).into_owned()
}

/// Errors that arise from block encoding or decoding.
#[derive(Debug, Clone, thiserror::Error)]
pub enum BlockError {
    /// Input data is shorter than required.
    #[error("data too short: need {need} bytes, got {got}")]
    TooShort {
        /// Minimum bytes required.
        need: usize,
        /// Bytes actually present.
        got: usize,
    },

    /// CRC-16 mismatch between header and computed value.
    #[error("CRC-16 mismatch: header says 0x{expected:04X}, computed 0x{actual:04X}")]
    CrcMismatch {
        /// CRC from the header.
        expected: u16,
        /// CRC computed from the payload.
        actual: u16,
    },

    /// Unknown block type byte.
    #[error("unknown block type: {0}")]
    UnknownBlockType(u8),

    /// Payload is not valid UTF-8 text.
    #[error("payload is not valid UTF-8")]
    InvalidText,

    /// A required TAG=VALUE field is missing.
    #[error("missing required field: {0}")]
    MissingField(&'static str),

    /// A TAG=VALUE field has an unparseable value.
    #[error("invalid value for field: {0}")]
    InvalidField(&'static str),

    /// REQ payload length is not a multiple of 8.
    #[error("REQ payload length {0} is not a multiple of 8")]
    InvalidReqLength(usize),
}

// ---------------------------------------------------------------------------
// CRC-16 (THP variant)
// ---------------------------------------------------------------------------

const fn ccitt_step(high: u8) -> u16 {
    let mut crc = (high as u16) << 8;
    let mut bit = 0;
    while bit < 8 {
        crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        bit += 1;
    }
    crc
}

/// Compute the CRC-16 using the THP update variant.
///
/// Uses the CCITT polynomial (0x1021) with update equation:
/// `crc = step(crc >> 8) ^ ((crc << 8) | byte)`.
pub(crate) fn crc16_thp(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc = ccitt_step((crc >> 8) as u8) ^ ((crc << 8) | u16::from(byte));
    }
    crc
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    mod properties;

    use super::*;

    #[test]
    fn a_size_or_offset_past_what_data_blocks_address_is_refused() {
        let info = b"FILENAME=x\rFILESIZE=4294967296\rFILEMD5=D41D8CD98F00B204E9800998ECF8427E\rVERSION=1\r";
        assert!(matches!(decode_info(info), Err(BlockError::InvalidField("FILESIZE"))));
        assert!(matches!(
            decode_start(b"OFFSET=4294967296\r"),
            Err(BlockError::InvalidField("OFFSET"))
        ));
    }

    // -- CRC-16 tests --

    #[test]
    fn crc16_empty() {
        assert_eq!(crc16_thp(b""), 0);
    }

    #[test]
    fn crc16_single_byte() {
        // Deterministic: table[0] ^ (0 | byte) = byte for the first step.
        let crc = crc16_thp(&[0x42]);
        assert_eq!(crc, 0x42);
    }

    #[test]
    fn crc16_known_vector() {
        assert_eq!(crc16_thp(b"123456789"), 0xBEEF);
    }

    #[test]
    fn crc16_different_data_different_crc() {
        let a = crc16_thp(b"hello");
        let b = crc16_thp(b"world");
        assert_ne!(a, b);
    }

    // -- BlockType tests --

    #[test]
    fn block_type_roundtrip() {
        let types = [
            BlockType::Info,
            BlockType::Start,
            BlockType::Err,
            BlockType::Data,
            BlockType::Fin,
            BlockType::Req,
            BlockType::FinAck,
            BlockType::EchoReq,
            BlockType::EchoRep,
            BlockType::Abort,
            BlockType::Chat,
        ];
        for bt in types {
            let byte = bt as u8;
            assert_eq!(BlockType::try_from(byte).unwrap(), bt);
        }
    }

    #[test]
    fn block_type_rejects_unknown() {
        assert!(BlockType::try_from(0).is_err());
        assert!(BlockType::try_from(8).is_err()); // Gap between FinAck(7) and EchoReq(9).
        assert!(BlockType::try_from(255).is_err());
    }

    // -- Block encode/decode roundtrip tests --

    #[test]
    fn block_roundtrip_empty_payload() {
        let block = Block { block_type: BlockType::Fin, payload: Vec::new() };
        let wire = block.encode();
        let decoded = Block::decode(&wire).unwrap();
        assert_eq!(decoded, block);
    }

    #[test]
    fn block_roundtrip_with_payload() {
        let block = Block { block_type: BlockType::Data, payload: b"some file data here".to_vec() };
        let wire = block.encode();
        let decoded = Block::decode(&wire).unwrap();
        assert_eq!(decoded, block);
    }

    #[test]
    fn block_decode_rejects_too_short() {
        assert!(Block::decode(&[0u8; 10]).is_err());
    }

    #[test]
    fn block_decode_rejects_bad_crc() {
        let block = Block { block_type: BlockType::Data, payload: b"data".to_vec() };
        let mut wire = block.encode();
        // Corrupt the CRC bytes.
        wire[3] ^= 0xFF;
        assert!(matches!(Block::decode(&wire), Err(BlockError::CrcMismatch { .. })));
    }

    #[test]
    fn block_decode_rejects_unknown_type() {
        let mut wire = vec![0u8; WIRE_HEADER_SIZE];
        wire[0] = 200; // Invalid block type.
        assert!(matches!(Block::decode(&wire), Err(BlockError::UnknownBlockType(200))));
    }

    // -- INFO encode/decode --

    #[test]
    fn info_roundtrip_all_fields() {
        let fields = InfoFields {
            filename: "test.bin".into(),
            file_size: 1048576,
            file_md5: "d41d8cd98f00b204e9800998ecf8427e".parse().unwrap(),
            file_date: Some(1700000000),
            protocol_version: 1,
        };
        let block = encode_info(&fields);
        assert_eq!(block.block_type, BlockType::Info);
        let decoded = decode_info(&block.payload).unwrap();
        assert_eq!(decoded, fields);
    }

    #[test]
    fn info_roundtrip_no_date() {
        let fields = InfoFields {
            filename: "readme.txt".into(),
            file_size: 42,
            file_md5: Digest([0; 16]),
            file_date: None,
            protocol_version: 1,
        };
        let block = encode_info(&fields);
        let decoded = decode_info(&block.payload).unwrap();
        assert_eq!(decoded, fields);
    }

    #[test]
    fn info_decode_rejects_missing_field() {
        let payload = b"FILENAME=test.bin\rFILESIZE=100\r";
        assert!(matches!(decode_info(payload), Err(BlockError::MissingField("FILEMD5"))));
    }

    #[test]
    fn a_file_name_that_is_not_utf_8_is_read_and_written_as_its_octets() {
        let payload = b"FILENAME=Gr\xFC\xDFe.txt\rFILESIZE=0\rFILEMD5=d41d8cd98f00b204e9800998ecf8427e\rVERSION=1\r";
        assert_eq!(encode_info(&decode_info(payload).unwrap()).payload, payload);
    }

    #[test]
    fn a_number_that_is_not_utf_8_is_an_invalid_value_of_its_field() {
        let info =
            b"FILENAME=x\rFILESIZE=\xB2\rFILEMD5=d41d8cd98f00b204e9800998ecf8427e\rVERSION=1\r";
        assert!(matches!(decode_info(info), Err(BlockError::InvalidField("FILESIZE"))));
        assert!(matches!(decode_start(b"OFFSET=\xB2\r"), Err(BlockError::InvalidField("OFFSET"))));
    }

    // -- START encode/decode --

    #[test]
    fn start_roundtrip_new_transfer() {
        let fields = StartFields { offset: 0, part_md5: None };
        let block = encode_start(&fields);
        assert_eq!(block.block_type, BlockType::Start);
        let decoded = decode_start(&block.payload).unwrap();
        assert_eq!(decoded, fields);
    }

    #[test]
    fn start_roundtrip_resume() {
        let fields = StartFields {
            offset: 65536,
            part_md5: Some("abcdef0123456789abcdef0123456789".parse().unwrap()),
        };
        let block = encode_start(&fields);
        let decoded = decode_start(&block.payload).unwrap();
        assert_eq!(decoded, fields);
    }

    // -- DATA encode/decode --

    #[test]
    fn data_roundtrip() {
        let offset = 4096u32;
        let file_data = b"file content chunk";
        let block = encode_data(offset, file_data);
        assert_eq!(block.block_type, BlockType::Data);
        let (dec_offset, dec_data) = decode_data(&block.payload).unwrap();
        assert_eq!(dec_offset, offset);
        assert_eq!(dec_data, file_data);
    }

    #[test]
    fn data_decode_rejects_too_short() {
        assert!(decode_data(&[0, 1, 2]).is_err());
    }

    // -- REQ encode/decode --

    #[test]
    fn req_roundtrip_empty() {
        let block = encode_req(&[]);
        assert_eq!(block.block_type, BlockType::Req);
        let entries = decode_req(&block.payload).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn req_roundtrip_single() {
        let entries = vec![(1024, 256)];
        let block = encode_req(&entries);
        let decoded = decode_req(&block.payload).unwrap();
        assert_eq!(decoded, entries);
    }

    #[test]
    fn req_roundtrip_multiple() {
        let entries = vec![(0, 512), (1024, 256), (4096, 1024)];
        let block = encode_req(&entries);
        let decoded = decode_req(&block.payload).unwrap();
        assert_eq!(decoded, entries);
    }

    #[test]
    fn req_decode_rejects_bad_length() {
        assert!(matches!(decode_req(&[0u8; 7]), Err(BlockError::InvalidReqLength(7))));
    }

    // -- ERR encode/decode --

    #[test]
    fn err_roundtrip() {
        let msg = "file not found";
        let block = encode_err(msg);
        assert_eq!(block.block_type, BlockType::Err);
        assert_eq!(decode_err(&block.payload), msg);
    }

    // -- Full wire roundtrip through Block::encode/decode --

    #[test]
    fn wire_roundtrip_info_block() {
        let fields = InfoFields {
            filename: "archive.zip".into(),
            file_size: 999999,
            file_md5: Digest([0xAA; 16]),
            file_date: Some(1234567890),
            protocol_version: 2,
        };
        let block = encode_info(&fields);
        let wire = block.encode();
        let decoded_block = Block::decode(&wire).unwrap();
        let decoded_fields = decode_info(&decoded_block.payload).unwrap();
        assert_eq!(decoded_fields, fields);
    }
    #[test]
    fn a_block_type_is_shown_in_capitals() {
        assert_eq!(BlockType::FinAck.to_string(), "FINACK");
        assert_eq!(BlockType::EchoRep.to_string(), "ECHOREP");
    }
    #[test]
    fn a_digest_reads_either_case_and_writes_lower() {
        let lower: Digest = "d41d8cd98f00b204e9800998ecf8427e".parse().unwrap();
        let upper: Digest = "D41D8CD98F00B204E9800998ECF8427E".parse().unwrap();
        assert_eq!(lower, upper);
        assert_eq!(upper.to_string(), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(Digest::of(b""), lower);
        assert_eq!(
            "d41d8cd98f00b204e9800998ecf8427".parse::<Digest>(),
            Err(hex::FromHexError::OddLength)
        );
        let payload =
            b"FILENAME=x\rFILESIZE=0\rFILEMD5=D41D8CD98F00B204E9800998ECF8427E\rVERSION=1\r";
        assert_eq!(decode_info(payload).unwrap().file_md5, lower);
        let payload = b"FILENAME=x\rFILESIZE=0\rFILEMD5=not-hex\rVERSION=1\r";
        assert!(matches!(decode_info(payload), Err(BlockError::InvalidField("FILEMD5"))));
    }
}
