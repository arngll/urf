// SPDX-License-Identifier: ISC

use urf::listen::Listen;
use urf::types::duration::friendly;

use super::{AprsConfig, Daemon};

impl Daemon {
    pub fn summary(&self) -> Vec<String> {
        let mut out = vec![
            format!("packetd: {}", self.packetd),
            format!("serve: {}", listen(&self.serve)),
            station(&self.aprs),
        ];
        if let Some(beacon) = &self.aprs.beacon {
            out.push(format!("beacon: every {}", friendly(beacon.interval)));
        }
        if let Some(igate) = &self.aprs.igate {
            let receiving = if igate.passcode.is_some() { "" } else { ", receive only" };
            out.push(format!("igate: {}:{}{receiving}", igate.host, igate.port));
        }
        out.extend(self.aprs.objects.iter().map(|object| {
            format!("object {}: every {}", object.name.as_str(), friendly(object.interval))
        }));
        if let Some(weather) = &self.aprs.weather {
            out.push(format!("weather: {} every {}", weather.address, friendly(weather.interval)));
        }
        if let Some(gps) = &self.aprs.gps {
            out.push(format!("gps: {}:{}", gps.host, gps.port));
        }
        out
    }
}

fn listen(at: &Listen) -> String {
    match at {
        Listen::Tcp(addr) => format!("tcp {addr}"),
        Listen::Unix(path) => format!("unix {}", path.display()),
    }
}

fn station(aprs: &AprsConfig) -> String {
    let ports = if aprs.ports.is_empty() {
        "every port packetd offers".to_owned()
    } else {
        aprs.ports.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    };
    let receiving = if aprs.rx_only { ", receive only" } else { "" };
    format!("aprs: {} on {ports}{receiving}", aprs.id)
}
