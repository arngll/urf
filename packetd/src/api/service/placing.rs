// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use tonic::Status;
use urf::packet::calls::{Ax25, Netrom, Protocol, Rose};
use urf::packet::link::Link;
use urf::packet::status;
use urf::packet::wire::{self, Local, Malformed, Settings, Via};
use urf::rose::codec::packet::Lci;
use urf::station;
use urf::{ax25, netrom, rose};

use super::addresses::not_configured;
use super::{Service, not_offered, stopping};
use crate::api::dialing::{NotPlaced, Placed, Placing};
use crate::api::names::{Lists, Name};
use crate::api::rings::{self, Rings, pid_given};
use crate::api::route::{ByFlexnet, NotRouted, Port, Route};
use crate::api::{Number, Refused};
use crate::identity::{Neighbor, RoseNode};
use crate::listener::{Called, Kind};
use crate::router::{self, FirstHop};
use crate::switch::{Beneath, CallRefused, IfLinked};
use crate::{port, switch};

pub(super) struct From<'a, P: Protocol> {
    pub(super) client: Number,
    pub(super) name: &'a P::Name,
    pub(super) source: P::Source,
}

fn ready<P: Rings>(placed: Result<Placed<P>, NotPlaced>) -> Placing<P> {
    Box::pin(std::future::ready(placed))
}

fn several_ports(field: &str) -> Status {
    Malformed::new(field, "the first hop is a neighbor on several ports").into()
}

fn through_loopback(node: station::Id) -> ax25::wire::NeighborLinked {
    ax25::wire::NeighborLinked { neighbor: node, link: port::loopback_link(), local: node }
}

fn link_of(switch: &switch::Handle) -> impl Fn(Beneath) -> Link + Send + use<> {
    let switch = switch.clone();
    move |beneath| switch.link_on(beneath)
}

fn listed_pid(
    name: &ax25::wire::Name,
    options: &[ax25::wire::Setting],
) -> Result<Option<ax25::wire::ClientPid>, Malformed> {
    let ax25::wire::Role::Station { lists: Some(listed), .. } = &name.role else { return Ok(None) };
    match pid_given(options) {
        Some(pid) if listed.pids.contains(pid) => Ok(Some(pid)),
        Some(pid) => {
            let why = format!("{:#04X} is not a PID the endpoint lists", u8::from(pid));
            Err(Malformed::new("dial.options", why))
        }
        None => Err(Malformed::new(
            "dial.options",
            "the endpoint lists PIDs and the call names none of them",
        )),
    }
}

fn may_go_out_on(name: &ax25::wire::Name, port: &port::Name) -> bool {
    name.ports.is_empty() || name.ports.contains(port)
}

impl Service {
    pub(super) fn ours(&self, client: Number, name: Name) -> Result<(), Status> {
        if let Name::Ax25 { lists, .. } = name {
            self.admits_ax25(lists.pid())?;
        }
        Ok(self.live().names.free_for(client, name)?)
    }

    fn may_call_from(
        &self,
        client: Number,
        name: &ax25::wire::Name,
        dial: &ax25::wire::Dial,
        (port, source): (port::Num, station::Id),
    ) -> Result<(), Status> {
        let pid = pid_given(&dial.options);
        if matches!(name.role, ax25::wire::Role::CallsOnly(_)) {
            if pid.is_some() {
                let why = "a call from an endpoint that only places calls names no PID";
                return Err(Malformed::new("dial.options", why).into());
            }
            return Ok(());
        }
        let lists = Lists::Pid(pid.unwrap_or(ax25::wire::ClientPid::TEXT).into());
        self.ours(client, Name::Ax25 { port, station: source.into(), lists })
    }

    fn names_a_bound_port(
        &self,
        name: &ax25::wire::Name,
        dial: &ax25::wire::Dial,
    ) -> Result<(), Status> {
        let Some(port) = &dial.port else { return Ok(()) };
        if self.port_named(port, "dial.port")? == port::LOCAL || may_go_out_on(name, port) {
            return Ok(());
        }
        let why = format!("the endpoint is not bound on port {port}");
        Err(Malformed::new("dial.port", why).into())
    }

    fn ports_for(&self, name: &ax25::wire::Name) -> Vec<Port> {
        let switch = &self.0.switch;
        let port = |num| {
            let described = switch.mac(num)?.described();
            Some(Port { num, address: switch.identity_on(num).map(|ours| ours.id()), described })
        };
        let ports = switch.radio_ports().into_iter().filter_map(port);
        ports.filter(|port| may_go_out_on(name, &port.described.name)).collect()
    }

    fn neighbors_on(&self, ports: &[Port]) -> Vec<Neighbor> {
        let on_one = |known: &&Neighbor| ports.iter().any(|port| port.num == known.at.port);
        self.0.stack.routes().neighbors().filter(on_one).cloned().collect()
    }

    fn route(
        &self,
        source: station::Id,
        name: &ax25::wire::Name,
        dial: &ax25::wire::Dial,
        flexnet: Option<ByFlexnet>,
    ) -> Result<Option<Route>, Status> {
        let called = Called::Station(dial.destination);
        let answered_here = self.0.switch.listeners().answers_at(Kind::Ax25, called);
        let ports = self.ports_for(name);
        let neighbors = self.neighbors_on(&ports);
        match Route::of(source, dial, answered_here, &ports, &neighbors, flexnet) {
            Ok(route) => Ok(Some(route)),
            Err(NotRouted::NoRoute) => Ok(None),
            Err(NotRouted::NoSuchPort) => {
                let named = dial.port.as_ref().map(ToString::to_string).unwrap_or_default();
                let why = format!("there is no port {named}");
                let malformed = Malformed::new("dial.port", why);
                Err(status::field(ErrorReason::NoSuchPort, &malformed))
            }
            Err(NotRouted::ModeNotOffered) => {
                let malformed = Malformed::new("dial.mode", "the port does not offer it");
                Err(status::field(ErrorReason::ModeNotOffered, &malformed))
            }
            Err(NotRouted::SeveralPorts) => Err(several_ports("dial.port")),
        }
    }

    async fn reached_by_flexnet(&self, destination: station::Id) -> Option<ByFlexnet> {
        let flexnet = self.0.stack.flexnet()?;
        let reached = flexnet.resolve(destination).await.ok()??;
        Some(ByFlexnet { node: flexnet.node(), reached })
    }

    pub(super) fn place_ax25(
        &self,
        &From { client, name, source }: &From<'_, Ax25>,
        dial: &ax25::wire::Dial,
    ) -> Result<Placing<Ax25>, Status> {
        self.names_a_bound_port(name, dial)?;
        let service = self.clone();
        let name = name.clone();
        let dial = dial.clone();
        Ok(Box::pin(async move {
            let flexnet = service.reached_by_flexnet(dial.destination).await;
            let from = From { client, name: &name, source };
            match name.role {
                ax25::wire::Role::Station { .. } | ax25::wire::Role::CallsOnly(_) => {
                    service.place_from_station(&from, &dial, flexnet)
                }
                ax25::wire::Role::Digipeater(digipeater) => {
                    service.place_through(digipeater, &from, &dial, flexnet)
                }
            }
        }))
    }

    fn place_through(
        &self,
        digipeater: station::Id,
        &From { name, source, .. }: &From<'_, Ax25>,
        dial: &ax25::wire::Dial,
        flexnet: Option<ByFlexnet>,
    ) -> Result<Placed<Ax25>, NotPlaced> {
        if pid_given(&dial.options).is_some() {
            let why = "a call placed for another station names no PID";
            return Err(Malformed::new("dial.options", why).into());
        }
        let Some(Route::Port { port, repeated: node, via }) =
            self.route(digipeater, name, dial, flexnet)?
        else {
            return Err(NotPlaced::Failed(Local::NoRoute));
        };
        let behind: Vec<station::Id> =
            dial.behalf.iter().flat_map(|behalf| behalf.behind.iter().copied()).collect();
        let repeated: Vec<station::Id> =
            behind.iter().copied().chain([digipeater]).chain(node).collect();
        if repeated.len() + via.len() > ax25::codec::MAX_DIGIPEATERS {
            return Err(NotPlaced::Failed(Local::NoRoute));
        }
        let next = via.first().copied().unwrap_or(dial.destination);
        let mode = self.0.switch.mode_to(port, next, dial.mode);
        let route = switch::Route::along(repeated, via.to_vec());
        let link = link_of(&self.0.switch);
        let caller = ax25::wire::Caller {
            remote: dial.destination,
            local: source,
            via: via.clone(),
            link: link(Beneath::Port(port, mode)),
            version: None,
            rides_link: false,
            pid: ax25::wire::ClientPid::TEXT,
            behind: rings::path(behind),
        };
        let key = switch::LinkKey { port, remote: dial.destination, local: source };
        let options = dial.options.clone();
        let carries = Ax25::carries(name, &caller, &options, &self.0.switch);
        let placed =
            self.0.switch.dial_along(key, route, mode, &dial.options).map(|session| Placed {
                session,
                carries,
                live: Settings::default(),
                established: Box::new(move |up| Ax25::established(&caller, up, &options, link)),
            });
        placed.map_err(not_placed)
    }

    fn place_from_station(
        &self,
        &From { client, name, source }: &From<'_, Ax25>,
        dial: &ax25::wire::Dial,
        flexnet: Option<ByFlexnet>,
    ) -> Result<Placed<Ax25>, NotPlaced> {
        let Some(route) = self.route(source, name, dial, flexnet)? else {
            return Err(NotPlaced::Failed(Local::NoRoute));
        };
        let (port, via) = match &route {
            Route::Loopback => (port::LOCAL, Via::DIRECT),
            Route::Port { port, via, .. } => (*port, via.clone()),
        };
        let next = via.first().copied().unwrap_or(dial.destination);
        let mode = self.0.switch.mode_to(port, next, dial.mode);
        Ax25::may_be_given(name, &dial.options).map_err(|why| why.within("dial"))?;
        let listed = listed_pid(name, &dial.options)?;
        let pid = pid_given(&dial.options).unwrap_or(ax25::wire::ClientPid::TEXT);
        self.may_call_from(client, name, dial, (port, source))?;
        let link = link_of(&self.0.switch);
        let caller = ax25::wire::Caller {
            remote: dial.destination,
            local: source,
            via,
            link: link(Beneath::Port(port, mode)),
            version: None,
            rides_link: false,
            pid,
            behind: Via::DIRECT,
        };
        let options = dial.options.clone();
        let carries = Ax25::carries(name, &caller, &options, &self.0.switch);
        let if_linked = Ax25::may_join(&caller, &dial.options)
            .map_or(IfLinked::Refuse(CallRefused::NotLive), |()| IfLinked::Ride);
        let placed =
            route.place(&self.0.switch, source, dial, mode, listed, if_linked).map(|session| {
                Placed {
                    live: if session.rides() { options.clone() } else { Settings::default() },
                    session,
                    carries,
                    established: Box::new(move |up| Ax25::established(&caller, up, &options, link)),
                }
            });
        placed.map_err(not_placed)
    }

    pub(super) fn place_netrom(
        &self,
        &From { name, source: user, .. }: &From<'_, Netrom>,
        dial: &netrom::wire::Dial,
    ) -> Result<Placing<Netrom>, Status> {
        if !self.0.stack.offers_netrom() {
            return Err(not_offered("NET/ROM"));
        }
        let router = self.0.stack.router().ok_or_else(|| not_configured("NET/ROM"))?;
        let through = dial.through.as_ref().map(|hop| {
            let named = hop.port.as_ref();
            let port = named.map(|name| self.port_named(name, "dial.through.port")).transpose()?;
            Ok::<_, Status>(FirstHop { neighbor: hop.neighbor, port })
        });
        let call = router::Call {
            called: dial.destination,
            from: name.whole_address(),
            user,
            through: through.transpose()?,
            settings: dial.options.clone(),
        };
        let (session, placed) = router.connect(call).map_err(|router::NoRouter| stopping())?;
        let (node, link) = (router.node(), link_of(&self.0.switch));
        let carries = wire::Kind::of(&dial.options).into();
        Ok(Box::pin(async move {
            let placed = placed.await.map_err(|_| NotPlaced::Failed(Local::Stopping))?;
            let reached = placed.map_err(|why| match why {
                router::NotPlaced::NoRoute => NotPlaced::Failed(Local::NoRoute),
                router::NotPlaced::Stopping => NotPlaced::Failed(Local::Stopping),
                router::NotPlaced::Full => NotPlaced::Failed(Local::NoRoom),
                router::NotPlaced::SeveralPorts => {
                    NotPlaced::Refused(several_ports("dial.through.port"))
                }
            })?;
            let caller = netrom::wire::Caller {
                remote: netrom::wire::Address { node: reached.node, user: reached.node },
                local: user,
                window: u32::from(reached.window.get()),
                through: through_loopback(node),
            };
            let local = netrom::wire::Address { node: reached.origin, user };
            let established = Box::new(move |up: &_| {
                let established = Netrom::established(&caller, up, &[], link);
                netrom::wire::Established { local, ..established }
            });
            Ok(Placed { session, established, carries, live: Settings::default() })
        }))
    }

    fn rose_at(
        &self,
        address: urf::rose::Address,
    ) -> Result<(crate::rose::Handle, RoseNode), Status> {
        let node = self.rose_node_at(address)?;
        let thread = self.0.stack.rose().ok_or_else(|| not_configured("ROSE"))?;
        Ok((thread, node))
    }

    pub(super) fn place_rose(
        &self,
        &From { source: local, .. }: &From<'_, Rose>,
        dial: &rose::wire::Dial,
    ) -> Result<Placing<Rose>, Status> {
        if !self.0.stack.offers_rose() {
            return Err(not_offered("ROSE"));
        }
        let (thread, node) = self.rose_at(local.address)?;
        let ax25 = dial.called.unwrap_or(local.ax25);
        let caller = rose::wire::Caller {
            remote: rose::wire::Party { address: dial.destination, ax25: Some(ax25) },
            local: local.into(),
            via: dial.via.called().clone(),
            called_via: dial.via.calling().clone(),
            user_data: dial.user_data.clone(),
            through: through_loopback(node.ax25),
            lci: Lci::ZERO,
            random_number: None,
        };
        let link = link_of(&self.0.switch);
        let carries = wire::Kind::of(&dial.options).into();
        let session =
            thread.connect(local, dial.clone()).map_err(|crate::rose::NoRose| stopping())?;
        let established = Box::new(move |up: &_| Rose::established(&caller, up, &[], link));
        Ok(ready(Ok(Placed { session, established, carries, live: Settings::default() })))
    }
}

fn not_placed(refused: CallRefused) -> NotPlaced {
    match refused {
        CallRefused::Stopping => NotPlaced::Failed(Local::Stopping),
        CallRefused::AtCapacity => NotPlaced::Failed(Local::NoRoom),
        CallRefused::AlreadyLinked => NotPlaced::Failed(Local::AlreadyLinked),
        CallRefused::NotLive => NotPlaced::Refused(Refused::NotLive.into()),
    }
}
