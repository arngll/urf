// SPDX-License-Identifier: ISC

use super::{FecLevelBit, HEADER_DATA_BYTES, Il2pError, TrailingCrc};

/// AX.25 U-frame control bytes with P/F clear, indexed by IL2P opcode.
const OPCODES: [u8; 8] = [0x2f, 0x43, 0x0f, 0x63, 0x87, 0x03, 0xaf, 0xe3];

/// The IL2P opcode for the UI frame, the only U-frame that has a PID.
const UI_OPCODE: u8 = 5;

/// AX.25 PIDs indexed by IL2P PID, as il2p-test decodes them.  IL2P PIDs 0
/// and 1 mark S-frames and U-frames, which have no PID byte.
const PIDS: [Option<u8>; 16] = [
    None,
    None,
    Some(0x10),
    Some(0x01),
    Some(0x06),
    Some(0x07),
    Some(0x08),
    Some(0xc3),
    Some(0xc4),
    Some(0xca),
    Some(0xcb),
    Some(0xcc),
    Some(0xcd),
    Some(0xce),
    Some(0xcf),
    Some(0xf0),
];

/// The IL2P PIDs that the encoder sends, which are those that il2p-test and
/// Dire Wolf both decode to the same AX.25 PID.
const SENT_PIDS: [u8; 9] = [3, 4, 5, 6, 11, 12, 13, 14, 15];

#[derive(Debug, Clone, Copy)]
pub(super) struct HeaderInfo {
    pub(super) payload_byte_count: usize,
    translated: Option<Translated>,
}

#[derive(Debug, Clone, Copy)]
struct Translated {
    addresses: [u8; 14],
    control: u8,
    pid: Option<u8>,
}

impl HeaderInfo {
    pub(super) fn prefix(self) -> Vec<u8> {
        let Some(header) = self.translated else {
            return Vec::new();
        };
        let mut bytes = header.addresses.to_vec();
        bytes.push(header.control);
        bytes.extend(header.pid);
        bytes
    }
}

fn field(bytes: &[u8], bit: u8) -> u8 {
    bytes.iter().fold(0, |value, byte| (value << 1) | ((byte >> bit) & 1))
}

fn set_field(bytes: &mut [u8], bit: u8, value: usize) {
    for (shift, byte) in bytes.iter_mut().rev().enumerate() {
        *byte |= u8::from((value >> shift) & 1 == 1) << bit;
    }
}

fn address(encoded: &[u8], ssid: u8) -> [u8; 7] {
    let mut result = [0x60 | (ssid << 1); 7];
    for (target, byte) in result.iter_mut().zip(encoded) {
        *target = ((byte & 0x3f) + 0x20) << 1;
    }
    result
}

fn control(pid: u8, ui: bool, code: u8) -> Result<(u8, bool, Option<u8>), Il2pError> {
    let pf = (code & 0x40) >> 2;
    let command = code & 4 != 0;
    if pid == 0 && !ui {
        return Ok((1 | ((code & 3) << 2) | ((code & 0x38) << 2) | pf, command, None));
    }
    if pid == 1 && !ui && code & 3 == 0 {
        let opcode = (code >> 3) & 7;
        if opcode == UI_OPCODE {
            return Err(Il2pError::InvalidHeader);
        }
        return Ok((OPCODES[usize::from(opcode)] | pf, command, None));
    }
    let protocol = PIDS[usize::from(pid)].ok_or(Il2pError::InvalidHeader)?;
    if ui {
        if code & 0x3b != UI_OPCODE << 3 {
            return Err(Il2pError::InvalidHeader);
        }
        Ok((0x03 | pf, command, Some(protocol)))
    } else {
        Ok((((code & 0x38) << 2) | ((code & 7) << 1) | pf, true, Some(protocol)))
    }
}

fn translated(header: &[u8; HEADER_DATA_BYTES]) -> Result<Translated, Il2pError> {
    let (control, command, pid) =
        control(field(&header[1..5], 6), header[0] & 0x40 != 0, field(&header[5..12], 6))?;
    let mut destination = address(&header[..6], header[12] >> 4);
    let mut source = address(&header[6..12], header[12] & 15);
    destination[6] |= u8::from(command) << 7;
    source[6] |= (u8::from(!command) << 7) | 1;
    let mut addresses = [0; 14];
    addresses[..7].copy_from_slice(&destination);
    addresses[7..].copy_from_slice(&source);
    Ok(Translated { addresses, control, pid })
}

/// Returns whether a Type 0 header is valid.  It carries only the byte
/// count, which must be nonzero.
///
/// il2p-test reads nothing else in the header.  This function also ignores
/// the other bits if the packet has a trailing CRC, which will confirm the
/// corrected packet.  If there is no trailing CRC, they must be zero.
fn transparent(header: &[u8; HEADER_DATA_BYTES], count: usize, crc: TrailingCrc) -> bool {
    let reserved_clear = header[..12].iter().all(|byte| byte & 0x7f == 0) && header[12] == 0;
    count > 0 && (crc == TrailingCrc::Present || reserved_clear)
}

pub(super) fn parse(
    header: &[u8; HEADER_DATA_BYTES],
    crc: TrailingCrc,
) -> Result<HeaderInfo, Il2pError> {
    let payload_byte_count =
        header[2..12].iter().fold(0usize, |count, byte| (count << 1) | usize::from(byte >> 7));
    let translated = if header[1] & 0x80 != 0 {
        Some(translated(header)?)
    } else if transparent(header, payload_byte_count, crc) {
        None
    } else {
        return Err(Il2pError::InvalidHeader);
    };
    Ok(HeaderInfo { payload_byte_count, translated })
}

/// The Type 1 fields that encode an AX.25 control byte and PID.
struct Control {
    ui: bool,
    pid: u8,
    code: u8,
    /// Number of AX.25 header bytes that these fields replace: addresses,
    /// control and PID.
    length: usize,
}

fn pid_code(pid: Option<u8>) -> Option<u8> {
    let pid = pid?;
    SENT_PIDS.into_iter().find(|&code| PIDS[usize::from(code)] == Some(pid))
}

fn translate_control(control: u8, command: bool, pid: Option<u8>) -> Option<Control> {
    let pf = (control & 0x10) << 2;
    let nr = (control >> 5) << 3;
    let c = u8::from(command) << 2;
    if control & 1 == 0 {
        let pid = pid_code(pid).filter(|_| command)?;
        let code = pf | nr | ((control >> 1) & 7);
        return Some(Control { ui: false, pid, code, length: 16 });
    }
    if control & 3 == 1 {
        let code = pf | nr | c | ((control >> 2) & 3);
        return Some(Control { ui: false, pid: 0, code, length: 15 });
    }
    let opcode = OPCODES.iter().position(|&opcode| opcode == control & 0xef)? as u8;
    let code = pf | (opcode << 3) | c;
    if opcode == UI_OPCODE {
        Some(Control { ui: true, pid: pid_code(pid)?, code, length: 16 })
    } else {
        Some(Control { ui: false, pid: 1, code, length: 15 })
    }
}

/// Converts a callsign to SIXBIT if every known decoder would read it back
/// unchanged.  That requires uppercase letters and digits, followed only by
/// padding spaces.
fn callsign(shifted: &[u8]) -> Option<[u8; 6]> {
    let characters = shifted.iter().map(|byte| byte >> 1);
    let length =
        characters.clone().take_while(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit()).count();
    let padded = characters.skip(length).all(|ch| ch == b' ');
    (length > 0 && padded).then(|| std::array::from_fn(|index| (shifted[index] >> 1) - 0x20))
}

/// Returns the callsign and SSID bytes of a Type 1 header, and the C bit,
/// for an AX.25 header with two addresses.  Returns `None` if the decoder
/// would not reconstruct the addresses unchanged.
fn translate_addresses(addresses: &[u8; 14]) -> Option<([u8; HEADER_DATA_BYTES], bool)> {
    let (destination, source) = (addresses[6], addresses[13]);
    let command = destination & 0x80 != 0;
    let well_formed = addresses[..13].iter().all(|byte| byte & 1 == 0)
        && source & 0x61 == 0x61
        && destination & 0x60 == 0x60
        && command == (source & 0x80 == 0);
    if !well_formed {
        return None;
    }
    let mut header = [0; HEADER_DATA_BYTES];
    header[..6].copy_from_slice(&callsign(&addresses[..6])?);
    header[6..12].copy_from_slice(&callsign(&addresses[7..13])?);
    header[12] = (((destination >> 1) & 15) << 4) | ((source >> 1) & 15);
    Some((header, command))
}

fn translate(packet: &[u8]) -> Option<([u8; HEADER_DATA_BYTES], usize)> {
    let (addresses, rest) = packet.split_first_chunk::<14>()?;
    let (&control, rest) = rest.split_first()?;
    let (mut header, command) = translate_addresses(addresses)?;
    let control = translate_control(control, command, rest.first().copied())?;
    header[0] |= u8::from(control.ui) << 6;
    header[1] |= 0x80;
    set_field(&mut header[1..5], 6, control.pid.into());
    set_field(&mut header[5..12], 6, control.code.into());
    Some((header, control.length))
}

/// Returns the header data bytes for `packet`, and the bytes that its
/// payload blocks must carry.  The header is Type 1 if every known decoder
/// reconstructs the packet unchanged from the translation, and Type 0
/// otherwise.
pub(crate) fn encode(
    packet: &[u8],
    fec_level_bit: FecLevelBit,
) -> ([u8; HEADER_DATA_BYTES], &[u8]) {
    let (mut header, payload) = translate(packet)
        .map_or(([0; HEADER_DATA_BYTES], packet), |(header, length)| (header, &packet[length..]));
    set_field(&mut header[2..12], 7, payload.len());
    if fec_level_bit == FecLevelBit::Set {
        header[0] |= 0x80;
    }
    (header, payload)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::il2p::MAX_PAYLOAD_BYTES;

    #[test]
    fn a_ui_opcode_in_a_numbered_frames_control_is_no_header() {
        assert!(matches!(control(1, false, UI_OPCODE << 3), Err(Il2pError::InvalidHeader)));
    }

    #[test]
    fn a_control_code_is_the_ax25_control_byte_it_stands_for() {
        assert_eq!(control(0, false, 0x45).ok(), Some((0x15, true, None)));
        assert_eq!(control(1, false, 0x08).ok(), Some((0x43, false, None)));
        assert_eq!(control(15, true, 0x68).ok(), Some((0x13, false, Some(0xf0))));
        assert_eq!(control(15, false, 0x5d).ok(), Some((0x7a, true, Some(0xf0))));
    }

    #[test]
    fn a_ui_frame_with_no_pid_or_another_opcode_is_no_header() {
        assert!(matches!(control(0, true, 0x28), Err(Il2pError::InvalidHeader)));
        assert!(matches!(control(15, true, 0x00), Err(Il2pError::InvalidHeader)));
    }

    const UI_PACKET: [u8; 16] = [
        0x86, 0xa2, 0x40, 0x40, 0x40, 0x40, 0x60, 0x96, 0x96, 0x68, 0x90, 0x8a, 0x94, 0xff, 0x03,
        0xf0,
    ];

    fn edited(edits: &[(usize, u8)]) -> [u8; 16] {
        let mut packet = UI_PACKET;
        for &(index, value) in edits {
            packet[index] = value;
        }
        packet
    }

    #[test]
    fn a_ui_packet_with_two_addresses_is_translated_whole() {
        assert_eq!(encode(&UI_PACKET, FecLevelBit::Clear).1, [0u8; 0]);
    }

    #[test]
    fn a_blank_destination_callsign_is_sent_untranslated() {
        let packet = edited(&[(0, 0x40), (1, 0x40)]);
        assert_eq!(encode(&packet, FecLevelBit::Clear).1, packet);
    }

    #[test]
    fn a_source_that_is_not_the_last_address_is_sent_untranslated() {
        let packet = edited(&[(13, 0xfe)]);
        assert_eq!(encode(&packet, FecLevelBit::Clear).1, packet);
    }

    #[test]
    fn a_destination_marked_as_the_last_address_is_sent_untranslated() {
        let packet = edited(&[(6, 0x61)]);
        assert_eq!(encode(&packet, FecLevelBit::Clear).1, packet);
    }

    const CRCS: [TrailingCrc; 2] = [TrailingCrc::Present, TrailingCrc::Absent];

    #[test]
    fn a_ui_packet_encodes_to_its_type_1_header_and_parses_back() {
        let packet = [&UI_PACKET[..], b"hi"].concat();
        let (header, payload) = encode(&packet, FecLevelBit::Clear);
        assert_eq!(
            header,
            [0x63, 0xf1, 0x40, 0x40, 0x40, 0x00, 0x6b, 0x2b, 0x54, 0x28, 0xa5, 0x2a, 0x0f]
        );
        assert_eq!(payload, b"hi");
        for crc in CRCS {
            let info = parse(&header, crc).unwrap();
            assert_eq!(info.payload_byte_count, 2);
            assert_eq!(info.prefix(), UI_PACKET);
        }
    }

    #[test]
    fn a_packet_too_short_to_translate_encodes_to_a_type_0_header_and_parses_back() {
        let (header, payload) = encode(&[0x01], FecLevelBit::Clear);
        assert_eq!(
            header,
            [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00]
        );
        assert_eq!(payload, [0x01]);
        for crc in CRCS {
            let info = parse(&header, crc).unwrap();
            assert_eq!(info.payload_byte_count, 1);
            assert_eq!(info.prefix(), Vec::<u8>::new());
        }
    }

    #[test]
    fn a_type_1_header_with_the_fec_level_bit_set_parses_to_the_same_packet() {
        let packet = [&UI_PACKET[..], b"hi"].concat();
        let (header, payload) = encode(&packet, FecLevelBit::Set);
        assert_eq!(
            header,
            [0xe3, 0xf1, 0x40, 0x40, 0x40, 0x00, 0x6b, 0x2b, 0x54, 0x28, 0xa5, 0x2a, 0x0f]
        );
        assert_eq!(payload, b"hi");
        for crc in CRCS {
            let info = parse(&header, crc).unwrap();
            assert_eq!(info.payload_byte_count, 2);
            assert_eq!(info.prefix(), UI_PACKET);
        }
    }

    #[test]
    fn a_type_0_header_with_the_fec_level_bit_set_parses_with_and_without_a_trailing_crc() {
        let (header, payload) = encode(&[0x01], FecLevelBit::Set);
        assert_eq!(
            header,
            [0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00]
        );
        assert_eq!(payload, [0x01]);
        for crc in CRCS {
            let info = parse(&header, crc).unwrap();
            assert_eq!(info.payload_byte_count, 1);
            assert_eq!(info.prefix(), Vec::<u8>::new());
        }
    }

    #[test]
    fn a_type_0_header_with_a_reserved_bit_set_parses_only_with_a_trailing_crc() {
        let header = [0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00];
        assert!(matches!(parse(&header, TrailingCrc::Absent), Err(Il2pError::InvalidHeader)));
        let info = parse(&header, TrailingCrc::Present).unwrap();
        assert_eq!(info.payload_byte_count, 1);
        assert_eq!(info.prefix(), Vec::<u8>::new());
    }

    fn callsign() -> impl Strategy<Value = Vec<u8>> {
        "[A-Z0-9]{1,6}".prop_map(|call| format!("{call:<6}").bytes().map(|ch| ch << 1).collect())
    }

    fn pid() -> impl Strategy<Value = u8> {
        prop_oneof![
            prop::sample::select(PIDS.iter().flatten().copied().collect::<Vec<u8>>()),
            any::<u8>(),
        ]
    }

    fn two_address_packet() -> impl Strategy<Value = Vec<u8>> {
        (
            (callsign(), 0..16u8, callsign(), 0..16u8, any::<bool>()),
            (any::<u8>(), pid(), prop::collection::vec(any::<u8>(), 0..=64)),
        )
            .prop_map(
                |(
                    (destination, destination_ssid, source, source_ssid, command),
                    (control, pid, info),
                )| {
                    let mut packet = destination;
                    packet.push(0x60 | destination_ssid << 1 | u8::from(command) << 7);
                    packet.extend(source);
                    packet.push(0x61 | source_ssid << 1 | u8::from(!command) << 7);
                    packet.push(control);
                    packet.push(pid);
                    packet.extend(info);
                    packet
                },
            )
    }

    fn packet() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![two_address_packet(), prop::collection::vec(any::<u8>(), 1..=64),]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_header_parses_back_to_the_packet_it_was_encoded_from(
            packet in packet(),
            fec_level_bit in prop_oneof![Just(FecLevelBit::Clear), Just(FecLevelBit::Set)],
        ) {
            let (header, payload) = encode(&packet, fec_level_bit);
            for crc in CRCS {
                let info = parse(&header, crc).expect("an encoded header parses");
                prop_assert_eq!(info.payload_byte_count, payload.len());
                prop_assert_eq!([info.prefix(), payload.to_vec()].concat(), &packet[..]);
            }
        }

        #[test]
        fn any_header_parses_or_is_refused(header in any::<[u8; HEADER_DATA_BYTES]>()) {
            for crc in CRCS {
                if let Ok(info) = parse(&header, crc) {
                    prop_assert!(info.payload_byte_count <= MAX_PAYLOAD_BYTES);
                    let expected: &[usize] = if header[1] & 0x80 == 0 { &[0] } else { &[15, 16] };
                    prop_assert!(expected.contains(&info.prefix().len()));
                }
            }
        }
    }
}
