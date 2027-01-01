// SPDX-License-Identifier: ISC

use std::process::Command;

fn run(program: &str, args: &[&str]) -> String {
    let ran = Command::new(program).args(args).output().unwrap();
    let errors = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{program} {args:?}: {errors}");
    String::from_utf8(ran.stdout).unwrap()
}

fn after(shown: &str, word: &str) -> String {
    let value = shown.split_whitespace().skip_while(|at| *at != word).nth(1);
    value.unwrap_or_else(|| panic!("no {word} in {shown}")).to_owned()
}

#[cfg(target_os = "linux")]
mod system {
    use super::{after, run};

    pub(crate) const TUN: &str = "ipg0";
    pub(crate) const TAP: &str = "ipg0";

    pub(crate) fn add_address(device: &str, address: &str) {
        run("ip", &["addr", "add", address, "dev", device]);
    }

    pub(crate) fn add_ipv6_address(device: &str, address: &str) {
        run("ip", &["-6", "addr", "add", address, "dev", device, "nodad"]);
    }

    pub(crate) fn add_route(destination: &str, gateway: &str) {
        run("ip", &["route", "add", destination, "via", gateway]);
    }

    pub(crate) fn add_ipv6_route(destination: &str, gateway: &str) {
        run("ip", &["-6", "route", "add", destination, "via", gateway]);
    }

    pub(crate) fn delete_route(destination: &str) {
        run("ip", &["route", "del", destination]);
    }

    pub(crate) fn mtu(device: &str) -> String {
        after(&link(device), "mtu")
    }

    pub(crate) fn hardware_address(device: &str) -> String {
        after(&link(device), "link/ether")
    }

    pub(crate) fn carrier(device: &str) -> bool {
        !link(device).contains("NO-CARRIER")
    }

    fn link(device: &str) -> String {
        run("ip", &["-o", "link", "show", device])
    }
}

#[cfg(target_os = "dragonfly")]
mod system {
    use super::{after, run};

    pub(crate) const TUN: &str = "tun3";
    pub(crate) const TAP: &str = "tap3";

    pub(crate) fn create(device: &str) {
        run("ifconfig", &[device, "create"]);
    }

    pub(crate) fn add_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet", address]);
    }

    pub(crate) fn add_ipv6_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet6", address]);
    }

    pub(crate) fn add_route(destination: &str, gateway: &str) {
        run("route", &["add", "-net", destination, gateway]);
    }

    pub(crate) fn add_ipv6_route(destination: &str, gateway: &str) {
        run("route", &["add", "-inet6", "-net", destination, gateway]);
    }

    pub(crate) fn delete_route(destination: &str) {
        run("route", &["delete", "-net", destination]);
    }

    pub(crate) fn mtu(device: &str) -> String {
        after(&run("ifconfig", &[device]), "mtu")
    }

    pub(crate) fn hardware_address(device: &str) -> String {
        after(&run("ifconfig", &[device]), "ether")
    }

    pub(crate) fn neighbor_times(device: &str) -> String {
        run("ndp", &["-i", device])
    }
}

#[cfg(target_os = "freebsd")]
mod system {
    use super::{after, run};

    pub(crate) const TUN: &str = "ipg0";
    pub(crate) const TAP: &str = "ipg0";

    pub(crate) fn add_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet", address]);
    }

    pub(crate) fn add_ipv6_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet6", address]);
    }

    pub(crate) fn add_route(destination: &str, gateway: &str) {
        run("route", &["add", "-net", destination, gateway]);
    }

    pub(crate) fn add_ipv6_route(destination: &str, gateway: &str) {
        run("route", &["add", "-inet6", "-net", destination, gateway]);
    }

    pub(crate) fn delete_route(destination: &str) {
        run("route", &["delete", "-net", destination]);
    }

    pub(crate) fn mtu(device: &str) -> String {
        after(&run("ifconfig", &[device]), "mtu")
    }

    pub(crate) fn hardware_address(device: &str) -> String {
        after(&run("ifconfig", &[device]), "ether")
    }

    pub(crate) fn neighbor_times(device: &str) -> String {
        run("ndp", &["-i", device])
    }
}

#[cfg(target_os = "netbsd")]
mod system {
    use super::{after, run};

    pub(crate) const TUN: &str = "tun3";
    pub(crate) const TAP: &str = "tap3";

    pub(crate) fn add_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet", address]);
        let (local, _) = address.split_once('/').unwrap();
        run("route", &["add", "-net", address, "-iface", local]);
    }

    pub(crate) fn add_ipv6_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet6", address]);
    }

    pub(crate) fn add_route(destination: &str, gateway: &str) {
        run("route", &["add", "-net", destination, gateway]);
    }

    pub(crate) fn add_ipv6_route(destination: &str, gateway: &str) {
        run("route", &["add", "-inet6", "-net", destination, gateway]);
    }

    pub(crate) fn delete_route(destination: &str) {
        run("route", &["delete", "-net", destination]);
    }

    pub(crate) fn mtu(device: &str) -> String {
        after(&run("ifconfig", &[device]), "mtu")
    }

    pub(crate) fn hardware_address(device: &str) -> String {
        after(&run("ifconfig", &[device]), "address:")
    }

    pub(crate) fn neighbor_times(device: &str) -> String {
        run("ndp", &["-i", device])
    }
}

#[cfg(target_os = "openbsd")]
mod system {
    use super::{after, run};

    pub(crate) const TUN: &str = "tun3";
    pub(crate) const TAP: &str = "tap3";

    pub(crate) fn add_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet", address]);
        let (local, _) = address.split_once('/').unwrap();
        run("route", &["add", "-net", address, "-iface", local]);
    }

    pub(crate) fn add_ipv6_address(device: &str, address: &str) {
        run("ifconfig", &[device, "inet6", address]);
    }

    pub(crate) fn add_route(destination: &str, gateway: &str) {
        run("route", &["add", "-net", destination, gateway]);
    }

    pub(crate) fn add_ipv6_route(destination: &str, gateway: &str) {
        run("route", &["add", "-inet6", "-net", destination, gateway]);
    }

    pub(crate) fn delete_route(destination: &str) {
        run("route", &["delete", "-net", destination]);
    }

    pub(crate) fn mtu(device: &str) -> String {
        after(&run("ifconfig", &[device]), "mtu")
    }

    pub(crate) fn hardware_address(device: &str) -> String {
        after(&run("ifconfig", &[device]), "lladdr")
    }
}

pub(crate) use system::*;
