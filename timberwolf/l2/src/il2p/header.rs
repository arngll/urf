// SPDX-License-Identifier: MIT

use super::{HEADER_DATA_BYTES, Il2pError};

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
    bytes
        .iter()
        .fold(0, |value, byte| (value << 1) | ((byte >> bit) & 1))
}

fn address(encoded: &[u8], ssid: u8) -> Result<[u8; 7], Il2pError> {
    let mut result = [0; 7];
    let mut padding = false;
    let mut characters = 0;
    for (target, byte) in result.iter_mut().zip(encoded) {
        let ch = (byte & 0x3f) + 0x20;
        if ch == b' ' {
            padding = true;
        } else if padding || !(ch.is_ascii_uppercase() || ch.is_ascii_digit()) {
            return Err(Il2pError::InvalidHeader);
        } else {
            characters += 1;
        }
        *target = ch << 1;
    }
    if characters == 0 {
        return Err(Il2pError::InvalidHeader);
    }
    result[6] = 0x60 | (ssid << 1);
    Ok(result)
}

fn control(pid: u8, ui: bool, code: u8) -> Result<(u8, bool, Option<u8>), Il2pError> {
    let pf = (code & 0x40) >> 2;
    let command = code & 4 != 0;
    if pid == 0 && !ui {
        return Ok((
            1 | ((code & 3) << 2) | ((code & 0x38) << 2) | pf,
            command,
            None,
        ));
    }
    if pid == 1 && !ui && code & 3 == 0 {
        let opcodes = [0x2f, 0x43, 0x0f, 0x63, 0x87, 0x03, 0xaf, 0xe3];
        let opcode = opcodes[usize::from((code >> 3) & 7)];
        if opcode == 0x03 {
            return Err(Il2pError::InvalidHeader);
        }
        return Ok((opcode | pf, command, None));
    }
    let protocol = match pid {
        2 => 0x20,
        3 => 0x01,
        4 => 0x06,
        5 => 0x07,
        6 => 0x08,
        11 => 0xcc,
        12 => 0xcd,
        13 => 0xce,
        14 => 0xcf,
        15 => 0xf0,
        _ => return Err(Il2pError::InvalidHeader),
    };
    if ui {
        if code & 0x3b != 0x28 {
            return Err(Il2pError::InvalidHeader);
        }
        Ok((0x03 | pf, command, Some(protocol)))
    } else {
        Ok((
            ((code & 0x38) << 2) | ((code & 7) << 1) | pf,
            true,
            Some(protocol),
        ))
    }
}

fn translated(header: &[u8; HEADER_DATA_BYTES]) -> Result<Translated, Il2pError> {
    let (control, command, pid) = control(
        field(&header[1..5], 6),
        header[0] & 0x40 != 0,
        field(&header[5..12], 6),
    )?;
    let mut destination = address(&header[..6], header[12] >> 4)?;
    let mut source = address(&header[6..12], header[12] & 15)?;
    destination[6] |= u8::from(command) << 7;
    source[6] |= (u8::from(!command) << 7) | 1;
    let mut addresses = [0; 14];
    addresses[..7].copy_from_slice(&destination);
    addresses[7..].copy_from_slice(&source);
    Ok(Translated {
        addresses,
        control,
        pid,
    })
}

pub(super) fn parse(header: &[u8; HEADER_DATA_BYTES]) -> Result<HeaderInfo, Il2pError> {
    let payload_byte_count = header[2..12]
        .iter()
        .fold(0usize, |count, byte| (count << 1) | usize::from(byte >> 7));
    let translated = if header[1] & 0x80 != 0 {
        Some(translated(header)?)
    } else {
        if payload_byte_count == 0
            || header[..12].iter().any(|byte| byte & 0x7f != 0)
            || header[12] != 0
        {
            return Err(Il2pError::InvalidHeader);
        }
        None
    };
    Ok(HeaderInfo {
        payload_byte_count,
        translated,
    })
}
