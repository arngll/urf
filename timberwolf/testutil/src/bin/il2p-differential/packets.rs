// SPDX-License-Identifier: MIT

//! Seeded random AX.25 packets, labeled by how IL2P encoders treat them.

use rand_chacha::{
    ChaCha8Rng,
    rand_core::{RngCore, SeedableRng},
};

/// Maximum AX.25 bytes a Type 0 header can carry.
const TYPE_0_MAX: usize = 1023;

/// PIDs both encoders translate.
const SENT_PIDS: [u8; 9] = [0x01, 0x06, 0x07, 0x08, 0xcc, 0xcd, 0xce, 0xcf, 0xf0];

/// PIDs il2p-test translates and timberwolf sends as Type 0.
const DISPUTED_PIDS: [u8; 5] = [0x10, 0xc3, 0xc4, 0xca, 0xcb];

/// PIDs neither encoder translates.
const FOREIGN_PIDS: [u8; 5] = [0x00, 0x02, 0x20, 0x05, 0xff];

/// U-frame control bytes, P/F clear, that Type 1 headers can carry.
const OPCODES: [u8; 7] = [0x2f, 0x43, 0x0f, 0x63, 0x87, 0xaf, 0xe3];

/// U-frame control bytes, P/F clear, that Type 1 headers cannot carry,
/// SABME first.
const FOREIGN_OPCODES: [u8; 5] = [0x6f, 0x07, 0x0b, 0x27, 0x4f];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Class {
    /// Both encoders send Type 1.
    Translatable,
    /// UI frames, which both encoders send as Type 1.
    Ui,
    /// Both encoders send Type 0.
    Untranslatable,
    /// il2p-test sends Type 1 and timberwolf Type 0.
    Disputed,
}

pub(crate) const CLASSES: [Class; 4] = [
    Class::Translatable,
    Class::Ui,
    Class::Untranslatable,
    Class::Disputed,
];

pub(crate) struct Packets {
    rng: ChaCha8Rng,
    /// Information bytes in every packet, or `None` for random counts.
    info: Option<usize>,
}

impl Packets {
    pub(crate) fn new(seed: u64, info: Option<usize>) -> Self {
        Self {
            rng: ChaCha8Rng::seed_from_u64(seed),
            info,
        }
    }

    pub(crate) fn rng(&mut self) -> &mut ChaCha8Rng {
        &mut self.rng
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.rng.next_u64() % bound as u64) as usize
    }

    fn pick<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[self.below(choices.len())]
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.rng.fill_bytes(&mut bytes);
        bytes
    }

    fn callsign(&mut self) -> Vec<u8> {
        const CHARACTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let length = 1 + self.below(6);
        (0..6)
            .map(|index| {
                if index < length {
                    self.pick(CHARACTERS)
                } else {
                    b' '
                }
            })
            .map(|ch| ch << 1)
            .collect()
    }

    /// A SIXBIT callsign that Dire Wolf would not decode unchanged.
    fn sixbit_callsign(&mut self) -> Vec<u8> {
        loop {
            let characters: Vec<u8> = (0..6).map(|_| 0x20 + self.below(0x40) as u8).collect();
            let length = characters
                .iter()
                .take_while(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit())
                .count();
            if length == 0 || characters[length..].iter().any(|&ch| ch != b' ') {
                return characters.into_iter().map(|ch| ch << 1).collect();
            }
        }
    }

    fn addresses(&mut self, command: bool) -> Vec<u8> {
        let mut addresses = self.callsign();
        addresses.push(0x60 | (self.below(16) as u8) << 1 | u8::from(command) << 7);
        addresses.extend(self.callsign());
        addresses.push(0x61 | (self.below(16) as u8) << 1 | u8::from(!command) << 7);
        addresses
    }

    fn pf(&mut self) -> u8 {
        (self.below(2) as u8) << 4
    }

    /// An AX.25 control byte and PID from `pids` for I- and UI-frames.
    fn control(&mut self, ui_only: bool, pids: &[u8]) -> (u8, Option<u8>) {
        match if ui_only { 3 } else { self.below(4) } {
            0 => ((self.rng.next_u32() as u8) & 0xfe, Some(self.pick(pids))),
            1 => (((self.rng.next_u32() as u8) & 0xfc) | 1, None),
            2 => (self.pick(&OPCODES) | self.pf(), None),
            _ => (0x03 | self.pf(), Some(self.pick(pids))),
        }
    }

    fn packet(
        &mut self,
        addresses: Vec<u8>,
        control: u8,
        pid: Option<u8>,
        limit: usize,
    ) -> Vec<u8> {
        let mut packet = addresses;
        packet.push(control);
        packet.extend(pid);
        let room = limit - packet.len();
        let info = self
            .info
            .map_or_else(|| self.below(room + 1), |info| info.min(room));
        packet.extend(self.bytes(info));
        packet
    }

    fn translatable(&mut self, ui_only: bool, pids: &[u8], limit: usize) -> Vec<u8> {
        let (control, pid) = self.control(ui_only, pids);
        let command = control & 1 == 0 || self.below(2) == 1;
        let addresses = self.addresses(command);
        self.packet(addresses, control, pid, limit)
    }

    fn untranslatable(&mut self) -> Vec<u8> {
        let command = self.below(2) == 1;
        let mut addresses = self.addresses(command);
        let (control, pid) = self.control(false, &SENT_PIDS);
        let (control, pid) = match self.below(8) {
            0 => {
                addresses[13] &= 0xfe;
                addresses.extend(self.callsign());
                addresses.push(0x61 | (self.below(16) as u8) << 1);
                (control, pid)
            }
            1 => {
                let index = self.pick(&[0, 1, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12]);
                addresses[index] = (b'a' + self.below(26) as u8) << 1;
                (control, pid)
            }
            2 => (0x03 | self.pf(), Some(self.pick(&FOREIGN_PIDS))),
            3 => (self.pick(&FOREIGN_OPCODES) | self.pf(), None),
            4 => {
                addresses[self.pick(&[6, 13])] &= 0x9f;
                (control, pid)
            }
            5 => {
                addresses[6] ^= 0x80;
                (control, pid)
            }
            6 => {
                let count = self.info.map_or_else(
                    || 1 + self.below(TYPE_0_MAX),
                    |info| (16 + info).min(TYPE_0_MAX),
                );
                return self.bytes(count);
            }
            _ => (
                ((self.rng.next_u32() as u8) & 0xfe),
                Some(self.pick(&FOREIGN_PIDS)),
            ),
        };
        self.packet(addresses, control, pid, TYPE_0_MAX)
    }

    fn disputed(&mut self) -> Vec<u8> {
        if self.below(2) == 0 {
            let ui_only = self.below(2) == 0;
            loop {
                let packet = self.translatable(ui_only, &DISPUTED_PIDS, TYPE_0_MAX);
                if packet[14] & 1 == 0 || packet[14] & 0xef == 0x03 {
                    return packet;
                }
            }
        }
        let mut packet = self.translatable(false, &SENT_PIDS, TYPE_0_MAX);
        let start = self.pick(&[0, 7]);
        packet.splice(start..start + 6, self.sixbit_callsign());
        packet
    }

    pub(crate) fn generate(&mut self, class: Class) -> Vec<u8> {
        match class {
            Class::Translatable => self.translatable(false, &SENT_PIDS, TYPE_0_MAX + 16),
            Class::Ui => self.translatable(true, &SENT_PIDS, TYPE_0_MAX + 16),
            Class::Untranslatable => self.untranslatable(),
            Class::Disputed => self.disputed(),
        }
    }
}
