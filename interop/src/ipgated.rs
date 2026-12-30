// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use bytes::Bytes;
use testkit::packetd::Bins;
use urf::ax25;
use urf::packet::calls::{Ax25, Bind};
use urf::packet::wire::{Settings, Via};
use urf::packet::{Arrival, Circuit, Endpoint, Handle, Received};
use urf::port;
use urf::station::testing::id;

const IN_NAMESPACE: &str = r#"
"$1" "$2" >"$3" 2>&1 &
ipgated=$!
trap 'kill $ipgated 2>/dev/null' EXIT
tries=0
until ip -o link show "$6" 2>/dev/null | grep -q LOWER_UP; do
  tries=$((tries + 1))
  [ "$tries" -le 300 ] || { echo "$6 never had a carrier"; exit 3; }
  sleep 0.1
done
ip addr add "$7" dev "$6" || exit 4
tries=0
while ip -o addr show dev "$6" tentative | grep -q .; do
  tries=$((tries + 1))
  [ "$tries" -le 100 ] || { echo "$6 holds no address of its own"; exit 5; }
  sleep 0.1
done
[ -z "$4" ] || ip route add $4 || exit 4
size=$8
if [ "$size" -eq 0 ]; then
  mtu=$(ip -o link show "$6" | sed -n 's/.* mtu \([0-9]*\) .*/\1/p')
  case "$5" in *:*) header=48 ;; *) header=28 ;; esac
  size=$((mtu - header))
fi
patience=$((size / 64))
warm=0
while [ "$warm" -lt "$9" ] && ! ping -c 1 -W $((2 + patience)) -s "$size" "$5" >/dev/null 2>&1; do
  warm=$((warm + 1))
done
ping -c 5 -W $((5 + patience)) -M do -s "$size" "$5"
ip -o neigh show dev "$6" | sed 's/^/NEIGHBOR /'
"#;

const NAMESPACE: [&str; 7] =
    ["--user", "--map-root-user", "--net", "--pid", "--fork", "--kill-child", "--"];

const ANSWERING: &str = r#"
"$1" "$2" >"$3" 2>&1 &
ipgated=$!
tries=0
until ip -o link show "$4" 2>/dev/null | grep -q LOWER_UP; do
  tries=$((tries + 1))
  [ "$tries" -le 300 ] || { echo "$4 never had a carrier"; exit 3; }
  sleep 0.1
done
ip addr add "$5" dev "$4" || exit 4
tries=0
while ip -o addr show dev "$4" tentative | grep -q .; do
  tries=$((tries + 1))
  [ "$tries" -le 100 ] || { echo "$4 holds no address of its own"; exit 5; }
  sleep 0.1
done
wait $ipgated
"#;

pub struct Answering(std::process::Child);

impl Answering {
    pub fn start(config: &Path, log: &Path, device: &str, address: &str) -> Self {
        let child = Command::new("unshare")
            .args(NAMESPACE)
            .args(["sh", "-c", ANSWERING, "sh"])
            .arg(Bins::from_env().bin("ipgated"))
            .args([config, log])
            .args([device, address])
            .spawn()
            .expect("unshare runs");
        Self(child)
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn arngll6_config(client_socket: &Path, port: &str, address: &str) -> String {
    format!(
        "daemon {{\n    address unix \"{}\"\n}}\ninterface \"ar6\" {{\n    arngll {{\n        port \"{port}\"\n        address \"{address}\"\n        family \"ipv6\"\n        encapsulation \"plain\"\n    }}\n}}\n",
        client_socket.display()
    )
}

pub fn arngll_config(client_socket: &Path, port: &str, address: &str) -> String {
    format!(
        "daemon {{\n    address unix \"{}\"\n}}\ninterface \"ar4\" {{\n    arngll {{\n        port \"{port}\"\n        address \"{address}\"\n        family \"ipv4\"\n    }}\n}}\n",
        client_socket.display()
    )
}

pub fn rose_config(client_socket: &Path, address: &str, hosts: &[(&str, &str)]) -> String {
    let hosts: String =
        hosts.iter().map(|(at, x121)| format!("        host \"{at}\" \"{x121}\"\n")).collect();
    format!(
        "daemon {{\n    address unix \"{}\"\n}}\ninterface \"rs0\" {{\n    rose {{\n        address \"{address}\"\n{hosts}    }}\n}}\n",
        client_socket.display()
    )
}

pub struct Ping<'a> {
    pub device: &'a str,
    pub address: &'a str,
    pub route: &'a str,
    pub target: &'a str,
    pub size: u16,
    pub warm_up: u16,
}

impl<'a> Ping<'a> {
    pub fn over_ax25(route: &'a str, target: &'a str) -> Self {
        Self { device: "ax0", address: "44.0.0.1/24", route, target, size: 56, warm_up: 0 }
    }
}

pub struct Interface<'a> {
    pub port: &'a str,
    pub id: &'a str,
    pub neighbors: &'a [(&'a str, &'a str)],
    pub arp: &'a [(&'a str, &'a str)],
}

pub fn config(client_socket: &Path, interface: &Interface) -> String {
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
        client_socket.display(),
        interface.port,
        interface.id
    )
}

pub fn netrom_config(client_socket: &Path, node: &str, hosts: &[(&str, &str)]) -> String {
    let hosts: String =
        hosts.iter().map(|(at, node)| format!("        host \"{at}\" \"{node}\"\n")).collect();
    format!(
        "daemon {{\n    address unix \"{}\"\n}}\ninterface \"nr0\" {{\n    netrom {{\n        id \"{node}\"\n{hosts}    }}\n}}\n",
        client_socket.display()
    )
}

pub async fn routed(client_socket: &Path, node: &str) {
    let address = urf::dial::Address::Unix(client_socket.to_path_buf());
    let handle = Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
    let routing = async {
        loop {
            let routes = handle.routes().await.unwrap();
            if routes.destinations.iter().any(|route| route.station == id(node)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    let routed = tokio::time::timeout(Duration::from_secs(120), routing).await;
    assert!(routed.is_ok(), "packetd has no route to {node}");
}

pub async fn node(client_socket: &Path, port: &str, station: &str) -> Endpoint<Ax25> {
    let address = urf::dial::Address::Unix(client_socket.to_path_buf());
    let handle = Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
    let name = ax25::wire::Name::new(id(station).into(), vec![port.parse::<port::Name>().unwrap()]);
    handle.bind::<Ax25>(Bind { name, backlog: None, answer_time: None }).await.unwrap()
}

pub async fn rang(node: &mut Endpoint<Ax25>) -> bool {
    let ringing = async {
        while let Some(arrival) = node.next().await {
            if matches!(arrival, Arrival::Ring(_)) {
                return true;
            }
        }
        false
    };
    tokio::time::timeout(Duration::from_secs(2), ringing).await.unwrap_or(false)
}

pub struct Text(Circuit<Ax25>);

impl Text {
    pub async fn call(client_socket: &Path, port: &str, from: &str, to: &str) -> Self {
        let address = urf::dial::Address::Unix(client_socket.to_path_buf());
        let handle = Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
        let port = port.parse::<port::Name>().unwrap();
        let name = ax25::wire::Name::new(id(from).into(), vec![port.clone()]);
        let dial = ax25::wire::Dial {
            destination: id(to),
            ssid: None,
            via: Via::DIRECT,
            port: Some(port),
            mode: None,
            options: Settings::default(),
            behalf: None,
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

pub fn ping(config: &Path, log: &Path, ping: &Ping) -> (u32, u32) {
    ping_seeing(config, log, ping).0
}

pub fn tapped(config: &str) -> String {
    let interface = config.find("interface ").expect("an interface");
    let opened = interface + config[interface..].find(" {\n").expect("its block") + 3;
    format!("{}    tap #true\n{}", &config[..opened], &config[opened..])
}

pub fn lladdr(neighbors: &[String], at: &str) -> Option<String> {
    neighbors
        .iter()
        .find_map(|line| {
            let mut words = line.split_whitespace();
            (words.next() == Some(at)).then(|| words.skip_while(|word| *word != "lladdr").nth(1))?
        })
        .map(str::to_owned)
}

pub fn ping_seeing(config: &Path, log: &Path, ping: &Ping) -> ((u32, u32), Vec<String>) {
    let output = Command::new("unshare")
        .args(NAMESPACE)
        .args(["sh", "-c", IN_NAMESPACE, "sh"])
        .arg(Bins::from_env().bin("ipgated"))
        .args([config, log])
        .args([ping.route, ping.target, ping.device, ping.address])
        .args([ping.size.to_string(), ping.warm_up.to_string()])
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
    let pinged = (count(parts.next().unwrap()), count(parts.next().unwrap()));
    let neighbors = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("NEIGHBOR "))
        .map(str::to_owned)
        .collect();
    (pinged, neighbors)
}
