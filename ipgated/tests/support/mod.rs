// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;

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

pub fn config(sessions: &Path, port: &str, id: &str, arp: &[(&str, &str)]) -> String {
    let arp: String =
        arp.iter().map(|(at, station)| format!("        arp \"{at}\" \"{station}\"\n")).collect();
    format!(
        "daemon {{\n    address unix \"{}\"\n}}\ninterface \"ax0\" {{\n    port \"{port}\"\n    ax25 {{\n        id \"{id}\"\n{arp}    }}\n}}\n",
        sessions.display()
    )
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
