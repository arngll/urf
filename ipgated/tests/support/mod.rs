// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use bytes::Bytes;
use urf::packet::{Circuit, Handle, Received};
use urf::types::port;
use urf::types::station::testing::id;
use urf::wire::calls::Ax25;
use urf::wire::{Settings, Via, ax25};

const IN_NAMESPACE: &str = r#"
"$1" "$2" >"$3" 2>&1 &
ipgated=$!
trap 'kill $ipgated 2>/dev/null' EXIT
tries=0
until ip -o link show ax0 2>/dev/null | grep -q LOWER_UP; do
  tries=$((tries + 1))
  [ "$tries" -le 300 ] || { echo "ax0 never had a carrier"; exit 3; }
  sleep 0.1
done
ip addr add 44.0.0.1/24 dev ax0 || exit 4
ip route add $4 || exit 4
ping -c 5 -W 5 "$5"
"#;

pub struct Interface<'a> {
    pub port: &'a str,
    pub id: &'a str,
    pub neighbors: &'a [(&'a str, &'a str)],
    pub arp: &'a [(&'a str, &'a str)],
}

pub fn config(sessions: &Path, interface: &Interface) -> String {
    let neighbors: String = interface
        .neighbors
        .iter()
        .map(|(station, mode)| format!("        neighbor \"{station}\" mode=\"{mode}\"\n"))
        .collect();
    let arp: String = interface
        .arp
        .iter()
        .map(|(at, station)| format!("        arp \"{at}\" \"{station}\"\n"))
        .collect();
    format!(
        "daemon {{\n    address unix \"{}\"\n}}\ninterface \"ax0\" {{\n    ax25 {{\n        port \"{}\"\n        id \"{}\"\n{neighbors}{arp}    }}\n}}\n",
        sessions.display(),
        interface.port,
        interface.id
    )
}

pub struct Text(Circuit<Ax25>);

impl Text {
    pub async fn call(sessions: &Path, port: &str, from: &str, to: &str) -> Self {
        let address = urf::dial::Address::Unix(sessions.to_path_buf());
        let handle = Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
        let port = port::Name::parse(port).unwrap();
        let name = ax25::Name::new(id(from).into(), vec![port.clone()]);
        let dial = ax25::Dial {
            destination: id(to),
            ssid: None,
            via: Via::DIRECT,
            port: Some(port),
            mode: None,
            options: Settings::default(),
        };
        Self(handle.call::<Ax25>(name, dial).await.unwrap())
    }

    pub async fn say(&self, line: &str) {
        self.0.send(Bytes::from(format!("{line}\r"))).await.unwrap();
    }

    pub async fn hear(&mut self, needle: &str, within: Duration) -> String {
        let mut heard = String::new();
        let reading = async {
            while !heard.contains(needle) {
                match self.0.recv().await {
                    Received::Packet(data) => heard.push_str(&String::from_utf8_lossy(&data)),
                    Received::Closed(why) => panic!("closed: {why:?}; heard {heard:?}"),
                    _ => {}
                }
            }
        };
        let read = tokio::time::timeout(within, reading).await;
        assert!(read.is_ok(), "{needle:?} not heard; heard {heard:?}");
        heard
    }
}

pub fn ping(config: &Path, log: &Path, route: &str, target: &str) -> (u32, u32) {
    let output = Command::new("unshare")
        .args(["--user", "--map-root-user", "--net", "--", "sh", "-c", IN_NAMESPACE, "sh"])
        .arg(env!("CARGO_BIN_EXE_ipgated"))
        .args([config, log])
        .args([route, target])
        .output()
        .expect("unshare runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(summary) = stdout.lines().find(|line| line.contains("packets transmitted")) else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let ipgated = std::fs::read_to_string(log).unwrap_or_default();
        panic!("no ping summary ({}):\n{stdout}{stderr}\nipgated:\n{ipgated}", output.status);
    };
    let count = |part: &str| part.split(' ').next().unwrap().parse().unwrap();
    let mut parts = summary.split(", ");
    (count(parts.next().unwrap()), count(parts.next().unwrap()))
}
