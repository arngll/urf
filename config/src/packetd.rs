// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use urf::netrom;
use urf::packet::identity::Identity;
use urf::packetd::Listeners;
use urf::port::Ports;
use urf::station;

use crate::Config;
use crate::destinations::Destinations;

pub fn listeners<T: Clone>(config: &Config, destinations: &Destinations<T>) -> Listeners {
    let node = config.station.id;
    let netrom_id = config.netrom.as_ref().map_or(node, |netrom| netrom.id);
    let mut ax25: BTreeMap<station::Id, Ports> =
        destinations.ids().map(|(id, ports)| (*id, ports.clone())).collect();
    ax25.entry(node).or_default();
    let mut netrom: BTreeMap<station::Id, Vec<_>> = BTreeMap::new();
    netrom.entry(netrom_id).or_default();
    for (reaching, alias, quality) in destinations.advertised() {
        netrom.entry(*reaching).or_default().push((*alias, quality));
    }
    Listeners { node, ax25, netrom, not_at: config.held().rose }
}

pub fn identity(config: &Config, listeners: &Listeners) -> Option<Identity> {
    if !config.names_an_identity() {
        return None;
    }
    let mut identity = Identity::new(
        config.netrom.as_ref(),
        config.node_alias().copied(),
        config.rose.as_ref(),
        config.arngll,
        &config.ports,
        &config.held(),
    );
    if let Some(node) = &mut identity.station.netrom {
        give_their_addresses_to(listeners, node);
    }
    Some(identity)
}

fn give_their_addresses_to(listeners: &Listeners, node: &mut netrom::wire::Node) {
    let further = listeners.netrom.keys().filter(|&&address| address != node.id);
    node.addresses.extend(further);
}

#[cfg(test)]
mod tests;
