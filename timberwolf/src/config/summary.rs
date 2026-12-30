// SPDX-License-Identifier: ISC

use super::{
    ChannelConfig, DaemonConfig, ListenAddr, ModulationConfig, Port, PskConfig, PttConfig,
    SerialLine,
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
    let framings: Vec<String> = channel.framings.iter().map(ToString::to_string).collect();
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
    format!("{} baud fec {} baseband {}", psk.symbol_rate, psk.fec, psk.baseband)
}

fn ptt(ptt: &PttConfig) -> String {
    match ptt {
        PttConfig::NoOp => "noop".to_owned(),
        PttConfig::Serial { line: SerialLine::Rts, path } => {
            format!("serial_rts {}", path.display())
        }
        PttConfig::Serial { line: SerialLine::Dtr, path } => {
            format!("serial_dtr {}", path.display())
        }
        PttConfig::Gpio { chip, line } => format!("gpio {} {line}", chip.display()),
    }
}
