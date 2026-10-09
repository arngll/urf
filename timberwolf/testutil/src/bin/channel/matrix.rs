// SPDX-License-Identifier: ISC

use serde_json::{Value, json};
use std::collections::BTreeMap;
use twmodem::psk::{Mode, coding::Code};

#[derive(Clone, Copy)]
pub enum Modem {
    Afsk,
    G3ruh,
    Psk { mode: Mode, rate: u32 },
    Dsss,
}

impl Modem {
    pub fn iq(self) -> bool {
        matches!(self, Self::Psk { .. } | Self::Dsss)
    }

    pub fn name(self) -> String {
        match self {
            Self::Afsk => "afsk1200".into(),
            Self::G3ruh => "g3ruh9600".into(),
            Self::Dsss => "oqpsk-dsss16000".into(),
            Self::Psk { mode, rate } => format!(
                "{}{rate}",
                match mode {
                    Mode::Bpsk => "bpsk",
                    Mode::Qpsk => "qpsk",
                    Mode::Oqpsk => "oqpsk",
                }
            ),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Framing {
    Hdlc,
    Fx25,
    Il2p,
    Ieee802154,
}

impl Framing {
    pub fn name(self) -> &'static str {
        match self {
            Self::Hdlc => "hdlc",
            Self::Fx25 => "fx25",
            Self::Il2p => "il2p",
            Self::Ieee802154 => "ieee802154",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Profile {
    pub modem: Modem,
    pub framing: Framing,
    pub coding: Code,
}

impl Profile {
    pub fn coding_name(self) -> &'static str {
        match self.coding {
            Code::None => "none",
            Code::ViterbiK7 => "viterbi-k7",
            Code::LdpcTc512 => "ldpc-tc512",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Case {
    pub profile: Profile,
    pub snr_db: Option<i32>,
    pub frequency_hz: i32,
    pub drift_ppm: i32,
    pub deemphasis: bool,
    pub phase: bool,
}

impl Case {
    pub fn turned(self) -> Self {
        Self {
            phase: self.phase || self.profile.modem.iq(),
            ..self
        }
    }

    pub fn parameters(self) -> Value {
        json!({
            "modem":self.profile.modem.name(), "coding":self.profile.coding_name(),
            "framing":self.profile.framing.name(), "sample_rate":48000,
            "snr_db":self.snr_db, "frequency_hz":self.frequency_hz,
            "drift_ppm":self.drift_ppm, "deemphasis":self.deemphasis,
            "phase":self.phase,
        })
    }
}

fn profiles() -> Vec<Profile> {
    let mut result = Vec::new();
    for framing in [Framing::Hdlc, Framing::Fx25, Framing::Il2p] {
        for modem in [Modem::Afsk, Modem::G3ruh] {
            result.push(Profile {
                modem,
                framing,
                coding: Code::None,
            });
        }
        for mode in [Mode::Qpsk, Mode::Oqpsk] {
            for rate in [1600, 16000] {
                for coding in [Code::None, Code::ViterbiK7, Code::LdpcTc512] {
                    result.push(Profile {
                        modem: Modem::Psk { mode, rate },
                        framing,
                        coding,
                    });
                }
            }
        }
    }
    result.push(Profile {
        modem: Modem::Dsss,
        framing: Framing::Ieee802154,
        coding: Code::None,
    });
    result
}

pub fn cases() -> BTreeMap<String, Case> {
    let mut result = BTreeMap::new();
    for profile in profiles() {
        let prefix = format!(
            "{}/{}/{}",
            profile.modem.name(),
            profile.coding_name(),
            profile.framing.name()
        );
        let clean = Case {
            profile,
            snr_db: None,
            frequency_hz: 0,
            drift_ppm: 0,
            deemphasis: false,
            phase: false,
        };
        result.insert(format!("{prefix}/clean"), clean);
        insert_phase(&mut result, &prefix, clean);
        for snr in [-6, 0, 6, 12, 18] {
            for (name, frequency_hz, drift_ppm) in [
                ("noise", 0, 0),
                ("frequency", 25, 0),
                ("drift", 0, 100),
                ("combined", -25, -100),
            ] {
                result.insert(
                    format!("{prefix}/{name}/{snr}"),
                    Case {
                        snr_db: Some(snr),
                        frequency_hz,
                        drift_ppm,
                        ..clean
                    },
                );
            }
            if matches!(profile.modem, Modem::Afsk) {
                result.insert(
                    format!("{prefix}/deemphasis/{snr}"),
                    Case {
                        snr_db: Some(snr),
                        deemphasis: true,
                        ..clean
                    },
                );
            }
        }
    }
    result
}

fn insert_phase(result: &mut BTreeMap<String, Case>, prefix: &str, clean: Case) {
    if !clean.profile.modem.iq() {
        return;
    }
    let turned = Case {
        phase: true,
        ..clean
    };
    result.insert(format!("{prefix}/phase/clean"), turned);
    for snr in [-6, 0, 6, 12, 18] {
        result.insert(
            format!("{prefix}/phase/{snr}"),
            Case {
                snr_db: Some(snr),
                ..turned
            },
        );
    }
}
