// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use protocol::netrom::routing::Via;
use urf::rose::wire::NamedNode;
use urf::station;
use urf::station::wire::Step;

use crate::config::{DEFAULT_DISCONNECT_WITHIN, NetromConfig, PortNetrom, RoseConfig};
use crate::flexnet;
use crate::identity::{
    Applied, Configured, Identity, Neighbor, NetromNode, NotRemoved, RoseNode, RoseRoute, Routes,
    UnknownNeighbor,
};
use crate::port;
use crate::rose;
use crate::router;
use crate::switch::{self, Owner};
use crate::sync::Mutex;

pub(crate) struct Netrom {
    pub(crate) config: NetromConfig,
    pub(crate) ports: BTreeMap<port::Num, PortNetrom>,
    pub(crate) tap: switch::Tap,
}

pub(crate) struct Rose {
    pub(crate) config: RoseConfig,
    pub(crate) tap: switch::Tap,
    pub(crate) random: fn() -> u8,
}

const NO_NETROM: &str = "this node does no NET/ROM";
const NO_NETROM_ON_PORT: &str = "the port does no NET/ROM";
const NO_ROSE: &str = "this node does no ROSE";
const NO_FLEXNET: &str = "this node does no FlexNet";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    Changed { generation: u64 },
    NotOffered(&'static str),
    NoArngllAddress,
    UnknownNeighbor(Via<port::Num>),
    NeighborInUse(Via<port::Num>, Owner),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub(crate) applied: Applied,
    pub(crate) netrom_restarted: bool,
}

pub(crate) struct Stack {
    inner: Mutex<Inner>,
    disconnect_within: Duration,
    quiescing_since: OnceLock<Instant>,
}

type Running<H> = Option<(H, JoinHandle<()>)>;

struct Inner {
    switch: switch::Handle,
    netrom: Option<(Netrom, Running<router::Handle>)>,
    rose: Option<(Rose, Running<rose::Handle>)>,
    flexnet: Option<(switch::Tap, Running<flexnet::Handle>)>,
    configured: Configured,
    routes: Routes,
}

impl Stack {
    pub(crate) fn new(
        switch: switch::Handle,
        netrom: Option<Netrom>,
        rose: Option<Rose>,
        flexnet: Option<switch::Tap>,
    ) -> Self {
        let inner = Inner {
            switch,
            netrom: netrom.map(|n| (n, None)),
            rose: rose.map(|r| (r, None)),
            flexnet: flexnet.map(|tap| (tap, None)),
            configured: Configured::default(),
            routes: Routes::default(),
        };
        Self {
            inner: Mutex::new(inner),
            disconnect_within: DEFAULT_DISCONNECT_WITHIN,
            quiescing_since: OnceLock::new(),
        }
    }

    pub(crate) fn disconnecting_within(self, within: Duration) -> Self {
        Self { disconnect_within: within, ..self }
    }

    pub(crate) fn disconnect_within(&self) -> Duration {
        self.disconnect_within
    }

    fn inner(&self) -> crate::sync::MutexGuard<'_, Inner> {
        self.inner.lock()
    }

    pub(crate) fn offers_netrom(&self) -> bool {
        self.inner().netrom.is_some()
    }

    pub(crate) fn offers_rose(&self) -> bool {
        self.inner().rose.is_some()
    }

    pub(crate) fn offers_flexnet(&self) -> bool {
        self.inner().flexnet.is_some()
    }

    pub(crate) fn router(&self) -> Option<router::Handle> {
        self.inner().router()
    }

    pub(crate) fn rose(&self) -> Option<rose::Handle> {
        self.inner().rose()
    }

    pub(crate) fn flexnet(&self) -> Option<flexnet::Handle> {
        self.inner().flexnet()
    }

    pub(crate) fn node(&self) -> Option<station::Id> {
        let inner = self.inner();
        let identity = inner.configured.identity();
        identity.node_address().or_else(|| {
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
        inner.switch.neighbors_are(Owner::Rose, inner.rose_neighbors());
        for port in inner.switch.radio_ports() {
            inner.switch.answer_on(port, inner.answers_on(port));
        }
        let netrom_restarted = inner.netrom_changed(old.netrom.as_ref(), new.netrom.as_ref());
        inner.rose_changed(old.rose.as_ref(), new.rose.as_ref());
        if old.flexnet != new.flexnet {
            inner.restart_flexnet();
        }
        Ok(Outcome { applied, netrom_restarted })
    }

    pub(crate) fn start_ports(&self) -> Step {
        let inner = self.inner();
        let step = inner.switch.start_ports();
        if step == Step::Taken {
            inner.router().iter().for_each(router::Handle::ports_started);
            inner.rose().iter().for_each(rose::Handle::ports_started);
        }
        step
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
        let inner = &mut *self.inner();
        let removed = inner.routes.remove_neighbor(at, inner.configured.identity());
        let removed = removed.map_err(|why| match why {
            NotRemoved::Unknown => Refused::UnknownNeighbor(at),
            NotRemoved::InUse(by) => Refused::NeighborInUse(at, by),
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

    pub(crate) fn add_rose_node(&self, node: NamedNode) -> Result<(), Refused> {
        let mut inner = self.inner();
        if inner.rose.is_none() {
            return Err(Refused::NotOffered(NO_ROSE));
        }
        inner.routes.add_rose_node(node);
        Ok(())
    }

    pub(crate) fn remove_rose_node(&self, node: &NamedNode) -> Result<bool, Refused> {
        let mut inner = self.inner();
        if inner.rose.is_none() {
            return Err(Refused::NotOffered(NO_ROSE));
        }
        Ok(inner.routes.remove_rose_node(node))
    }

    pub(crate) fn routes(&self) -> Routes {
        self.inner().routes.clone()
    }

    pub(crate) fn quiesce(&self) -> usize {
        let since = *self.quiescing_since.get_or_init(Instant::now);
        let deadline = since + self.disconnect_within;
        let (switch, router, rose, flexnet) = {
            let inner = self.inner();
            (inner.switch.clone(), inner.router(), inner.rose(), inner.flexnet())
        };
        switch.take_no_more_links();
        let layers =
            [router.map(|r| r.quiesce()), rose.map(|r| r.quiesce()), flexnet.map(|f| f.quiesce())];
        for down in layers.into_iter().flatten() {
            let _ = down.recv_deadline(deadline);
        }
        let _ = switch.quiesce_links().recv_deadline(deadline);
        switch.links_up()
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
        if let Some((_, running)) = &mut inner.flexnet {
            panicked |= stop(running.take(), "flexnet", flexnet::Handle::shutdown);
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

    fn rose(&self) -> Option<rose::Handle> {
        self.rose.as_ref()?.1.as_ref().map(|(handle, _)| handle.clone())
    }

    fn flexnet(&self) -> Option<flexnet::Handle> {
        self.flexnet.as_ref()?.1.as_ref().map(|(handle, _)| handle.clone())
    }

    fn runs_netrom_on(&self, port: port::Num) -> bool {
        self.netrom.as_ref().is_some_and(|(netrom, _)| netrom.ports.contains_key(&port))
    }

    fn answers_on(&self, port: port::Num) -> port::Answers {
        let mut answers = self.configured.identity().answers_on(port);
        if !self.runs_netrom_on(port) {
            answers.layer3.remove(&Owner::Netrom);
        }
        answers
    }

    fn neighbors_changed(&self, on: port::Num) {
        let here = self.routes.neighbors().filter(|neighbor| neighbor.at.port == on);
        let known = here.map(|neighbor| {
            let Neighbor { at, via, mode, netrom: _, max_calls, options } = neighbor;
            let known = port::Neighbor {
                via: via.clone(),
                mode: *mode,
                max_calls: *max_calls,
                options: options.clone(),
            };
            (at.id, known)
        });
        if let Some(mac) = self.switch.mac(on) {
            mac.neighbors_are(known.collect());
        }
        if let Some(flexnet) = self.flexnet() {
            flexnet.neighbors_are(self.routes.neighbors().cloned().collect());
        }
    }

    fn admits_neighbor(&self, neighbor: &Neighbor) -> Result<(), Refused> {
        if neighbor.netrom.is_none() {
            return Ok(());
        }
        if self.netrom.is_none() {
            return Err(Refused::NotOffered(NO_NETROM));
        }
        if !self.runs_netrom_on(neighbor.at.port) {
            return Err(Refused::NotOffered(NO_NETROM_ON_PORT));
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
        if identity.flexnet.is_some() && self.flexnet.is_none() {
            return Err(Refused::NotOffered(NO_FLEXNET));
        }
        if identity.arngll.is_none() && self.switch.has_spanning_tree() {
            return Err(Refused::NoArngllAddress);
        }
        Ok(())
    }

    fn restart_netrom(&mut self) {
        let node = self.configured.identity().netrom.clone();
        let routes = self.routes.static_routes();
        let switch = self.switch.clone();
        let Some((netrom, running)) = &mut self.netrom else {
            return;
        };
        stop(running.take(), "router", router::Handle::shutdown);
        switch.neighbors_are(Owner::Netrom, BTreeSet::new());
        let Some(node) = node else {
            return;
        };
        let setup = router::Setup {
            switch,
            node: node.id,
            alias: node.alias,
            addresses: node.addresses,
            config: netrom.config.clone(),
            routes,
            ports: netrom.ports.clone(),
            tap: netrom.tap.open(),
        };
        match router::start(setup) {
            Ok(started) => *running = Some(started),
            Err(e) => tracing::error!(error = %e, "NET/ROM: the router did not start"),
        }
    }

    fn restart_rose(&mut self) {
        let node = self.configured.identity().rose.clone();
        let routes = self.routes.rose_table();
        let switch = self.switch.clone();
        let Some((rose, running)) = &mut self.rose else {
            return;
        };
        stop(running.take(), "rose", rose::Handle::shutdown);
        let Some(node) = node else {
            return;
        };
        let setup = rose::Setup {
            switch,
            address: node.address,
            node: node.ax25,
            routes,
            far_ends: rose::far_ends(&node.far_ends),
            params: rose.config.params,
            out_of_order: rose.config.out_of_order,
            random: rose.random,
            clock: jiff::Timestamp::now,
            coverage: node.coverage,
            user_port: rose.config.user_access.and_then(|access| access.port),
            user_link_resets: rose.config.user_access.is_none_or(|access| access.link_resets),
            tap: rose.tap.open(),
        };
        match rose::start(setup) {
            Ok(started) => *running = Some(started),
            Err(e) => tracing::error!(error = %e, "ROSE: the switch did not start"),
        }
    }

    fn restart_flexnet(&mut self) {
        let node = self.configured.identity().flexnet.clone();
        let configured = self.routes.neighbors().cloned().collect();
        let Some((tap, running)) = &mut self.flexnet else {
            return;
        };
        stop(running.take(), "flexnet", flexnet::Handle::shutdown);
        self.switch.flexnet_neighbors_are(&BTreeMap::new());
        self.switch.relaxed_flexnet_neighbors_are(BTreeSet::new());
        let Some(node) = node else {
            return;
        };
        let setup = flexnet::Setup {
            switch: self.switch.clone(),
            node,
            neighbors: configured,
            tap: tap.open(),
        };
        match flexnet::start(setup) {
            Ok(started) => *running = Some(started),
            Err(e) => tracing::error!(error = %e, "FlexNet: the thread did not start"),
        }
    }

    fn netrom_changed(&mut self, old: Option<&NetromNode>, new: Option<&NetromNode>) -> bool {
        match (old, new) {
            (old, new) if old == new => false,
            (Some(old), Some(new)) if new.only_gains_addresses_on(old) => {
                if let Some(router) = self.router() {
                    router.addresses_are(new.addresses.clone());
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

    fn rose_neighbors(&self) -> BTreeSet<Via<port::Num>> {
        if self.configured.identity().rose.is_none() {
            return BTreeSet::new();
        }
        self.routes.rose().iter().map(RoseRoute::via).collect()
    }

    fn rose_routes_changed(&mut self) {
        self.switch.neighbors_are(Owner::Rose, self.rose_neighbors());
        if let Some((_, Some((handle, _)))) = &self.rose {
            handle.route(self.routes.rose_table());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
