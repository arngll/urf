// SPDX-License-Identifier: MIT

use crate::types::config::services::{Address, TcpBinding};
use crate::types::config::{ForwardRemoteConfig, ForwardVia, Security};
use crate::types::station;

pub fn summary(sc: &station::Config) -> Vec<String> {
    let mut out = Vec::new();
    let node = sc.station.id.as_ref().map_or_else(|| "not set".to_string(), |id| id.to_string());
    out.push(format!("station: {node}"));
    out.push(match &sc.tnc {
        Some(tnc) => format!("tnc: {}", tnc.address),
        None => "tnc: not attached".to_string(),
    });
    if let Some(sessions) = &sc.sessions {
        out.push(format!("sessions: {}", sessions.address));
    }
    if let Some(daemon) = &sc.daemon {
        out.push(format!("daemon: {}", daemon.address));
    }
    match &sc.tls {
        Some(crate::types::config::Tls::SelfSigned) => {
            out.push("tls: self-signed certificate".to_string())
        }
        Some(crate::types::config::Tls::Pem { cert, key }) => {
            out.push(format!("tls: {} with key {}", cert.display(), key.display()));
        }
        None => {}
    }
    if let Some(svc) = &sc.services {
        if let Some(node) = &svc.node {
            out.push(format!("node: answers at {}", addresses(&node.address)));
        }
        if let Some(telnet) = &svc.telnet {
            out.push(format!("telnet: {}", bindings(&telnet.tcp)));
        }
        if let Some(ssh) = &svc.ssh {
            out.push(format!("ssh: {}", bindings(&ssh.tcp)));
        }
        if let Some(http) = &svc.http {
            out.push(format!("http: {}", bindings(&http.tcp)));
        }
        if let Some(finger) = &svc.finger {
            out.push(format!("finger: {}", bindings(&finger.tcp)));
        }
        if let Some(mail) = &svc.bbs {
            if !mail.address.is_empty() {
                out.push(format!("bbs: answers at {}", addresses(&mail.address)));
            }
            if let Some(smtp) = &mail.smtp {
                out.push(format!("smtp: {}", bindings(&smtp.tcp)));
            }
            if let Some(pop3) = &mail.pop3 {
                out.push(format!("pop3: {}", bindings(&pop3.tcp)));
            }
            if let Some(nntp) = &mail.nntp {
                out.push(format!("nntp: {}", bindings(&nntp.tcp)));
            }
            if let Some(imap) = &mail.imap {
                out.push(format!("imap: {}", bindings(&imap.tcp)));
            }
            if let Some(ftp) = &mail.ftp {
                let (lo, hi) = ftp.passive_ports;
                out.push(format!("ftp: {} (passive {lo}-{hi})", bindings(&ftp.tcp)));
            }
            if let Some(abtp) = &mail.abtp {
                out.push(format!("abtp: answers at {}", addresses(&abtp.address)));
            }
        }
    }
    if let Some(mail) = sc.mail() {
        out.extend(mail.forward_remotes.iter().filter(|p| p.enabled).map(partner));
    }
    if let Some(svc) = &sc.services {
        if let Some(chat) = &svc.chat {
            out.push(format!("chat: answers at {}", addresses(&chat.address)));
        }
        if let Some(convers) = &svc.convers {
            let where_at = if convers.address.is_empty() {
                "the node prompt".to_owned()
            } else {
                addresses(&convers.address)
            };
            out.push(format!("convers: answers at {where_at}"));
        }
        if let Some(relay) = &svc.relay {
            out.push(format!("relay: {}", bindings(&relay.tcp)));
        }
        for spawn in &svc.spawn {
            let mut command = spawn.program.to_string();
            for arg in &spawn.args {
                command.push(' ');
                command.push_str(&arg.to_string_lossy());
            }
            out.push(format!(
                "spawn {}: {command}, answers at {}",
                spawn.name,
                addresses(&spawn.address)
            ));
        }
        for beacon in &svc.beacons {
            let from = beacon.from.as_ref().map_or_else(String::new, |call| format!(" as {call}"));
            let on = if beacon.ports.is_empty() {
                "every port".to_owned()
            } else {
                format!("port {}", beacon.ports.join(", "))
            };
            out.push(format!(
                "beacon {}: to {}{from} on {on} every {}",
                beacon.name,
                beacon.to,
                crate::types::duration::friendly(beacon.every)
            ));
        }
    }
    if let Some(aprs) = sc.aprs() {
        let mut line = format!("aprs: {}", aprs.id);
        if !aprs.ports.is_empty() {
            let ports: Vec<String> = aprs.ports.iter().map(ToString::to_string).collect();
            line.push_str(&format!(" on ports {}", ports.join(" ")));
        }
        if let Some(beacon) = &aprs.beacon {
            line.push_str(&format!(
                ", beacon every {}",
                crate::types::duration::friendly(beacon.interval)
            ));
        }
        if let Some(igate) = &aprs.igate {
            line.push_str(&format!(", APRS-IS at {}:{}", igate.host, igate.port));
        }
        let aliases: Vec<&str> = aprs
            .digipeat
            .trace
            .iter()
            .chain(&aprs.digipeat.flood)
            .map(|alias| alias.call.as_str())
            .collect();
        if !aliases.is_empty() {
            line.push_str(&format!(", digipeats {}", aliases.join(" ")));
        }
        if aprs.rx_only {
            line.push_str(", receive only");
        }
        out.push(line);
    }
    if let Some(isp) = &sc.isp {
        let mut parts = Vec::new();
        if let Some(smtp) = &isp.smtp {
            parts.push(format!("smtp {}:{} ({})", smtp.host, smtp.port, security(smtp.security)));
        }
        if let Some(pop3) = &isp.pop3 {
            parts.push(format!("pop3 {}:{} ({})", pop3.host, pop3.port, security(pop3.security)));
        }
        out.push(format!("isp: {}", parts.join(", ")));
    }
    if let Some(mqtt) = sc.mqtt() {
        out.push(format!("mqtt: {}:{}", mqtt.host, mqtt.port));
    }
    for tnc in sc.tnc_emu.iter().filter(|t| t.enabled) {
        out.push(format!(
            "tnc_emu: {} on {} (streams {})",
            tnc.id,
            tnc.pty_path.display(),
            tnc.streams
        ));
    }
    if sc.services.as_ref().is_some_and(|s| s.upnp.is_some()) {
        out.push("upnp: on".to_string());
    }
    out
}

fn bindings(tcp: &[TcpBinding]) -> String {
    tcp.iter()
        .map(|b| match &b.tls {
            Some(_) => format!("{} (tls)", b.addr),
            None => b.addr.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn addresses(address: &[Address]) -> String {
    address
        .iter()
        .map(|a| match a {
            Address::Tcp(b) => b.addr.to_string(),
            Address::Ax25 { id, .. } => id.to_string(),
            Address::Netrom { alias, quality } => format!("{alias} (quality {quality})"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn partner(p: &ForwardRemoteConfig) -> String {
    let id = p.id.as_ref().map_or_else(|| "?".to_string(), |id| id.to_string());
    let protocol = match &p.abtp {
        Some(abtp) => match &abtp.id {
            Some(call) => format!("ABTP at {call}"),
            None => "ABTP".to_string(),
        },
        None => "FBB".to_string(),
    };
    let via = match &p.via {
        ForwardVia::Netrom => "NET/ROM".to_string(),
        ForwardVia::Ax25 { port, via } if via.is_empty() => format!("AX.25 port {port}"),
        ForwardVia::Ax25 { port, via } => format!(
            "AX.25 port {port} via {}",
            via.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
        ),
    };
    let timer = match p.fwd_interval {
        Some(interval) => format!("every {}", crate::types::duration::friendly(interval)),
        None => "on no timer".to_owned(),
    };
    format!("forward: {id} {timer} by {protocol} over {via}")
}

fn security(s: Security) -> &'static str {
    match s {
        Security::None => "plain",
        Security::StartTls => "starttls",
        Security::Tls => "tls",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_kdl_station_config;

    fn lines(kdl: &str) -> Vec<String> {
        summary(&parse_kdl_station_config(kdl).unwrap().into_config())
    }

    #[test]
    fn the_summary_names_everything_that_would_run() {
        let got = lines(
            r#"
station {
    id "N7LEM"
}
tls {
    auto_cert #true
}
tnc {
    address url "http://127.0.0.1:9100"
}
services {
    aprs {
        id "N7LEM-9"
        igate { address tcp "noam.aprs2.net" 14580 }
    }
    node { address netrom "LEM" quality=200 }
    upnp {}
    mqtt { address tcp "mqtt.example.net" 1883 }
    telnet { address tcp "127.0.0.1" 8010; address tcp "::1" 8010 }
    ssh { address tcp "*" 8022 }
    http { address tcp "*" 8080 }
    finger { address tcp "127.0.0.1" 79 }
    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
        smtp { address tcp "127.0.0.1" 2525 }
        ftp { address tcp "127.0.0.1" 2121; passive_ports 50000 50100 }
        abtp { address ax25 "N7LEM-3" }
        forward_remote {
            id "VK2DOT"
            fwd_interval 600
            ax25 port="vhf0"
            abtp password="s3cret" id="VK2DOT-3"
        }
        forward_remote {
            id "W1AW"
        }
    }
    chat {
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=255
    }
    convers {
        channel "wx" 3
    }
    relay { address tcp "127.0.0.1" 8772 }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-4"
    }
}
isp {
    smtp_host "smtp.example.net"
    smtp_port 587
    pop3_host "pop.example.net"
    pop3_port 995
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: http://127.0.0.1:9100",
                "tls: self-signed certificate",
                "node: answers at LEM (quality 200)",
                "telnet: 127.0.0.1:8010, [::1]:8010",
                "ssh: [::]:8022",
                "http: [::]:8080",
                "finger: 127.0.0.1:79",
                "bbs: answers at N7LEM-1, LEMBBS (quality 200)",
                "smtp: 127.0.0.1:2525",
                "ftp: 127.0.0.1:2121 (passive 50000-50100)",
                "abtp: answers at N7LEM-3",
                "forward: VK2DOT every 10m by ABTP at VK2DOT-3 over AX.25 port vhf0",
                "forward: W1AW every 1h by FBB over NET/ROM",
                "chat: answers at N7LEM-2, LEMCHT (quality 255)",
                "convers: answers at the node prompt",
                "relay: 127.0.0.1:8772",
                "spawn WX: /usr/local/bin/wx --raw, answers at N7LEM-4",
                "aprs: N7LEM-9, APRS-IS at noam.aprs2.net:14580",
                "isp: smtp smtp.example.net:587 (starttls), pop3 pop.example.net:995 (tls)",
                "mqtt: mqtt.example.net:1883",
                "upnp: on",
            ]
        );
    }

    #[test]
    fn the_aprs_line_says_what_the_service_does() {
        let got = lines(
            r#"
station {
    id "N7LEM"
    position 47.6 -122.3
}
services {
    aprs {
        id "N7LEM-9"
        ports "vhf0" "vhf1"
        beacon {
            interval 600
            path "WIDE1-1"
            symbol "/" "-"
            phg "5130"
            status "N7LEM packet node"
        }
        igate {
            address tcp "noam.aprs2.net" 14580
            passcode 15504
            filter "m/50"
            path "WIDE2-1"
        }
        digipeat {
            trace "WIDE" hops=7
            flood "TEMP" hops=2
        }
    }
}
"#,
        );
        assert_eq!(
            got.iter().find(|line| line.starts_with("aprs:")).unwrap(),
            "aprs: N7LEM-9 on ports vhf0 vhf1, beacon every 10m, APRS-IS at noam.aprs2.net:14580, digipeats WIDE TEMP"
        );
        let got = lines(
            r#"
station {
    id "N7LEM"
}
services {
    aprs {
        id "N7LEM-9"
        rx_only #true
    }
}
"#,
        );
        assert_eq!(
            got.iter().find(|line| line.starts_with("aprs:")).unwrap(),
            "aprs: N7LEM-9, receive only"
        );
    }

    #[test]
    fn a_daemon_config_summarises_its_own_sections() {
        let got = lines(
            r#"
station { id "N7LEM" }
tnc_emu_port {
    id "N7LEM-7"
    pty_path "/dev/ptmx"
    streams 4
}
"#,
        );
        assert_eq!(
            got,
            ["station: N7LEM", "tnc: not attached", "tnc_emu: N7LEM-7 on /dev/ptmx (streams 4)"]
        );
    }
}
