// SPDX-License-Identifier: ISC

use modem_api::{Framing as Wire, Modulation as Mod, SignalReport};

use super::*;

fn heard(modulation: Mod, framing: Wire, rs_corrections: i32) -> modem_api::Frame {
    modem_api::Frame {
        modulation: modulation.into(),
        framing: framing.into(),
        signal: Some(SignalReport { level: 0.5, noise_floor: 0.05, snr_db: 20.0, rs_corrections }),
        ..Default::default()
    }
}

#[test]
fn a_frame_is_reported_with_its_mode_signal_and_corrections() {
    let il2pc = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2pc };
    let expected = Reception {
        mode: Some(il2pc),
        level: 0.5,
        noise_floor: 0.05,
        snr_db: 20.0,
        corrected: Some(3),
    };
    assert_eq!(reception(&heard(Mod::G3ruh9600, Wire::Il2pc, 3)), Some(expected));
}

#[test]
fn only_a_framing_that_corrects_errors_says_how_many_it_corrected() {
    for (framing, corrections, corrected) in [
        (Wire::Hdlc, 0, None),
        (Wire::Ieee802154, 0, None),
        (Wire::Unknown, 2, None),
        (Wire::Fx25, 0, Some(0)),
        (Wire::Il2p, 7, Some(7)),
        (Wire::Il2pc, 1, Some(1)),
        (Wire::Il2p, -1, None),
    ] {
        let reception = reception(&heard(Mod::Afsk1200, framing, corrections)).unwrap();
        assert_eq!(reception.corrected, corrected, "{framing:?}");
    }
}

#[test]
fn a_mode_the_modem_does_not_wholly_name_is_absent_and_so_is_a_reception_with_no_report() {
    for (modulation, framing) in [(Mod::Unknown, Wire::Hdlc), (Mod::Qpsk, Wire::Unknown)] {
        assert_eq!(reception(&heard(modulation, framing, 0)).unwrap().mode, None);
    }
    let silent = modem_api::Frame { signal: None, ..heard(Mod::Afsk1200, Wire::Hdlc, 0) };
    assert_eq!(reception(&silent), None);
}

#[test]
fn the_modem_is_asked_for_a_mode_by_the_number_it_gives_the_name() {
    let modulations = [
        (Modulation::Afsk1200, 1),
        (Modulation::G3ruh9600, 2),
        (Modulation::Qpsk, 3),
        (Modulation::Oqpsk, 4),
    ];
    for (asked, number) in modulations {
        assert_eq!(modulation(asked) as i32, number, "{asked}");
    }
    let framings = [
        (Framing::Hdlc, 1),
        (Framing::Fx25, 2),
        (Framing::Il2p, 3),
        (Framing::Ieee802154, 4),
        (Framing::Il2pc, 5),
    ];
    for (asked, number) in framings {
        assert_eq!(framing(asked) as i32, number, "{asked}");
    }
}

#[test]
fn a_mode_is_the_modem_s_of_the_same_name() {
    for (modulation, framing, name) in [
        (Mod::Afsk1200, Wire::Hdlc, "AFSK1200 HDLC"),
        (Mod::G3ruh9600, Wire::Fx25, "G3RUH9600 FX25"),
        (Mod::Qpsk, Wire::Il2p, "QPSK IL2P"),
        (Mod::Oqpsk, Wire::Il2pc, "OQPSK IL2PC"),
        (Mod::Oqpsk, Wire::Ieee802154, "OQPSK IEEE802154"),
    ] {
        assert_eq!(mode(modulation, framing).unwrap().to_string(), name);
    }
}

#[test]
fn a_channel_lists_each_modulation_with_each_framing_it_can_go_with_once() {
    let channel = modem_api::ChannelInfo {
        modulations: vec![Mod::Afsk1200.into(), Mod::Oqpsk.into(), Mod::Afsk1200.into(), 99],
        framing: vec![Wire::Il2p.into(), Wire::Ieee802154.into(), 0],
        ..Default::default()
    };
    let listed: Vec<String> = listed(&channel).iter().map(ToString::to_string).collect();
    assert_eq!(listed, ["AFSK1200 IL2P", "OQPSK IL2P", "OQPSK IEEE802154"]);
}
