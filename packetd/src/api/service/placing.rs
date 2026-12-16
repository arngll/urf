// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use tonic::Status;
use urf::types::station;
use urf::wire::calls::{Ax25, Netrom, Rose};
use urf::wire::link::Link;
use urf::wire::{Local, Malformed, Via, ax25, netrom, rose, status};

use super::{Service, not_offered, stopping};
use crate::api::Number;
use crate::api::dialing::{NotPlaced, Placed, Placing};
use crate::api::names::Name;
use crate::api::rings::Rings;
use crate::api::route::{NotRouted, Port, Route};
use crate::listener::{Called, Kind};
use crate::router::{self, FirstHop};
use crate::switch::{Beneath, CallRefused};
use crate::{port, switch};

fn ready<P: Rings>(placed: Result<Placed<P>, NotPlaced>) -> Placing<P> {
    Box::pin(std::future::ready(placed))
}

fn not_configured(protocol: &str) -> Status {
    let why = format!("the station's identity names no {protocol} node");
    status::refused(ErrorReason::NotConfigured, why)
}

fn several_ports(field: &str) -> Status {
    Malformed::new(field, "the first hop is a neighbor on several ports").into()
}

fn through_loopback(node: station::Id) -> ax25::NeighborLinked {
    ax25::NeighborLinked { neighbor: node, link: port::loopback_link() }
}

fn link_of(switch: &switch::Handle) -> impl Fn(Beneath) -> Link + Send + use<> {
    let switch = switch.clone();
    move |beneath| switch.link_on(beneath)
}

impl Service {
    pub(super) fn ours(&self, client: Number, name: Name) -> Result<(), Status> {
        Ok(self.live().names.free_for(client, name)?)
    }

    fn route(&self, dial: &ax25::Dial) -> Result<Option<Route>, Status> {
        let switch = &self.0.switch;
        let described = switch.port_list().into_iter();
        let ports: Vec<Port> = described
            .filter(|port| port.id != port::LOCAL)
            .map(|port| Port {
                num: port.id,
                callsign: switch.identity_on(port.id).map(|ours| ours.id()),
                link: switch.link_on(Beneath::Port(port.id, None)),
            })
            .collect();
        let called = Called::Station(dial.destination);
        let answered_here = switch.listeners().answers_at(Kind::Ax25, called);
        match Route::of(dial, answered_here, &ports, &[]) {
            Ok(route) => Ok(Some(route)),
            Err(NotRouted::NoRoute) => Ok(None),
            Err(NotRouted::NoSuchPort) => {
                let named = dial.port.as_ref().map(ToString::to_string).unwrap_or_default();
                let why = format!("there is no port {named}");
                let malformed = Malformed::new("dial.port", why);
                Err(status::field(ErrorReason::NoSuchPort, malformed))
            }
            Err(NotRouted::ModeNotOffered) => {
                let malformed = Malformed::new("dial.mode", "the port does not offer it");
                Err(status::field(ErrorReason::ModeNotOffered, malformed))
            }
            Err(NotRouted::SeveralPorts) => Err(several_ports("dial.port")),
        }
    }

    pub(super) fn place_ax25(
        &self,
        client: Number,
        dial: &ax25::Dial,
    ) -> Result<Placing<Ax25>, Status> {
        let Some(route) = self.route(dial)? else {
            return Ok(ready(Err(NotPlaced::Failed(Local::NoRoute))));
        };
        let (port, via) = match &route {
            Route::Loopback => (port::LOCAL, Via::DIRECT),
            Route::Port { port, via } => (*port, via.clone()),
        };
        let next = via.first().copied().unwrap_or(dial.destination);
        let mode = self.0.switch.mode_to(port, next, dial.mode);
        self.ours(client, Name::Ax25 { port, station: dial.source.into() })?;
        let link = link_of(&self.0.switch);
        let caller = ax25::Caller {
            remote: dial.destination,
            local: dial.source,
            via,
            link: link(Beneath::Port(port, mode)),
            version: None,
            on_layer3_link: false,
        };
        let options = dial.options.clone();
        let placed = match route.place(&self.0.switch, dial, mode) {
            Ok(session) => Ok(Placed {
                session,
                established: Box::new(move |up| Ax25::established(&caller, up, &options, link)),
            }),
            Err(CallRefused::AtCapacity) => Err(NotPlaced::Failed(Local::NoRoom)),
            Err(CallRefused::AlreadyLinked) => Err(NotPlaced::Failed(Local::AlreadyLinked)),
        };
        Ok(ready(placed))
    }

    pub(super) fn place_netrom(
        &self,
        client: Number,
        dial: &netrom::Dial,
    ) -> Result<Placing<Netrom>, Status> {
        if !self.0.stack.offers_netrom() {
            return Err(not_offered("NET/ROM"));
        }
        let router = self.0.stack.router().ok_or_else(|| not_configured("NET/ROM"))?;
        self.ours(client, Name::Netrom(dial.user.into()))?;
        let through = dial.through.as_ref().map(|hop| {
            let named = hop.port.as_ref();
            let port = named.map(|name| self.port_named(name, "dial.through.port")).transpose()?;
            Ok::<_, Status>(FirstHop { neighbor: hop.neighbor, port })
        });
        let user = dial.user;
        let call = router::Call {
            called: dial.destination,
            user,
            through: through.transpose()?,
            settings: dial.options.clone(),
        };
        let (session, placed) = router.connect(call).map_err(|router::NoRouter| stopping())?;
        let (node, link) = (router.node(), link_of(&self.0.switch));
        Ok(Box::pin(async move {
            let reached = match placed.await {
                Ok(Ok(reached)) => reached,
                Ok(Err(router::NotPlaced::NoRoute)) => {
                    return Err(NotPlaced::Failed(Local::NoRoute));
                }
                Ok(Err(router::NotPlaced::Full)) => return Err(NotPlaced::Failed(Local::NoRoom)),
                Ok(Err(router::NotPlaced::SeveralPorts)) => {
                    return Err(NotPlaced::Refused(several_ports("dial.through.port")));
                }
                Err(_) => return Err(NotPlaced::Failed(Local::Stopping)),
            };
            let caller = netrom::Caller {
                remote: netrom::Address { node: reached.node, user: reached.node },
                local: user,
                window: u32::from(reached.window.get()),
                through: through_loopback(node),
            };
            let local = netrom::Address { node, user };
            let established = Box::new(move |up: &_| {
                let established = Netrom::established(&caller, up, &[], link);
                netrom::Established { local, ..established }
            });
            Ok(Placed { session, established })
        }))
    }

    pub(super) fn place_rose(
        &self,
        client: Number,
        dial: &rose::Dial,
    ) -> Result<Placing<Rose>, Status> {
        if !self.0.stack.offers_rose() {
            return Err(not_offered("ROSE"));
        }
        let (_, identity) = self.0.stack.configuration();
        let (Some(thread), Some(node)) = (self.0.stack.rose(), identity.rose) else {
            return Err(not_configured("ROSE"));
        };
        let local = rose::Station { address: thread.address(), callsign: dial.user };
        self.ours(client, Name::Rose(local))?;
        let callsign = dial.called.unwrap_or(dial.user);
        let caller = rose::Caller {
            remote: rose::Station { address: dial.destination, callsign },
            local,
            via: dial.via.clone(),
            through: through_loopback(node.callsign),
        };
        let link = link_of(&self.0.switch);
        let session = thread.connect(dial.clone()).map_err(|crate::rose::NoRose| stopping())?;
        let established = Box::new(move |up: &_| Rose::established(&caller, up, &[], link));
        Ok(ready(Ok(Placed { session, established })))
    }
}
