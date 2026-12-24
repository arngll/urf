//! IL2P (Improved Layer 2 Protocol) decoder.
//!
//! IL2P wraps AX.25 frames in a scrambled, Reed-Solomon coded envelope:
//!
//! ```text
//! [Sync Word (3 bytes)] [Header (15 bytes)] [Payload blocks with RS parity] [CRC (4 bytes)]
//! ```
//!
//! Reception starts at the 24-bit sync word (0xF15E48). The header has 13
//! data bytes and 2 RS parity bytes, and gives the payload's format and
//! byte count. The payload is divided into blocks of nearly equal size,
//! each scrambled independently and protected by 16 RS parity symbols. The
//! Hamming-coded CRC is optional, and both stations must agree on whether
//! it is present.
//!
//! The decoder watches the bit stream for the sync word with a 24-bit shift
//! register, and accepts a Hamming distance of 1, or of 2 if there is a
//! trailing CRC. The RS codes of the header and of the payload blocks both
//! have first_root=0 and root_step=1. The header has check_symbols=2 and
//! each payload block has check_symbols=16.
//!
//! Design: [IL2P wire decoding](/docs/timberwolf/design/il2p-wire.md)

pub(crate) mod hamming;
pub(crate) mod header;

use bytes::Bytes;
use header::HeaderInfo;

use crate::bits::msb_first;
use crate::fcs::X25;
use crate::rs::RsCodec;

/// IL2P sync word: 0xF15E48, transmitted MSB first (24 bits).
pub(crate) const SYNC_WORD: u32 = 0xF15E48;

const SYNC_WORD_BITS: u32 = 24;

const MAX_CRC_DISTANCE: u32 = 2;

const BOUNDARY_BURSTS: [u8; 5] = [0b0101, 0b0110, 0b1001, 0b1010, 0b1111];

const HEADER_CHASE_BITS: usize = 8;

const CRC_CHASE_BITS: usize = 4;

const RECENT_BITS: usize = HEADER_WIRE_BYTES * 8;

/// RS parity symbols per header block.
pub(crate) const HEADER_NROOTS: usize = 2;

/// RS parity symbols per payload block.
pub(crate) const PAYLOAD_NROOTS: usize = 16;

/// Header data bytes (before RS parity).
pub(crate) const HEADER_DATA_BYTES: usize = 13;

/// Total header bytes on the wire (data + parity).
pub(crate) const HEADER_WIRE_BYTES: usize = HEADER_DATA_BYTES + HEADER_NROOTS;

/// Maximum payload byte count, set by the header's 10-bit field.
pub(crate) const MAX_PAYLOAD_BYTES: usize = 1023;

/// Maximum data bytes per payload RS block.
const MAX_BLOCK_DATA: usize = 239;

const TRANSMIT_INITIAL_CONDITIONS: u16 = 0b000001111;

const RECEIVE_INITIAL_CONDITIONS: u16 = 0b111110000;

const FIRST_CELL: u16 = 0b100000000;

const SIXTH_CELL: u16 = 0b000001000;

const TRANSMIT_BIT_DELAY: usize = 5;

/// Errors from IL2P decoding.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Il2pError {
    #[error("invalid IL2P header")]
    InvalidHeader,
    #[error("header RS decode failed")]
    HeaderRsFailed,
    #[error("payload RS decode failed on block {block}")]
    PayloadRsFailed { block: usize },
    #[error("trailing CRC does not match the corrected packet")]
    CrcMismatch,
}

/// Whether IL2P packets end with the Hamming-coded CRC-16, which is
/// optional in v0.6. Both stations must agree on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrailingCrc {
    Absent,
    Present,
}

impl TrailingCrc {
    /// Returns the maximum Hamming distance at which a sync word is
    /// recognized.
    fn sync_distance(self) -> u32 {
        match self {
            Self::Absent => 1,
            Self::Present => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FecLevelBit {
    Clear,
    Set,
}

/// A decoded IL2P frame.
#[derive(Debug, Clone)]
pub struct Il2pFrame {
    /// The decoded AX.25 frame, without an FCS.
    pub data: Bytes,
    /// Total RS symbol corrections across header and payload blocks.
    pub rs_corrections: usize,
    pub octets_after_sync: usize,
}

/// IL2P transmit scrambler.
pub(crate) fn scramble_block(input: &[u8], output: &mut [u8]) {
    assert_eq!(input.len(), output.len());
    let mut lfsr = TRANSMIT_INITIAL_CONDITIONS;
    let flush = [false; TRANSMIT_BIT_DELAY];
    let scrambled = msb_first(input)
        .chain(flush)
        .map(|bit| scramble_bit(&mut lfsr, bit))
        .skip(TRANSMIT_BIT_DELAY);
    pack_msb_first(scrambled, output);
}

/// IL2P receive descrambler, the inverse of the transmit scrambler.
pub(crate) fn descramble_block(input: &[u8], output: &mut [u8]) {
    assert_eq!(input.len(), output.len());
    let mut lfsr = RECEIVE_INITIAL_CONDITIONS;
    let descrambled = msb_first(input).map(|bit| descramble_bit(&mut lfsr, bit));
    pack_msb_first(descrambled, output);
}

fn scramble_bit(lfsr: &mut u16, data_in: bool) -> bool {
    let last_cell = *lfsr & 1;
    let shifted = *lfsr >> 1;
    *lfsr = shifted ^ (u16::from(data_in) * FIRST_CELL) ^ (last_cell * (FIRST_CELL | SIXTH_CELL));
    *lfsr & SIXTH_CELL != 0
}

fn descramble_bit(lfsr: &mut u16, data_in: bool) -> bool {
    let last_cell = *lfsr & 1 == 1;
    let shifted = *lfsr >> 1;
    *lfsr = shifted ^ (u16::from(data_in) * (FIRST_CELL | SIXTH_CELL));
    last_cell ^ data_in
}

fn pack_msb_first(mut bits: impl Iterator<Item = bool>, output: &mut [u8]) {
    for octet in output {
        *octet = bits.by_ref().take(8).fold(0, |octet, bit| octet << 1 | u8::from(bit));
    }
}

/// How a payload's bytes are divided among RS blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockLayout {
    /// Number of large blocks (each has `small_block_size + 1` data bytes).
    pub(crate) large_block_count: usize,
    /// Number of small blocks (each has `small_block_size` data bytes).
    pub(crate) small_block_count: usize,
    /// Data bytes in each small block.
    pub(crate) small_block_size: usize,
}

impl BlockLayout {
    /// Compute the block layout for a given payload byte count.
    ///
    /// Returns `None` if `payload_bytes` is zero.
    pub(crate) fn compute(payload_bytes: usize) -> Option<Self> {
        if payload_bytes == 0 {
            return None;
        }

        let block_count = payload_bytes.div_ceil(MAX_BLOCK_DATA);
        let small_block_size = payload_bytes / block_count;
        let large_block_count = payload_bytes - block_count * small_block_size;
        let small_block_count = block_count - large_block_count;

        Some(Self { large_block_count, small_block_count, small_block_size })
    }

    /// Data bytes in each large block.
    pub(crate) fn large_block_size(&self) -> usize {
        self.small_block_size + 1
    }

    /// Data bytes in each block, in wire order: large blocks first.
    pub(crate) fn sizes(&self) -> impl Iterator<Item = usize> + use<> {
        let large = std::iter::repeat_n(self.large_block_size(), self.large_block_count);
        large.chain(std::iter::repeat_n(self.small_block_size, self.small_block_count))
    }

    /// Total wire bytes for all payload blocks (data + parity).
    pub(crate) fn total_wire_bytes(&self) -> usize {
        let large_wire = self.large_block_count * (self.large_block_size() + PAYLOAD_NROOTS);
        let small_wire = self.small_block_count * (self.small_block_size + PAYLOAD_NROOTS);
        large_wire + small_wire
    }
}

/// IL2P decoder.
///
/// Watches the bit stream for the 24-bit sync word, then collects the
/// header and the payload blocks. Each block is RS-decoded and descrambled
/// to recover the original frame.
pub struct Il2pDecoder {
    /// 24-bit shift register for sync word detection.
    shift_reg: u32,
    crc: TrailingCrc,
    candidates: Vec<Candidate>,
    spare: Vec<Candidate>,
    recent: Recent,
}

struct Candidate {
    /// True if the sync word was received with inverted polarity.
    inverted: bool,
    /// The bytes being collected. `section` says which part of the packet
    /// they are.
    octets: Octets,
    section: Section,
}

/// A part of an IL2P packet. The decoder collects all of a part before
/// decoding it.
enum Section {
    Header,
    Payload { header: HeaderInfo, layout: BlockLayout, header_rs_corrections: usize },
    Crc(Il2pFrame),
}

/// Assembles bytes, MSB first, until a known number of them have arrived.
struct Octets {
    bytes: Vec<u8>,
    count: usize,
    current: u8,
    bits: u8,
}

struct Received {
    wire: Vec<u8>,
    reliabilities: Option<Vec<f32>>,
}

impl Octets {
    fn new(count: usize) -> Self {
        Self { bytes: Vec::with_capacity(count), count, current: 0, bits: 0 }
    }

    /// Adds one bit, and returns the bytes if that bit completed the last
    /// of them.
    fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        self.current = (self.current << 1) | u8::from(bit);
        self.bits += 1;
        if self.bits < 8 {
            return None;
        }
        self.bits = 0;
        self.bytes.push(self.current);
        (self.bytes.len() == self.count).then(|| std::mem::take(&mut self.bytes))
    }
}

impl Received {
    fn new(wire: Vec<u8>, recent: &Recent) -> Self {
        Self { reliabilities: recent.last(wire.len() * 8), wire }
    }
}

struct Recent {
    reliabilities: [Option<f32>; RECENT_BITS],
    next: usize,
}

impl Recent {
    fn new() -> Self {
        Self { reliabilities: [None; RECENT_BITS], next: 0 }
    }

    fn push(&mut self, reliability: Option<f32>) {
        self.reliabilities[self.next] = reliability;
        self.next = (self.next + 1) % RECENT_BITS;
    }

    fn last(&self, count: usize) -> Option<Vec<f32>> {
        (RECENT_BITS - count..RECENT_BITS)
            .map(|age| self.reliabilities[(self.next + age) % RECENT_BITS])
            .collect()
    }
}

fn least_reliable(
    reliabilities: &[f32],
    positions: impl Iterator<Item = usize>,
    count: usize,
) -> Vec<usize> {
    let mut positions: Vec<usize> = positions.collect();
    positions.sort_by(|&a, &b| {
        crate::chase::reliability(reliabilities[a])
            .total_cmp(&crate::chase::reliability(reliabilities[b]))
    });
    positions.truncate(count);
    positions
}

fn flipped(wire: &[u8], positions: &[usize], subset: u32) -> Vec<u8> {
    let mut flipped = wire.to_vec();
    for (index, &position) in positions.iter().enumerate() {
        if subset >> index & 1 == 1 {
            flipped[position / 8] ^= 0x80 >> (position % 8);
        }
    }
    flipped
}

/// RS-corrects one shortened block and descrambles its data into `data`.
/// Returns the number of symbols corrected.
fn correct(rs: &RsCodec, block: &[u8], data: &mut [u8]) -> Option<usize> {
    let (corrections, codeword) = corrected(rs, block)?;
    descramble_block(&codeword[..data.len()], data);
    Some(corrections)
}

fn corrected(rs: &RsCodec, block: &[u8]) -> Option<(usize, Vec<u8>)> {
    let mut codeword = [0u8; 255];
    let pad = codeword.len() - block.len();
    codeword[pad..].copy_from_slice(block);
    let corrections = rs.decode(&mut codeword, 0..pad).ok()?;
    Some((corrections, codeword[pad..].to_vec()))
}

fn zeroes_last_byte(received: &[u8], codeword: &[u8]) -> bool {
    codeword.last() == Some(&0) && received.last() != Some(&0)
}

fn correct_payload(rs: &RsCodec, block: &[u8], data: &mut [u8], crc: TrailingCrc) -> Option<usize> {
    let (corrections, codeword) = corrected(rs, block)?;
    if crc == TrailingCrc::Absent && zeroes_last_byte(block, &codeword) {
        return None;
    }
    descramble_block(&codeword[..data.len()], data);
    Some(corrections)
}

/// Reassembles the packet from its header and payload blocks, correcting
/// the payload blocks with RS.
fn reassemble(
    header: HeaderInfo,
    layout: BlockLayout,
    wire: &[u8],
    header_rs_corrections: usize,
    crc: TrailingCrc,
) -> Result<Il2pFrame, Il2pError> {
    let rs = RsCodec::new(PAYLOAD_NROOTS, 0, 1);
    let mut packet = header.prefix();
    let mut rs_corrections = header_rs_corrections;
    let mut blocks = wire;
    for (block, size) in layout.sizes().enumerate() {
        let (encoded, rest) = blocks.split_at(size + PAYLOAD_NROOTS);
        blocks = rest;
        let start = packet.len();
        packet.resize(start + size, 0);
        rs_corrections += correct_payload(&rs, encoded, &mut packet[start..], crc)
            .ok_or(Il2pError::PayloadRsFailed { block })?;
    }
    Ok(Il2pFrame {
        data: Bytes::from(packet),
        rs_corrections,
        octets_after_sync: HEADER_WIRE_BYTES + wire.len(),
    })
}

/// Returns the frame if its trailing CRC confirms it. A frame that needed
/// no RS correction is accepted without the CRC, as in il2p-test.
fn confirm(frame: Il2pFrame, received: &Received) -> Result<Option<Il2pFrame>, Il2pError> {
    let wire = &received.wire;
    let crc = X25.checksum(&frame.data);
    if frame.rs_corrections == 0
        || hamming::decode(wire) == crc
        || hamming::distance(wire, crc) <= MAX_CRC_DISTANCE
        || received.reliabilities.as_deref().is_some_and(|reliabilities| {
            let weak = least_reliable(reliabilities, hamming::codeword_bits(), CRC_CHASE_BITS);
            hamming::differing(wire, crc).all(|position| weak.contains(&position))
        })
    {
        let octets_after_sync = frame.octets_after_sync + wire.len();
        Ok(Some(Il2pFrame { octets_after_sync, ..frame }))
    } else {
        Err(Il2pError::CrcMismatch)
    }
}

impl Il2pDecoder {
    pub fn new(crc: TrailingCrc) -> Self {
        Self { shift_reg: 0, crc, candidates: Vec::new(), spare: Vec::new(), recent: Recent::new() }
    }

    /// Returns whether this decoder expects packets to end with the
    /// trailing CRC.
    pub fn crc(&self) -> TrailingCrc {
        self.crc
    }

    /// Feed one bit (MSB first). Returns a frame once a complete IL2P
    /// packet has been received and all of its RS blocks have been decoded.
    pub fn push_bit(&mut self, raw_bit: bool) -> Result<Option<Il2pFrame>, Il2pError> {
        self.push(raw_bit, None)
    }

    pub fn push_soft(
        &mut self,
        bit: bool,
        reliability: f32,
    ) -> Result<Option<Il2pFrame>, Il2pError> {
        self.push(bit, Some(reliability))
    }

    fn push(
        &mut self,
        raw_bit: bool,
        reliability: Option<f32>,
    ) -> Result<Option<Il2pFrame>, Il2pError> {
        self.recent.push(reliability);
        let mut outcome = Ok(None);
        let mut next = std::mem::take(&mut self.spare);
        for candidate in self.candidates.drain(..) {
            match candidate.push(raw_bit, &self.recent, self.crc, &mut next) {
                Ok(None) => {}
                Ok(Some(frame)) => outcome = Ok(Some(frame)),
                Err(error) => {
                    if matches!(outcome, Ok(None)) {
                        outcome = Err(error);
                    }
                }
            }
        }
        self.spare = std::mem::replace(&mut self.candidates, next);
        if matches!(outcome, Ok(Some(_))) {
            self.candidates.clear();
        }
        self.hunt(raw_bit);
        outcome
    }

    /// Looks for the sync word in either polarity, because some FM radios
    /// invert the audio signal.
    fn hunt(&mut self, bit: bool) {
        self.shift_reg = ((self.shift_reg << 1) | u32::from(bit)) & 0xFF_FFFF;
        let distance = (self.shift_reg ^ SYNC_WORD).count_ones();
        let tolerance = self.crc.sync_distance();
        let normal = distance <= tolerance;
        let inverted = distance >= SYNC_WORD_BITS - tolerance;
        if normal || inverted {
            self.candidates.push(Candidate::collecting(
                inverted,
                HEADER_WIRE_BYTES,
                Section::Header,
            ));
        }
    }
}

impl Candidate {
    fn collecting(inverted: bool, count: usize, section: Section) -> Self {
        Self { inverted, octets: Octets::new(count), section }
    }

    fn push(
        mut self,
        raw_bit: bool,
        recent: &Recent,
        crc: TrailingCrc,
        next: &mut Vec<Candidate>,
    ) -> Result<Option<Il2pFrame>, Il2pError> {
        let Some(wire) = self.octets.push(raw_bit ^ self.inverted) else {
            next.push(self);
            return Ok(None);
        };
        match self.section {
            Section::Header => {
                process_header(self.inverted, &Received::new(wire, recent), crc, next)
            }
            Section::Payload { header, layout, header_rs_corrections } => Ok(finish(
                self.inverted,
                reassemble(header, layout, &wire, header_rs_corrections, crc)?,
                crc,
                next,
            )),
            Section::Crc(frame) => confirm(frame, &Received::new(wire, recent)),
        }
    }
}

/// Decodes the header and starts collecting the part of the packet that
/// follows it.
fn process_header(
    inverted: bool,
    received: &Received,
    crc: TrailingCrc,
    next: &mut Vec<Candidate>,
) -> Result<Option<Il2pFrame>, Il2pError> {
    let mut decoded = None;
    for (header_rs_corrections, header) in headers(received, crc)? {
        let frame = match BlockLayout::compute(header.payload_byte_count) {
            Some(layout) => {
                let section = Section::Payload { header, layout, header_rs_corrections };
                next.push(Candidate::collecting(inverted, layout.total_wire_bytes(), section));
                None
            }
            None => finish(
                inverted,
                Il2pFrame {
                    data: Bytes::from(header.prefix()),
                    rs_corrections: header_rs_corrections,
                    octets_after_sync: HEADER_WIRE_BYTES,
                },
                crc,
                next,
            ),
        };
        decoded = decoded.or(frame);
    }
    Ok(decoded)
}

fn headers(received: &Received, crc: TrailingCrc) -> Result<Vec<(usize, HeaderInfo)>, Il2pError> {
    let wire = &received.wire;
    let rs = RsCodec::new(HEADER_NROOTS, 0, 1);
    let plain = correct_header(&rs, wire)
        .ok_or(Il2pError::HeaderRsFailed)
        .and_then(|(corrections, data)| Ok((corrections, header::parse(&data, crc)?)));
    match (plain, crc) {
        (Ok(found), _) => Ok(vec![found]),
        (Err(error), TrailingCrc::Absent) => Err(error),
        (Err(error), TrailingCrc::Present) => {
            let mut codewords: Vec<Vec<u8>> = bursts(wire)
                .filter(|attempt| rs.is_codeword(attempt))
                .chain(chase(&rs, received))
                .collect();
            codewords.sort_unstable();
            codewords.dedup();
            let found: Vec<_> = codewords
                .iter()
                .filter_map(|codeword| {
                    let mut data = [0u8; HEADER_DATA_BYTES];
                    descramble_block(&codeword[..HEADER_DATA_BYTES], &mut data);
                    Some((symbols_changed(wire, codeword), header::parse(&data, crc).ok()?))
                })
                .collect();
            if found.is_empty() { Err(error) } else { Ok(found) }
        }
    }
}

fn correct_header(rs: &RsCodec, wire: &[u8]) -> Option<(usize, [u8; HEADER_DATA_BYTES])> {
    let mut data = [0u8; HEADER_DATA_BYTES];
    let corrections = correct(rs, wire, &mut data)?;
    Some((corrections, data))
}

fn chase(rs: &RsCodec, received: &Received) -> Vec<Vec<u8>> {
    let Some(reliabilities) = &received.reliabilities else {
        return Vec::new();
    };
    let weak = least_reliable(reliabilities, 0..received.wire.len() * 8, HEADER_CHASE_BITS);
    rs.flips_to_codewords(&received.wire, &weak)
        .into_iter()
        .map(|subset| flipped(&received.wire, &weak, subset))
        .collect()
}

fn symbols_changed(wire: &[u8], attempt: &[u8]) -> usize {
    wire.iter().zip(attempt).filter(|(a, b)| a != b).count()
}

fn bursts(wire: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    (1..wire.len()).flat_map(move |boundary| {
        BOUNDARY_BURSTS.iter().map(move |&burst| {
            let mut flipped = wire.to_vec();
            flipped[boundary - 1] ^= burst >> 2;
            flipped[boundary] ^= (burst & 0b11) << 6;
            flipped
        })
    })
}

/// Returns a reassembled frame, or starts collecting its trailing CRC if it
/// has one.
fn finish(
    inverted: bool,
    frame: Il2pFrame,
    crc: TrailingCrc,
    next: &mut Vec<Candidate>,
) -> Option<Il2pFrame> {
    match crc {
        TrailingCrc::Absent => Some(frame),
        TrailingCrc::Present => {
            next.push(Candidate::collecting(inverted, hamming::WIRE_BYTES, Section::Crc(frame)));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_block_descrambles_to_itself(
            block in prop::collection::vec(any::<u8>(), 1..=MAX_BLOCK_DATA),
        ) {
            let mut scrambled = vec![0; block.len()];
            scramble_block(&block, &mut scrambled);
            let mut descrambled = vec![0; block.len()];
            descramble_block(&scrambled, &mut descrambled);
            prop_assert_eq!(descrambled, block);
        }

        #[test]
        fn bits_descramble_to_themselves_five_bits_after_they_scramble(
            bits in prop::collection::vec(any::<bool>(), 0..=8 * MAX_BLOCK_DATA),
        ) {
            let (mut tx, mut rx) = (0x00F, 0x1F0);
            let scrambled: Vec<bool> = bits
                .iter()
                .chain(&[false; 5])
                .map(|&bit| scramble_bit(&mut tx, bit))
                .skip(5)
                .collect();
            let descrambled: Vec<bool> =
                scrambled.into_iter().map(|bit| descramble_bit(&mut rx, bit)).collect();
            prop_assert_eq!(descrambled, bits);
        }

        #[test]
        fn any_register_steps_any_bit_to_a_bit(register in 0..0x200u16, bit in any::<bool>()) {
            let (mut tx, mut rx) = (register, register);
            scramble_bit(&mut tx, bit);
            descramble_bit(&mut rx, bit);
            prop_assert!(tx < 0x200 && rx < 0x200, "the registers stay nine bits: {tx:#x} {rx:#x}");
        }

        #[test]
        fn any_bytes_descramble_to_the_block_that_scrambles_to_them(
            wire in prop::collection::vec(any::<u8>(), 0..=MAX_BLOCK_DATA),
        ) {
            let mut block = vec![0xa5; wire.len()];
            descramble_block(&wire, &mut block);
            let mut scrambled = vec![0; wire.len()];
            scramble_block(&block, &mut scrambled);
            prop_assert_eq!(scrambled, wire);
        }
    }

    fn payload_block(data: &[u8]) -> Vec<u8> {
        let mut block = vec![0u8; data.len()];
        scramble_block(data, &mut block);
        let mut input = vec![0u8; 255 - PAYLOAD_NROOTS];
        let pad = input.len() - data.len();
        input[pad..].copy_from_slice(&block);
        block.extend(RsCodec::new(PAYLOAD_NROOTS, 0, 1).encode(&input));
        block
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn without_the_crc_a_payload_block_read_up_to_8_bytes_longer_is_refused(
            data in prop::collection::vec(any::<u8>(), 1..MAX_BLOCK_DATA - 8),
            extra in prop::collection::vec(any::<u8>(), 0..8),
            last in 1..=u8::MAX,
        ) {
            let rs = RsCodec::new(PAYLOAD_NROOTS, 0, 1);
            let mut block = payload_block(&data);
            block.extend(&extra);
            block.push(last);
            let mut longer = vec![0; data.len() + extra.len() + 1];
            prop_assert_eq!(
                correct_payload(&rs, &block, &mut longer, TrailingCrc::Absent),
                None
            );
        }

        #[test]
        fn a_payload_block_damaged_in_its_last_byte_is_corrected_unless_sent_zero_without_the_crc(
            data in prop::collection::vec(any::<u8>(), 1..MAX_BLOCK_DATA),
            error in 1..=u8::MAX,
        ) {
            let rs = RsCodec::new(PAYLOAD_NROOTS, 0, 1);
            let mut block = payload_block(&data);
            let sent_zero = block.last() == Some(&0);
            *block.last_mut().unwrap() ^= error;
            for crc in [TrailingCrc::Absent, TrailingCrc::Present] {
                let mut decoded = vec![0; data.len()];
                let corrections = correct_payload(&rs, &block, &mut decoded, crc);
                if sent_zero && crc == TrailingCrc::Absent {
                    prop_assert_eq!(corrections, None);
                } else {
                    prop_assert_eq!(corrections, Some(1));
                    prop_assert_eq!(&decoded, &data);
                }
            }
        }

        #[test]
        fn any_damage_corrects_to_the_payload_block_as_many_bytes_away_as_corrected_or_is_refused(
            data in prop::collection::vec(any::<u8>(), 1..=MAX_BLOCK_DATA),
            damage in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..=16),
            crc in prop_oneof![Just(TrailingCrc::Absent), Just(TrailingCrc::Present)],
        ) {
            let rs = RsCodec::new(PAYLOAD_NROOTS, 0, 1);
            let mut wire = payload_block(&data);
            for (at, error) in damage {
                let at = at.index(wire.len());
                wire[at] ^= error;
            }
            let mut decoded = vec![0; wire.len() - PAYLOAD_NROOTS];
            if let Some(corrections) = correct_payload(&rs, &wire, &mut decoded, crc) {
                let sent = payload_block(&decoded);
                let differing = sent.iter().zip(&wire).filter(|(a, b)| a != b).count();
                prop_assert_eq!(differing, corrections);
                prop_assert!(corrections <= PAYLOAD_NROOTS / 2);
            }
        }
    }

    #[test]
    fn an_empty_block_scrambles_to_nothing() {
        let mut scrambled = [];
        scramble_block(&[], &mut scrambled);
        assert_eq!(scrambled, [0u8; 0]);
    }

    // -- Sync word detection --

    #[test]
    fn sync_word_exact_detection() {
        let mut decoder = Il2pDecoder::new(TrailingCrc::Absent);

        // The sync word's 24 bits, MSB first.
        // SYNC_WORD = 0xF15E48 = 0b1111_0001_0101_1110_0100_1000
        let bits = (0..24).rev().map(|i| (SYNC_WORD >> i) & 1 == 1).collect::<Vec<_>>();

        for (idx, &bit) in bits.iter().enumerate() {
            let result = decoder.push_bit(bit).unwrap();
            assert!(result.is_none(), "unexpected frame at bit {idx}");
        }

        // The decoder should now be collecting the header.
        assert!(
            matches!(decoder.candidates.as_slice(), [Candidate { section: Section::Header, .. }]),
            "the decoder is not collecting the header after the sync word"
        );
    }

    #[test]
    fn sync_word_one_bit_error() {
        for flip_pos in 0..24 {
            let mut decoder = Il2pDecoder::new(TrailingCrc::Absent);
            let corrupted = SYNC_WORD ^ (1 << flip_pos);

            let bits = (0..24).rev().map(|i| (corrupted >> i) & 1 == 1).collect::<Vec<_>>();

            for &bit in &bits {
                let _ = decoder.push_bit(bit);
            }

            assert!(
                matches!(
                    decoder.candidates.as_slice(),
                    [Candidate { section: Section::Header, .. }]
                ),
                "failed to detect sync word with bit {flip_pos} flipped"
            );
        }
    }

    #[test]
    fn sync_word_two_bit_error_rejected() {
        // An error of two bits is beyond the maximum distance of 1.
        let mut decoder = Il2pDecoder::new(TrailingCrc::Absent);
        let corrupted = SYNC_WORD ^ 0x03; // flip bits 0 and 1

        let bits = (0..24).rev().map(|i| (corrupted >> i) & 1 == 1).collect::<Vec<_>>();

        for &bit in &bits {
            let _ = decoder.push_bit(bit);
        }

        assert!(decoder.candidates.is_empty(), "should reject sync word with 2-bit error");
    }

    fn hunting(crc: TrailingCrc, word: u32) -> bool {
        let mut decoder = Il2pDecoder::new(crc);
        for i in (0..24).rev() {
            let _ = decoder.push_bit((word >> i) & 1 == 1);
        }
        decoder.candidates.is_empty()
    }

    #[test]
    fn with_the_trailing_crc_a_sync_word_two_bits_off_starts_a_packet() {
        let missed: Vec<(u32, u32)> = (0..24)
            .flat_map(|a| (a + 1..24).map(move |b| (a, b)))
            .filter(|&(a, b)| hunting(TrailingCrc::Present, SYNC_WORD ^ (1 << a) ^ (1 << b)))
            .collect();
        assert_eq!(missed, []);
    }

    #[test]
    fn with_the_trailing_crc_a_sync_word_three_bits_off_starts_nothing() {
        let found: Vec<(u32, u32, u32)> = (0..24)
            .flat_map(|a| (a + 1..24).flat_map(move |b| (b + 1..24).map(move |c| (a, b, c))))
            .filter(|&(a, b, c)| {
                !hunting(TrailingCrc::Present, SYNC_WORD ^ (1 << a) ^ (1 << b) ^ (1 << c))
            })
            .collect();
        assert_eq!(found, []);
    }

    #[test]
    fn without_the_trailing_crc_a_sync_word_two_bits_off_starts_nothing() {
        let found: Vec<(u32, u32)> = (0..24)
            .flat_map(|a| (a + 1..24).map(move |b| (a, b)))
            .filter(|&(a, b)| !hunting(TrailingCrc::Absent, SYNC_WORD ^ (1 << a) ^ (1 << b)))
            .collect();
        assert_eq!(found, []);
    }

    fn polarities_found(crc: TrailingCrc, word: u32) -> Vec<bool> {
        let mut decoder = Il2pDecoder::new(crc);
        for bit in crate::bits::msb_first(&word.to_be_bytes()[1..]) {
            decoder.push_bit(bit).unwrap();
        }
        decoder.candidates.iter().map(|candidate| candidate.inverted).collect()
    }

    #[test]
    fn a_sync_word_starts_a_packet_that_is_not_inverted() {
        assert_eq!(polarities_found(TrailingCrc::Absent, 0b1111_0001_0101_1110_0100_1000), [false]);
    }

    #[test]
    fn an_inverted_sync_word_starts_an_inverted_packet() {
        assert_eq!(polarities_found(TrailingCrc::Absent, 0b0000_1110_1010_0001_1011_0111), [true]);
    }

    #[test]
    fn an_inverted_sync_word_one_bit_off_starts_an_inverted_packet() {
        assert_eq!(polarities_found(TrailingCrc::Absent, 0b0000_1110_1011_0001_1011_0111), [true]);
    }

    #[test]
    fn a_sync_word_two_bits_off_starts_nothing_without_the_trailing_crc() {
        assert_eq!(
            polarities_found(TrailingCrc::Absent, 0b0111_0001_0101_1110_0100_1001),
            [false; 0]
        );
    }

    #[test]
    fn an_inverted_sync_word_two_bits_off_starts_nothing_without_the_trailing_crc() {
        assert_eq!(
            polarities_found(TrailingCrc::Absent, 0b1000_1110_1010_0001_1011_0110),
            [false; 0]
        );
    }

    #[test]
    fn an_inverted_sync_word_two_bits_off_starts_an_inverted_packet_with_the_trailing_crc() {
        assert_eq!(polarities_found(TrailingCrc::Present, 0b1000_1110_1010_0001_1011_0110), [true]);
    }

    #[test]
    fn an_inverted_sync_word_three_bits_off_starts_nothing_with_the_trailing_crc() {
        assert_eq!(
            polarities_found(TrailingCrc::Present, 0b1000_1110_1011_0001_1011_0110),
            [false; 0]
        );
    }

    // -- Scrambler --

    #[test]
    fn scrambler_round_trip() {
        let original = [0x00, 0xFF, 0x55, 0xAA, 0x12, 0x34, 0x56, 0x78];
        let mut scrambled = [0u8; 8];
        scramble_block(&original, &mut scrambled);

        assert_ne!(&scrambled[..], &original[..], "scrambler should modify data");

        let mut recovered = [0u8; 8];
        descramble_block(&scrambled, &mut recovered);

        assert_eq!(&recovered[..], &original[..], "RX descramble should recover original data");
    }

    const I_FRAME_PAYLOAD: [u8; 9] = *b"012345678";
    const I_FRAME_PAYLOAD_SCRAMBLED: [u8; 9] =
        [0x3c, 0x69, 0x9f, 0x0c, 0x75, 0x5a, 0x38, 0xa1, 0x7f];

    #[test]
    fn the_i_frame_payload_on_page_15_of_the_v06_specification_scrambles_as_published() {
        let mut scrambled = [0; 9];
        scramble_block(&I_FRAME_PAYLOAD, &mut scrambled);
        assert_eq!(scrambled, I_FRAME_PAYLOAD_SCRAMBLED);
    }

    #[test]
    fn the_i_frame_payload_on_page_15_of_the_v06_specification_descrambles_as_published() {
        let mut descrambled = [0; 9];
        descramble_block(&I_FRAME_PAYLOAD_SCRAMBLED, &mut descrambled);
        assert_eq!(descrambled, I_FRAME_PAYLOAD);
    }

    #[test]
    fn scrambler_independent_blocks() {
        let data = [0x42; 10];

        let mut out1 = [0u8; 10];
        descramble_block(&data, &mut out1);

        let mut out2 = [0u8; 10];
        descramble_block(&data, &mut out2);

        assert_eq!(out1, out2, "same initial state + same data = same output");
    }

    // -- Block layout computation --

    #[test]
    fn block_layout_zero_payload() {
        assert!(BlockLayout::compute(0).is_none());
    }

    #[test]
    fn block_layout_single_block() {
        // 100 bytes fits in one block.
        let layout = BlockLayout::compute(100).unwrap();
        assert_eq!(layout.large_block_count, 0);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 100);
        assert_eq!(layout.total_wire_bytes(), 100 + PAYLOAD_NROOTS);
    }

    #[test]
    fn block_layout_exact_one_block() {
        // 239 bytes = exactly one full block.
        let layout = BlockLayout::compute(239).unwrap();
        assert_eq!(layout.large_block_count, 0);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 239);
    }

    #[test]
    fn block_layout_two_blocks_even() {
        // 478 = 2 * 239: two equal blocks.
        let layout = BlockLayout::compute(478).unwrap();
        assert_eq!(layout.large_block_count, 0);
        assert_eq!(layout.small_block_count, 2);
        assert_eq!(layout.small_block_size, 239);
        assert_eq!(layout.total_wire_bytes(), 2 * (239 + PAYLOAD_NROOTS));
    }

    #[test]
    fn block_layout_two_blocks_uneven() {
        // block_count = ceil(241/239) = 2
        // small_block_size = 241 / 2 = 120
        // large_block_count = 241 - 2*120 = 1
        // small_block_count = 2 - 1 = 1
        let layout = BlockLayout::compute(241).unwrap();
        assert_eq!(layout.large_block_count, 1);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 120);
        assert_eq!(layout.large_block_size(), 121);
        assert_eq!(layout.total_wire_bytes(), (121 + PAYLOAD_NROOTS) + (120 + PAYLOAD_NROOTS));
    }

    #[test]
    fn block_layout_max_payload() {
        // 1023 bytes: ceil(1023/239) = 5 blocks.
        // small = 1023/5 = 204
        // large_count = 1023 - 5*204 = 1023 - 1020 = 3
        // small_count = 5 - 3 = 2
        let layout = BlockLayout::compute(1023).unwrap();
        assert_eq!(layout.large_block_count, 3);
        assert_eq!(layout.small_block_count, 2);
        assert_eq!(layout.small_block_size, 204);
        assert_eq!(layout.large_block_size(), 205);
        // Verify total data.
        let total_data = layout.large_block_count * layout.large_block_size()
            + layout.small_block_count * layout.small_block_size;
        assert_eq!(total_data, 1023);
    }

    #[test]
    fn block_layout_three_blocks() {
        // 500 bytes: ceil(500/239) = 3 blocks.
        // small = 500/3 = 166
        // large_count = 500 - 3*166 = 500 - 498 = 2
        // small_count = 3 - 2 = 1
        let layout = BlockLayout::compute(500).unwrap();
        assert_eq!(layout.large_block_count, 2);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 166);
        assert_eq!(layout.large_block_size(), 167);
        let total_data = layout.large_block_count * layout.large_block_size()
            + layout.small_block_count * layout.small_block_size;
        assert_eq!(total_data, 500);
    }

    #[test]
    fn a_packet_read_softly_decodes_as_it_was_sent() {
        let payload = b"Test IL2P round-trip";
        let encoded =
            crate::il2p_encode::il2p_encode(payload, TrailingCrc::Absent, FecLevelBit::Clear)
                .unwrap();
        let mut decoder = Il2pDecoder::new(TrailingCrc::Absent);
        let frame = crate::bits::msb_first(&encoded)
            .find_map(|bit| decoder.push_soft(bit, 1.0).unwrap())
            .unwrap();
        assert_eq!((&frame.data[..], frame.rs_corrections), (&payload[..], 0));
    }

    #[test]
    fn a_decoder_says_whether_its_packets_end_with_the_crc() {
        assert_eq!(Il2pDecoder::new(TrailingCrc::Present).crc(), TrailingCrc::Present);
    }
}
