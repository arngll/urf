// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::thread::JoinHandle;

use protocol::netrom::routing::Via;
use urf::types::station;

use crate::config::{NetromConfig, PortNetrom, RoseConfig};
use crate::identity::{
    Applied, Configured, Identity, Neighbor, NetromNode, NotRemoved, RoseNode, RoseRoute, Routes,
    UnknownNeighbor,
};
use crate::port;
use crate::rose;
use crate::router;
use crate::switch;
use crate::sync::Mutex;

pub(crate) struct Netrom {
    pub(crate) config: NetromConfig,
    pub(crate) ports: BTreeMap<port::Num, PortNetrom>,
    pub(crate) tap: crossbeam_channel::Receiver<switch::Tapped>,
}

pub(crate) struct Rose {
    pub(crate) config: RoseConfig,
    pub(crate) tap: crossbeam_channel::Receiver<switch::Tapped>,
    pub(crate) users: crossbeam_channel::Receiver<switch::UserLink>,
    pub(crate) random: fn() -> u8,
}

const NO_NETROM: &str = "this node does no NET/ROM";
const NO_ROSE: &str = "this node does no ROSE";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    Changed { generation: u64 },
    NotOffered(&'static str),
    NotAnswered(station::Id),
    UnknownNeighbor(Via<port::Num>),
    NeighborInUse(Via<port::Num>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub(crate) applied: Applied,
    pub(crate) netrom_restarted: bool,
}

pub(crate) struct Stack(Mutex<Inner>);

type Running<H> = Option<(H, JoinHandle<()>)>;

struct Inner {
    switch: switch::Handle,
    netrom: Option<(Netrom, Running<router::Handle>)>,
    rose: Option<(Rose, Running<rose::Handle>)>,
    configured: Configured,
    routes: Routes,
}

impl Stack {
    pub(crate) fn new(switch: switch::Handle, netrom: Option<Netrom>, rose: Option<Rose>) -> Self {
        Self(Mutex::new(Inner {
            switch,
            netrom: netrom.map(|n| (n, None)),
            rose: rose.map(|r| (r, None)),
            configured: Configured::default(),
            routes: Routes::default(),
        }))
    }

    fn inner(&self) -> crate::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn offers_netrom(&self) -> bool {
        self.inner().netrom.is_some()
    }

    pub(crate) fn offers_rose(&self) -> bool {
        self.inner().rose.is_some()
    }

    pub(crate) fn router(&self) -> Option<router::Handle> {
        self.inner().router()
    }

    pub(crate) fn rose(&self) -> Option<rose::Handle> {
        self.inner().rose.as_ref()?.1.as_ref().map(|(handle, _)| handle.clone())
    }

    pub(crate) fn node(&self) -> Option<station::Id> {
        let inner = self.inner();
        let identity = inner.configured.identity();
        identity
            .netrom
            .as_ref()
            .map(|n| n.address)
            .or_else(|| identity.rose.as_ref().map(|r| r.ax25))
            .or_else(|| {
                inner.switch.radio_ports().into_iter().find_map(|p| identity.answers_on(p).address)
            })
    }

    pub(crate) fn configuration(&self) -> (u64, Identity) {
        let inner = self.inner();
        (inner.configured.generation(), inner.configured.identity().clone())
    }

    pub(crate) fn configure(
        &self,
        expected: Option<u64>,
        identity: Identity,
    ) -> Result<Outcome, Refused> {
        let mut inner = self.inner();
        inner.admits(&identity)?;
        let old = inner.configured.identity().clone();
        let applied = inner
            .configured
            .configure(expected, identity)
            .map_err(|changed| Refused::Changed { generation: changed.generation })?;
        if let Applied::Unchanged(_) = applied {
            return Ok(Outcome { applied, netrom_restarted: false });
        }
        let new = inner.configured.identity().clone();
        for port in inner.switch.radio_ports() {
            inner.switch.answer_on(port, new.answers_on(port));
        }
        let netrom_restarted = inner.netrom_changed(old.netrom.as_ref(), new.netrom.as_ref());
        inner.rose_changed(old.rose.as_ref(), new.rose.as_ref());
        Ok(Outcome { applied, netrom_restarted })
    }

    pub(crate) fn add_neighbor(&self, neighbor: Neighbor) -> Result<(), Refused> {
        let mut inner = self.inner();
        inner.admits_neighbor(&neighbor)?;
        let (at, route) = (neighbor.at, neighbor.static_route());
        let replaced = inner.routes.add_neighbor(neighbor);
        inner.neighbors_changed(at.port);
        let was_routed = replaced.is_some_and(|old| old.netrom.is_some());
        match (inner.router(), route) {
            (Some(router), Some(route)) => router.lock(route),
            (Some(router), None) if was_routed => router.unlock(at),
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn remove_neighbor(&self, at: Via<port::Num>) -> Result<(), Refused> {
        let mut inner = self.inner();
        let removed = inner.routes.remove_neighbor(at).map_err(|why| match why {
            NotRemoved::Unknown => Refused::UnknownNeighbor(at),
            NotRemoved::InUse => Refused::NeighborInUse(at),
        })?;
        inner.neighbors_changed(at.port);
        if removed.netrom.is_some()
            && let Some(router) = inner.router()
        {
            router.unlock(at);
        }
        Ok(())
    }

    pub(crate) fn add_rose(&self, route: RoseRoute) -> Result<(), Refused> {
        let mut inner = self.inner();
        if inner.rose.is_none() {
            return Err(Refused::NotOffered(NO_ROSE));
        }
        let at = route.via();
        inner.routes.add_rose(route).map_err(|UnknownNeighbor| Refused::UnknownNeighbor(at))?;
        inner.rose_routes_changed();
        Ok(())
    }

    pub(crate) fn remove_rose(&self, route: &RoseRoute) -> Result<bool, Refused> {
        let mut inner = self.inner();
        if inner.rose.is_none() {
            return Err(Refused::NotOffered(NO_ROSE));
        }
        let removed = inner.routes.remove_rose(route);
        if removed {
            inner.rose_routes_changed();
        }
        Ok(removed)
    }

    pub(crate) fn routes(&self) -> Routes {
        self.inner().routes.clone()
    }

    pub(crate) fn shutdown(&self) -> bool {
        let mut inner = self.inner();
        let mut panicked = false;
        if let Some((_, running)) = &mut inner.netrom {
            panicked |= stop(running.take(), "router", router::Handle::shutdown);
        }
        if let Some((_, running)) = &mut inner.rose {
            panicked |= stop(running.take(), "rose", rose::Handle::shutdown);
        }
        panicked
    }
}

fn stop<H>(running: Running<H>, what: &str, shutdown: fn(&H)) -> bool {
    let Some((handle, thread)) = running else {
        return false;
    };
    shutdown(&handle);
    !crate::served::joined(what, thread)
}

impl Inner {
    fn router(&self) -> Option<router::Handle> {
        self.netrom.as_ref()?.1.as_ref().map(|(handle, _)| handle.clone())
    }

    fn neighbors_changed(&self, on: port::Num) {
        let here = self.routes.neighbors().filter(|neighbor| neighbor.at.port == on);
        let known = here.map(|neighbor| {
            let Neighbor { via, mode, options, .. } = neighbor;
            let options = options.clone();
            (neighbor.at.id, port::Neighbor { via: via.clone(), mode: *mode, options })
        });
        if let Some(mac) = self.switch.mac(on) {
            mac.neighbors_are(known.collect());
        }
    }

    fn admits_neighbor(&self, neighbor: &Neighbor) -> Result<(), Refused> {
        if neighbor.netrom.is_some() && self.netrom.is_none() {
            return Err(Refused::NotOffered(NO_NETROM));
        }
        Ok(())
    }

    fn admits(&self, identity: &Identity) -> Result<(), Refused> {
        if identity.netrom.is_some() && self.netrom.is_none() {
            return Err(Refused::NotOffered(NO_NETROM));
        }
        if identity.rose.is_some() && self.rose.is_none() {
            return Err(Refused::NotOffered(NO_ROSE));
        }
        let Some(node) = &identity.netrom else {
            return Ok(());
        };
        let ports = self.switch.radio_ports();
        let answered = ports.iter().any(|&port| {
            let answers = identity.answers_on(port);
            answers.address == Some(node.address) || answers.digipeat.contains(&node.address)
        });
        if ports.is_empty() || answered { Ok(()) } else { Err(Refused::NotAnswered(node.address)) }
    }

    fn restart_netrom(&mut self) {
        let node = self.configured.identity().netrom.clone();
        let routes = self.routes.static_routes();
        let switch = self.switch.clone();
        let Some((netrom, running)) = &mut self.netrom else {
            return;
        };
        stop(running.take(), "router", router::Handle::shutdown);
        switch.netrom_neighbors_are(BTreeSet::new());
        let Some(node) = node else {
            return;
        };
        let setup = router::Setup {
            switch,
            node: node.address,
            alias: node.alias,
            own_addresses: node.own_addresses,
            config: netrom.config.clone(),
            routes,
            ports: netrom.ports.clone(),
            tap: netrom.tap.clone(),
        };
        match router::start(setup) {
            Ok(started) => *running = Some(started),
            Err(e) => tracing::error!(error = %e, "NET/ROM: the router did not start"),
        }
    }

    fn restart_rose(&mut self) {
        let node = self.configured.identity().rose.clone();
        let routes = self.routes.rose_table();
        let neighbors: BTreeSet<Via<port::Num>> =
            self.routes.rose().iter().map(RoseRoute::via).collect();
        let switch = self.switch.clone();
        let Some((rose, running)) = &mut self.rose else {
            return;
        };
        stop(running.take(), "rose", rose::Handle::shutdown);
        let Some(node) = node else {
            switch.rose_neighbors_are(BTreeSet::new());
            return;
        };
        switch.rose_neighbors_are(neighbors);
        let setup = rose::Setup {
            switch,
            address: node.address,
            node: node.ax25,
            routes,
            far_ends: rose::far_ends(&node.far_ends),
            params: rose.config.params,
            max_calls: rose.config.max_calls,
            out_of_order: rose.config.out_of_order,
            random: rose.random,
            clock: jiff::Timestamp::now,
            coverage: node.coverage,
            user_port: rose.config.user_port,
            users: rose.users.clone(),
            tap: rose.tap.clone(),
        };
        match rose::start(setup) {
            Ok(started) => *running = Some(started),
            Err(e) => tracing::error!(error = %e, "ROSE: the switch did not start"),
        }
    }

    fn netrom_changed(&mut self, old: Option<&NetromNode>, new: Option<&NetromNode>) -> bool {
        match (old, new) {
            (old, new) if old == new => false,
            (Some(old), Some(new)) if new.differs_only_in_own_addresses(old) => {
                if let Some(router) = self.router() {
                    router.own_are(new.own_addresses.clone());
                }
                false
            }
            _ => {
                self.restart_netrom();
                true
            }
        }
    }

    fn rose_changed(&mut self, old: Option<&RoseNode>, new: Option<&RoseNode>) {
        match (old, new) {
            (old, new) if old == new => {}
            (Some(old), Some(new)) if new.differs_only_in_far_ends(old) => {
                self.rose_far_ends_changed(new);
            }
            _ => self.restart_rose(),
        }
    }

    fn rose_far_ends_changed(&self, node: &RoseNode) {
        if let Some((_, Some((handle, _)))) = &self.rose {
            handle.far_ends_are(rose::far_ends(&node.far_ends));
        }
    }

    fn rose_routes_changed(&mut self) {
        let neighbors: BTreeSet<Via<port::Num>> =
            self.routes.rose().iter().map(RoseRoute::via).collect();
        let table = self.routes.rose_table();
        let Some((_, Some((handle, _)))) = &self.rose else {
            return;
        };
        handle.route(table);
        self.switch.rose_neighbors_are(neighbors);
    }
}

#[cfg(test)]
pub(crate) mod tests;
