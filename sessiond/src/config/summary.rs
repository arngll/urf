// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

use crate::types::station;

pub fn summary(sc: &station::Config) -> Vec<String> {
    let _ = sc;
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_kdl_station_config;

    fn lines(kdl: &str) -> Vec<String> {
        summary(&parse_kdl_station_config(kdl).unwrap().into_config())
    }

    #[test]
    #[ignore]
    fn the_summary_names_everything_that_would_run() {
        let got = lines(
            r#"
identity {
    node_id "N7LEM"
    node_alias "LEM"
}
engine {
    address "http://127.0.0.1:9100"
}
tls {
    auto_cert #true
}
services {
    telnet { tcp "127.0.0.1" 8010; tcp "::1" 8010 }
    ssh { tcp "*" 8022 }
    http { tcp "*" 8080 }
    finger { tcp "127.0.0.1" 79 }
    mail {
        address { ax25 "N7LEM-1"; netrom "LEMBBS" quality=200 }
        smtp { tcp "127.0.0.1" 2525 }
        ftp { tcp "127.0.0.1" 2121; passive_ports 50000 50100 }
        abtp { address { ax25 "N7LEM-3" } }
    }
    chat {
        address { ax25 "N7LEM-2"; netrom "LEMCHT" quality=255 }
    }
    relay { tcp "127.0.0.1" 8772 }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address { ax25 "N7LEM-4" }
    }
}
mail {
    forward_remote {
        id "VK2DOT"
        fwd_interval 600
        ax25 port=1
        abtp password="s3cret" call="VK2DOT-3"
    }
    forward_remote {
        id "W1AW"
    }
}
aprs {
    id "N7LEM-9"
    is_host "noam.aprs2.net"
    is_port 14580
}
isp {
    enabled #true
    smtp_host "smtp.example.net"
    smtp_port 587
    pop3_host "pop.example.net"
    pop3_port 995
}
mqtt {
    host "mqtt.example.net"
    port 1883
}
upnp {
    enabled #true
}
"#,
        );
        assert_eq!(
            got,
            [
                "identity: N7LEM (LEM)",
                "engine: http://127.0.0.1:9100",
                "tls: self-signed certificate",
                "telnet: 127.0.0.1:8010, [::1]:8010",
                "ssh: [::]:8022",
                "http: [::]:8080",
                "finger: 127.0.0.1:79",
                "bbs: answers at N7LEM-1, LEMBBS (quality 200)",
                "smtp: 127.0.0.1:2525",
                "ftp: 127.0.0.1:2121 (passive 50000-50100)",
                "abtp: answers at N7LEM-3",
                "forward: VK2DOT every 600s by ABTP at VK2DOT-3 over AX.25 port 1",
                "forward: W1AW every 3600s by FBB over NET/ROM",
                "chat: answers at N7LEM-2, LEMCHT (quality 255)",
                "relay: 127.0.0.1:8772",
                "spawn WX: /usr/local/bin/wx --raw, answers at N7LEM-4",
                "aprs: N7LEM-9, APRS-IS at noam.aprs2.net:14580",
                "isp: smtp.example.net:587 (starttls), pop.example.net:995 (tls)",
                "mqtt: mqtt.example.net:1883",
                "upnp: on",
            ]
        );
    }

    #[test]
    #[ignore]
    fn a_daemon_config_summarises_its_own_sections() {
        let got = lines(
            r#"
identity { node_id "N7LEM" }
tnc_emu_port {
    mode "DED"
    pty_path "/dev/ptmx"
    streams 4
}
"#,
        );
        assert_eq!(
            got,
            ["identity: N7LEM", "engine: not attached", "tnc_emu: DED on /dev/ptmx (streams 4)"]
        );
    }
}
