// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use tonic::Status;
use urf::packet::calls::{Ax25, Endpoint, Netrom, Rose};
use urf::packet::status;
use urf::packet::wire::{Local, Malformed};
use urf::rose::Address;
use urf::station::{Id, Pattern};
use urf::{ax25, netrom, rose};
use urf_protocol::ax25::Pid;

use super::{Binds, Live, Service};
use crate::api::Number;
use crate::api::descriptor::Descriptor;
use crate::api::names::{Lists, Name};
use crate::identity::{FlexnetNode, NetromNode, RoseNode};

pub(super) fn not_configured(protocol: &str) -> Status {
    let why = format!("the station's identity names no {protocol} node");
    status::refused(ErrorReason::NotConfigured, why)
}

fn not_available(why: String) -> Status {
    status::refused(ErrorReason::AddressNotAvailable, why)
}

impl Service {
    pub(super) fn admits(&self, name: Name) -> Result<(), Status> {
        let Name::Ax25 { lists: Lists::Pid(pid), .. } = name else { return Ok(()) };
        self.0.switch.owner_of(Pid::from(pid)).map_or(Ok(()), |owner| {
            let why = format!("{pid:#04X} is the provider's ({})", owner.title());
            Err(Malformed::new("pid", why).into())
        })
    }

    pub(super) fn admits_ax25(&self, name: &ax25::wire::Name) -> Result<(), Status> {
        let (_, identity) = self.0.stack.configuration();
        match identity.flexnet.as_ref().map(FlexnetNode::address) {
            Some(flexnet) if whole_address(name) == Some(flexnet) => Err(is_flexnets(flexnet)),
            _ => Ok(()),
        }
    }

    pub(super) fn admits_netrom(&self, name: &netrom::wire::Name) -> Result<(), Status> {
        let (_, identity) = self.0.stack.configuration();
        let node = identity.netrom.ok_or_else(|| not_configured("NET/ROM"))?;
        let ours = node.all_addresses();
        let Some(address) = name.station().filter(|_| !name.is_at(&ours)) else {
            return Ok(());
        };
        if ours.any_matches(address) {
            let why = "a name that lists families is the node's address";
            return Err(Malformed::new("netrom.name.station", why).into());
        }
        Err(not_available(format!("the station has no NET/ROM address {address}")))
    }

    pub(super) fn rose_node_at(&self, address: Address) -> Result<RoseNode, Status> {
        let (_, identity) = self.0.stack.configuration();
        let node = identity.rose.ok_or_else(|| not_configured("ROSE"))?;
        if !node.all_addresses().contains(address) {
            return Err(not_available(format!("the station has no ROSE address {address}")));
        }
        Ok(node)
    }

    pub(super) fn close_endpoints_elsewhere(&self, live: &mut Live) {
        let (_, identity) = self.0.stack.configuration();
        let netrom = identity.netrom.as_ref().map(NetromNode::all_addresses);
        let rose = identity.rose.as_ref().map(RoseNode::all_addresses);
        if let Some(flexnet) = identity.flexnet.as_ref().map(FlexnetNode::address) {
            for number in ax25_at(live, flexnet) {
                self.close_elsewhere::<Ax25>(live, number, is_flexnets(flexnet));
            }
        }
        for (number, address) in netrom_elsewhere(live, netrom.as_ref()) {
            let why = format!("the station no longer has the NET/ROM address {address}");
            self.close_elsewhere::<Netrom>(live, number, not_available(why));
        }
        for (number, address) in rose_elsewhere(live, rose.as_ref()) {
            let why = format!("the station no longer has the ROSE address {address}");
            self.close_elsewhere::<Rose>(live, number, not_available(why));
        }
    }

    fn close_elsewhere<P: Binds>(&self, live: &mut Live, number: Number, why: Status)
    where
        Endpoint<P>: Descriptor,
    {
        if let Ok(Some(listen)) = self.take_down::<P>(live, number, Local::Stopping) {
            let _ = listen.send(why);
        }
    }
}

fn is_flexnets(address: Id) -> Status {
    let why = format!("{address} is the address of the station's FlexNet node");
    status::refused(ErrorReason::InUse, why)
}

fn whole_address(name: &ax25::wire::Name) -> Option<Id> {
    match &name.role {
        ax25::wire::Role::Station { station, .. } => station.id(),
        ax25::wire::Role::Digipeater(id) | ax25::wire::Role::CallsOnly(id) => Some(*id),
    }
}

fn ax25_at(live: &Live, address: Id) -> Vec<Number> {
    let here = live.ax25.all().filter(|(_, open)| whole_address(&open.name) == Some(address));
    here.map(|(names, _)| names.number).collect()
}

fn netrom_elsewhere(live: &Live, ours: Option<&netrom::Addresses>) -> Vec<(Number, Pattern)> {
    let mut elsewhere = Vec::new();
    for (names, open) in live.netrom.all() {
        let here = ours.is_some_and(|ours| open.name.is_at(ours));
        if let Some(address) = open.name.station()
            && !here
        {
            elsewhere.push((names.number, address));
        }
    }
    elsewhere
}

fn rose_elsewhere(live: &Live, ours: Option<&rose::Addresses>) -> Vec<(Number, Address)> {
    let mut elsewhere = Vec::new();
    for (names, open) in live.rose.all() {
        let address = open.name.address();
        if !ours.is_some_and(|ours| ours.contains(address)) {
            elsewhere.push((names.number, address));
        }
    }
    elsewhere
}
