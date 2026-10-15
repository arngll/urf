// SPDX-License-Identifier: ISC

use super::{
    BasebandMode, ChannelConfig, DaemonConfig, FecType, Framing, ListenAddr, ModulationConfig,
    Port, PskConfig, PttConfig, TrailingCrc,
};

impl DaemonConfig {
    pub fn summary(&self) -> Vec<String> {
        self.server
            .listen
            .iter()
            .map(|address| format!("listen: {}", listen(address)))
            .chain(self.channels.iter().map(channel))
            .collect()
    }
}

fn listen(address: &ListenAddr) -> String {
    match address {
        ListenAddr::Tcp { host, port } => match port {
            Port::Number(number) => format!("tcp {host}:{number}"),
            Port::Service(name) => format!("tcp {host}:{name}"),
        },
        ListenAddr::Unix(path) => format!("unix {}", path.display()),
    }
}

fn channel(channel: &ChannelConfig) -> String {
    let mut parts = vec![format!("device {} at {} Hz", channel.device, channel.sample_rate)];
    parts.extend(channel.modulations.iter().map(modulation));
    let framings: Vec<&str> = channel.framings.iter().map(|f| framing(*f)).collect();
    parts.push(format!("framing {}", framings.join(" ")));
    parts.push(format!("ptt {}", ptt(&channel.ptt)));
    format!("channel {}: {}", channel.id, parts.join("; "))
}

fn modulation(modulation: &ModulationConfig) -> String {
    match modulation {
        ModulationConfig::Afsk1200(_) => "afsk1200".to_owned(),
        ModulationConfig::G3ruh9600 => "g3ruh9600".to_owned(),
        ModulationConfig::Qpsk(config) => format!("qpsk {}", psk(config)),
        ModulationConfig::Oqpsk(config) => format!("oqpsk {}", psk(config)),
    }
}

fn psk(psk: &PskConfig) -> String {
    let fec = match psk.fec {
        FecType::None => "none",
        FecType::ViterbiK7 => "viterbi-k7",
        FecType::LdpcTc512 => "ldpc-tc512",
    };
    let baseband = match psk.baseband {
        BasebandMode::Direct => "direct".to_owned(),
        BasebandMode::Carrier { carrier_hz } => format!("carrier {carrier_hz} Hz"),
    };
    format!("{} baud fec {fec} baseband {baseband}", psk.symbol_rate)
}

fn framing(framing: Framing) -> &'static str {
    match framing {
        Framing::Hdlc => "hdlc",
        Framing::Fx25 => "fx25",
        Framing::Il2p(TrailingCrc::Absent) => "il2p",
        Framing::Il2p(TrailingCrc::Present) => "il2pc",
        Framing::Ieee802154 => "802.15.4",
    }
}

fn ptt(ptt: &PttConfig) -> String {
    match ptt {
        PttConfig::NoOp => "noop".to_owned(),
        PttConfig::SerialRts(path) => format!("serial-rts {}", path.display()),
        PttConfig::SerialDtr(path) => format!("serial-dtr {}", path.display()),
        PttConfig::Gpio(pin) => format!("gpio {pin}"),
    }
}
