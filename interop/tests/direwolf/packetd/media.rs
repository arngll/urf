// SPDX-License-Identifier: ISC

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use testkit::packetd::Bins;
use urf::packet::link::{Framing, Mode, Modulation};

use crate::packetd::agw::Agw;
use crate::packetd::direwolf::{Direwolf, logged};
use crate::packetd::lossy::{self, Lost};
use crate::packetd::station::{DIREWOLF, PORT};
use interop::modems::{self, Channel, Modems};
use interop::packetd::{Address, ChildGuard, free_ports, ipmodemd};

const TNC_CHANNEL: u8 = 5;
const AUDIO_CHANNEL: u8 = 0;
const HIGHEST_AGW_PORT: u16 = 49_151;

#[derive(Clone, Copy)]
pub enum Medium {
    Tnc { lost: Option<Lost> },
    Audio(Mode),
}

impl Default for Medium {
    fn default() -> Self {
        Self::Tnc { lost: None }
    }
}

pub struct Joined {
    pub modem: Address,
    pub agw: Agw,
    pub patience: Duration,
    pub programs: Programs,
}

pub enum Programs {
    Tnc { ipmodemd: ChildGuard, direwolf: Direwolf },
    Audio(Modems),
}

impl Programs {
    pub fn direwolf_printed(&self) -> String {
        match self {
            Self::Tnc { direwolf, .. } => direwolf.printed(),
            Self::Audio(modems) => modems.direwolf_printed(),
        }
    }

    pub fn stop_timberwolf(&self) -> String {
        match self {
            Self::Tnc { .. } => panic!("a pair joined by a TNC has no timberwolf"),
            Self::Audio(modems) => modems.stop_timberwolf(),
        }
    }

    pub fn log(&self) -> String {
        match self {
            Self::Tnc { ipmodemd, direwolf } => format!("{}\n{}", direwolf.log(), logged(ipmodemd)),
            Self::Audio(modems) => modems.log(),
        }
    }
}

impl Medium {
    pub fn mode(self) -> Mode {
        match self {
            Self::Tnc { .. } => Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc },
            Self::Audio(mode) => mode,
        }
    }

    pub fn join(self, bins: &Bins, dir: &Path) -> Joined {
        match self {
            Self::Tnc { lost } => over_a_network_tnc(bins, dir, lost),
            Self::Audio(mode) => over_audio(bins, dir, mode),
        }
    }
}

fn over_a_network_tnc(bins: &Bins, dir: &Path, lost: Option<Lost>) -> Joined {
    let patience = Duration::from_secs(60);
    let (mut ipmodemd, modem) = ipmodemd::Config::serving()
        .kiss_listen(PORT, DIREWOLF, 0)
        .start(bins, &dir.join("ipmodemd.log"));
    let kiss = ipmodemd.bound(&format!("socket.{PORT}"), Duration::from_secs(10)).port();
    let tnc = lost.map_or(kiss, |lost| lossy::between(kiss, lost));
    let [agw_port, audio] = free_ports();
    assert!(agw_port <= HIGHEST_AGW_PORT, "Direwolf takes no AGWPORT above {HIGHEST_AGW_PORT}");
    let config = format!(
        "ADEVICE udp:{audio} null\nCHANNEL 0\nAGWPORT {agw_port}\nKISSPORT 0\nNCHANNEL {TNC_CHANNEL} 127.0.0.1 {tnc}\n"
    );
    let direwolf = Direwolf::start(dir, &config);
    let agw_at = SocketAddr::from((Ipv4Addr::LOCALHOST, agw_port));
    let agw = Agw::registered(agw_at, TNC_CHANNEL, DIREWOLF, patience);
    Joined { modem, agw, patience, programs: Programs::Tnc { ipmodemd, direwolf } }
}

fn over_audio(bins: &Bins, dir: &Path, mode: Mode) -> Joined {
    let modems = Modems::start(bins, dir, &Channel { name: PORT, mode, direwolf_options: &[] });
    let agw = Agw::registered(modems.agw_at(), AUDIO_CHANNEL, DIREWOLF, modems::PATIENCE);
    let modem = modems.timberwolf_at().clone();
    Joined { modem, agw, patience: modems::PATIENCE, programs: Programs::Audio(modems) }
}
