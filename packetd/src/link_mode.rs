// SPDX-License-Identifier: ISC

use urf::wire::link::{Framing, Mode, Modulation, Reception};

fn modulation(modulation: Modulation) -> modem_api::Modulation {
    match modulation {
        Modulation::Afsk1200 => modem_api::Modulation::Afsk1200,
        Modulation::G3ruh9600 => modem_api::Modulation::G3ruh9600,
        Modulation::Qpsk => modem_api::Modulation::Qpsk,
        Modulation::Oqpsk => modem_api::Modulation::Oqpsk,
    }
}

fn framing(framing: Framing) -> modem_api::Framing {
    match framing {
        Framing::Hdlc => modem_api::Framing::Hdlc,
        Framing::Fx25 => modem_api::Framing::Fx25,
        Framing::Il2p => modem_api::Framing::Il2p,
        Framing::Il2pc => modem_api::Framing::Il2pc,
        Framing::Ieee802154 => modem_api::Framing::Ieee802154,
    }
}

fn mode(modulation: modem_api::Modulation, framing: modem_api::Framing) -> Option<Mode> {
    let modulation = match modulation {
        modem_api::Modulation::Unknown => return None,
        modem_api::Modulation::Afsk1200 => Modulation::Afsk1200,
        modem_api::Modulation::G3ruh9600 => Modulation::G3ruh9600,
        modem_api::Modulation::Qpsk => Modulation::Qpsk,
        modem_api::Modulation::Oqpsk => Modulation::Oqpsk,
    };
    let framing = match framing {
        modem_api::Framing::Unknown => return None,
        modem_api::Framing::Hdlc => Framing::Hdlc,
        modem_api::Framing::Fx25 => Framing::Fx25,
        modem_api::Framing::Il2p => Framing::Il2p,
        modem_api::Framing::Il2pc => Framing::Il2pc,
        modem_api::Framing::Ieee802154 => Framing::Ieee802154,
    };
    Some(Mode { modulation, framing })
}

pub(crate) fn asked(mode: Option<Mode>) -> (modem_api::Modulation, modem_api::Framing) {
    mode.map_or((modem_api::Modulation::Unknown, modem_api::Framing::Unknown), |mode| {
        (modulation(mode.modulation), framing(mode.framing))
    })
}

fn corrects(framing: modem_api::Framing) -> bool {
    match framing {
        modem_api::Framing::Fx25 | modem_api::Framing::Il2p | modem_api::Framing::Il2pc => true,
        modem_api::Framing::Unknown | modem_api::Framing::Hdlc | modem_api::Framing::Ieee802154 => {
            false
        }
    }
}

fn pairs(modulation: Modulation, framing: Framing) -> bool {
    framing != Framing::Ieee802154 || modulation == Modulation::Oqpsk
}

pub(crate) fn listed(channel: &modem_api::ChannelInfo) -> Vec<Mode> {
    let named = channel.modulations().flat_map(|modulation| {
        channel.framing().filter_map(move |framing| mode(modulation, framing))
    });
    named.filter(|mode| pairs(mode.modulation, mode.framing)).fold(Vec::new(), |mut modes, mode| {
        if !modes.contains(&mode) {
            modes.push(mode);
        }
        modes
    })
}

pub(crate) fn reception(frame: &modem_api::Frame) -> Option<Reception> {
    let signal = frame.signal.as_ref()?;
    let corrected = u32::try_from(signal.rs_corrections).ok();
    Some(Reception {
        mode: mode(frame.modulation(), frame.framing()),
        level: signal.level,
        noise_floor: signal.noise_floor,
        snr_db: signal.snr_db,
        corrected: corrected.filter(|_| corrects(frame.framing())),
    })
}

#[cfg(test)]
mod tests;
