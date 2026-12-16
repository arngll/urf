// SPDX-License-Identifier: ISC

use protocol::netrom::routing::Via;
use urf::wire::netrom::NeighborSettings;

use super::*;
use crate::identity::{Neighbor, RoseRoute, StaticRoute};

fn reply<T>(message: T) -> Response<T> {
    Response::new(message)
}

fn not_offered(what: &str) -> Status {
    status(tonic::Code::Unimplemented, v1::ErrorReason::ProtocolNotOffered, what)
}

fn not_configured(what: &str) -> Status {
    status(tonic::Code::FailedPrecondition, v1::ErrorReason::NotConfigured, what)
}

fn first_number(number: Number) -> u64 {
    number.0
}

struct Placing {
    protocol: Kind,
    established: v1::established::Protocol,
    session: Result<crate::session::Session, v1::local::Reason>,
    paclen: Option<NonZeroU16>,
    outstanding: bool,
    holds: Vec<Held>,
}

fn stack_refused(why: crate::stack::Refused) -> Status {
    match why {
        crate::stack::Refused::Changed { generation } => status(
            tonic::Code::Aborted,
            v1::ErrorReason::ConfigurationChanged,
            &format!("the identity in force is generation {generation}"),
        ),
        crate::stack::Refused::NotOffered(what) => not_offered(what),
        crate::stack::Refused::NotAnswered(id) => {
            wire::malformed("netrom.callsign", &format!("no port answers as {id}"))
        }
        crate::stack::Refused::UnknownNeighbor(at) | crate::stack::Refused::NeighborInUse(at) => {
            wire::malformed("neighbour", &format!("{} cannot be used or removed", at.id))
        }
    }
}

fn backlog(asked: Option<u32>) -> Result<NonZeroUsize, Status> {
    asked
        .map(|n| {
            usize::try_from(n)
                .ok()
                .filter(|n| (1..=MAX_BACKLOG).contains(n))
                .and_then(NonZeroUsize::new)
                .ok_or_else(|| wire::malformed("backlog", "not 1 to 1024"))
        })
        .transpose()
        .map(|n| n.unwrap_or(DEFAULT_BACKLOG))
}

fn alias_in_use() -> Status {
    status(
        tonic::Code::AlreadyExists,
        v1::ErrorReason::AliasInUse,
        "another callsign advertises that alias",
    )
}

impl Service {
    fn local_for(
        &self,
        src: station::Id,
        dst: station::Id,
        named: Option<port::Num>,
    ) -> Option<switch::Identity> {
        match (self.switch.identity(src, named), named) {
            (Some(ours), _) => Some(ours),
            (None, Some(port)) => self.switch.operator(src, port),
            (None, None) if self.switch.answers_at(dst) => Some(switch::Identity::on_loopback(src)),
            (None, None) => None,
        }
    }

    fn place_ax25(&self, ax25: &v1::ax25::Connect) -> Result<Placing, Status> {
        let dst = wire::station(ax25.destination.as_ref(), "ax25.destination")?;
        let src = wire::station(ax25.source.as_ref(), "ax25.source")?;
        let via = wire::stations(&ax25.via, "ax25.via")?;
        if via.len() > 8 {
            return Err(wire::malformed("ax25.via", "more than 8 digipeaters"));
        }
        let named = ax25.port.as_deref().map(|p| self.port_named(p, "ax25.port")).transpose()?;
        let paclen = wire::paclen(ax25.options.as_ref())?;
        let outstanding = ax25.options.as_ref().and_then(|o| o.outstanding).unwrap_or(false);
        let established = |port: String| {
            v1::established::Protocol::Ax25(v1::ax25::Established {
                remote: Some(wire::ax25(dst)),
                local: Some(wire::ax25(src)),
                via: via.iter().copied().map(wire::ax25).collect(),
                port,
                effective: None,
            })
        };
        let Some(local) = self.local_for(src, dst, named) else {
            return Ok(Placing {
                protocol: Kind::Ax25,
                established: established(String::new()),
                session: Err(v1::local::Reason::NoSuchPort),
                paclen,
                outstanding,
                holds: Vec::new(),
            });
        };
        let session =
            self.switch.call(dst, local, via.clone()).map_err(|_| v1::local::Reason::NoRoom);
        Ok(Placing {
            protocol: Kind::Ax25,
            established: established(self.port_name(local.port())),
            session,
            paclen,
            outstanding,
            holds: vec![Held::Ax25 { port: local.port(), address: src }],
        })
    }

    async fn place_netrom(&self, netrom: &v1::netrom::Connect) -> Result<Placing, Status> {
        if !self.stack.offers_netrom() {
            return Err(not_offered("this node does no NET/ROM"));
        }
        let router =
            self.stack.router().ok_or_else(|| not_configured("no NET/ROM node is configured"))?;
        let dst = wire::station(netrom.destination.as_ref(), "netrom.destination")?;
        let user = wire::station(netrom.user.as_ref(), "netrom.user")?;
        let established = v1::established::Protocol::Netrom(v1::netrom::Established {
            remote: Some(wire::netrom(dst, Some(dst))),
            local: Some(wire::netrom(router.node(), Some(user))),
            window: 0,
        });
        let call = router::Call {
            called: urf::wire::netrom::Called::Node(dst),
            user,
            through: None,
            settings: urf::wire::Settings::default(),
        };
        let session = match router.connect(call) {
            Ok((session, routed)) => match routed.await {
                Ok(Ok(_)) => Ok(session),
                Ok(Err(router::NotPlaced::NoRoute | router::NotPlaced::SeveralPorts)) => {
                    Err(v1::local::Reason::NoRoute)
                }
                Ok(Err(router::NotPlaced::Full)) => Err(v1::local::Reason::NoRoom),
                Err(_) => Err(v1::local::Reason::Stopping),
            },
            Err(router::NoRouter) => Err(v1::local::Reason::Stopping),
        };
        Ok(Placing {
            protocol: Kind::Netrom,
            established,
            session,
            paclen: None,
            outstanding: false,
            holds: Vec::new(),
        })
    }

    fn place_rose(&self, call: &v1::rose::Connect) -> Result<Placing, Status> {
        if !self.stack.offers_rose() {
            return Err(not_offered("this node does no ROSE"));
        }
        let thread =
            self.stack.rose().ok_or_else(|| not_configured("no ROSE node is configured"))?;
        let dst = wire::x121(call.destination.as_ref(), "rose.destination")?;
        let user = wire::station(call.user.as_ref(), "rose.user")?;
        let called = call
            .called
            .as_ref()
            .map(|c| wire::station(Some(c), "rose.called"))
            .transpose()?
            .unwrap_or(user);
        let established = wire::rose_placed(dst, called, thread.address(), user);
        let dial = urf::wire::rose::Dial {
            destination: dst,
            called: Some(called),
            user,
            via: urf::wire::rose::Path::DIRECT,
            options: urf::wire::Settings::default(),
        };
        let session = thread.connect(dial).map_err(|rose::NoRose| v1::local::Reason::Stopping);
        Ok(Placing {
            protocol: Kind::Rose,
            established,
            session,
            paclen: None,
            outstanding: false,
            holds: Vec::new(),
        })
    }

    async fn place(&self, owner: Number, placing: Placing) -> Result<v1::ConnectReply, Status> {
        let Placing { protocol, established, session, paclen, outstanding, holds } = placing;
        let (session, failed) = match session {
            Ok(session) => (Some(session), None),
            Err(reason) => (
                None,
                Some(v1::ConnectFailed {
                    cause: Some(v1::connect_failed::Cause::Local(circuit::local(reason))),
                }),
            ),
        };
        let (number, descriptor, _) = self
            .open(
                owner,
                |number| circuit::Opened {
                    owner,
                    number,
                    protocol,
                    established: v1::Established { number: number.0, protocol: Some(established) },
                    session: session.map(crate::listener::Answer::Up),
                    paclen,
                    outstanding,
                    failed,
                    discarded: None,
                },
                holds,
            )
            .await?;
        Ok(v1::ConnectReply { circuit: Some(v1::Circuit { descriptor }), number: number.0 })
    }

    fn configured_reply(&self) -> Response<v1::ConfigureReply> {
        let (generation, identity) = self.stack.configuration();
        reply(v1::ConfigureReply {
            generation,
            identity: Some(configuring::request(&identity, |p| self.port_name(p))),
        })
    }

    fn add_netrom(&self, route: &StaticRoute) -> Result<(), crate::stack::Refused> {
        let StaticRoute { quality, inp3, .. } = *route;
        let netrom = Some(NeighborSettings { quality, inp3 });
        self.stack.add_neighbor(Neighbor { netrom, ..Neighbor::direct(route.via()) })
    }

    fn remove_netrom(&self, at: Via<port::Num>) -> Result<bool, crate::stack::Refused> {
        if !self.stack.offers_netrom() {
            return Err(crate::stack::Refused::NotOffered("this node does no NET/ROM"));
        }
        let routes = self.stack.routes();
        let Some(known) = routes.neighbor(at).filter(|known| known.netrom.is_some()) else {
            return Ok(false);
        };
        self.stack.add_neighbor(Neighbor { netrom: None, ..known.clone() })?;
        Ok(true)
    }

    fn add_rose(&self, route: RoseRoute) -> Result<(), crate::stack::Refused> {
        if self.stack.routes().neighbor(route.via()).is_none() {
            self.stack.add_neighbor(Neighbor::direct(route.via()))?;
        }
        self.stack.add_rose(route)
    }

    async fn forget_destination(
        &self,
        node: urf::types::station::Id,
    ) -> Result<bool, crate::stack::Refused> {
        if !self.stack.offers_netrom() {
            return Err(crate::stack::Refused::NotOffered("this node does no NET/ROM"));
        }
        match self.stack.router() {
            Some(router) => Ok(router.forget(node).await.unwrap_or(false)),
            None => Ok(false),
        }
    }

    fn listened(&self, request: &v1::ListenRequest) -> Result<Listened, Status> {
        match &request.protocol {
            Some(v1::listen_request::Protocol::Ax25(ax25)) => self.listened_ax25(ax25),
            Some(v1::listen_request::Protocol::Netrom(netrom)) => self.listened_netrom(netrom),
            Some(v1::listen_request::Protocol::Rose(rose)) => self.listened_rose(rose),
            None => Err(wire::malformed("protocol", "not set")),
        }
    }

    fn ports_of(&self, ports: Ports) -> Vec<port::Num> {
        match ports {
            Ports::Every => self.switch.port_list().iter().map(|p| p.id).collect(),
            Ports::Only(set) => set.into_iter().collect(),
        }
    }

    fn listened_ax25(&self, ax25: &v1::ax25::Listen) -> Result<Listened, Status> {
        let address =
            ax25.address.as_ref().map(|a| wire::station(Some(a), "ax25.address")).transpose()?;
        let ports = ax25
            .ports
            .iter()
            .enumerate()
            .map(|(at, p)| self.port_named(p, &format!("ax25.ports[{at}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let ports = Ports::named(ports);
        let holds = address
            .map(|address| {
                self.ports_of(ports.clone())
                    .into_iter()
                    .map(|port| Held::Ax25 { port, address })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Listened {
            kind: Kind::Ax25,
            address: address.map_or(Address::Any, Address::Station),
            ports,
            advertise: None,
            paclen: wire::paclen(ax25.options.as_ref())?,
            holds,
        })
    }

    fn listened_netrom(&self, netrom: &v1::netrom::Listen) -> Result<Listened, Status> {
        if !self.stack.offers_netrom() {
            return Err(not_offered("this node does no NET/ROM"));
        }
        let address = netrom
            .address
            .as_ref()
            .map(|a| wire::station(Some(a), "netrom.address"))
            .transpose()?;
        let advertise = match address {
            Some(station) if !netrom.advertise.is_empty() => Some(Advertisement {
                station,
                aliases: netrom
                    .advertise
                    .iter()
                    .enumerate()
                    .map(|(at, a)| advertisement(a, at))
                    .collect::<Result<_, _>>()?,
            }),
            _ => None,
        };
        Ok(Listened {
            kind: Kind::Netrom,
            address: address.map_or(Address::Any, Address::Station),
            ports: Ports::Every,
            advertise,
            paclen: None,
            holds: address.map(Held::Netrom).into_iter().collect(),
        })
    }

    fn listened_rose(&self, rose: &v1::rose::Listen) -> Result<Listened, Status> {
        if !self.stack.offers_rose() {
            return Err(not_offered("this node does no ROSE"));
        }
        let address =
            rose.address.as_ref().map(|a| wire::x121(Some(a), "rose.address")).transpose()?;
        Ok(Listened {
            kind: Kind::Rose,
            address: address.map_or(Address::Any, Address::X121),
            ports: Ports::Every,
            advertise: None,
            paclen: None,
            holds: address.map(Held::Rose).into_iter().collect(),
        })
    }

    fn discarded_riding(&self, taken: &listener::Taken) -> Option<Arc<switch::Discarded>> {
        taken.on_layer3_link.then(|| Arc::clone(self.switch.discarded()))
    }

    async fn take_calls(
        &self,
        owner: Number,
        listener: Number,
        calls: listener::Calls,
        hold: Duration,
        paclen: Option<NonZeroU16>,
        events: mpsc::Sender<Result<v1::CallsEvent, Status>>,
    ) {
        while let Some(call) = calls.take().await {
            let port = self.port_name(call.arrived_on());
            let taken = call.taken();
            let Ok((number, descriptor)) =
                self.objects.issue_for(owner, objects::Kind::Circuit).await
            else {
                return;
            };
            let caller = wire::caller(&taken, port.clone());
            let discarded = self.discarded_riding(&taken);
            let opened = circuit::Opened {
                owner,
                number,
                protocol: taken.protocol,
                established: wire::established_inbound(number.0, &taken, port),
                session: Some(taken.session),
                paclen,
                outstanding: false,
                failed: None,
                discarded,
            };
            let handle =
                circuit::held(opened, self.forgotten.clone(), (hold, Arc::clone(&self.hold_timer)));
            self.live().circuits.insert(number, (handle.clone(), Vec::new()));
            let held = v1::Held {
                circuit: Some(v1::Circuit { descriptor: descriptor.clone() }),
                number: number.0,
                caller: Some(caller),
            };
            if let Some(listening) = self.live().listeners.get_mut(&listener) {
                listening.offered.push((number, held.clone()));
            }
            let sent = events
                .send(Ok(v1::CallsEvent { event: Some(v1::calls_event::Event::Held(held)) }))
                .await;
            if sent.is_err() {
                handle.refuse().await;
                return;
            }
            let expiring = events.clone();
            let mut watching = handle;
            tokio::spawn(async move {
                while let Some(state) = watching.state_changed().await {
                    match state {
                        State::Held => {}
                        State::Closed => {
                            let expired = v1::Expired { circuit: Some(v1::Circuit { descriptor }) };
                            let _ = expiring
                                .send(Ok(v1::CallsEvent {
                                    event: Some(v1::calls_event::Event::Expired(expired)),
                                }))
                                .await;
                            return;
                        }
                        _ => return,
                    }
                }
            });
        }
        debug!(listener = listener.0, "calls ended");
    }
}

struct Listened {
    kind: Kind,
    address: Address,
    ports: Ports,
    advertise: Option<Advertisement>,
    paclen: Option<NonZeroU16>,
    holds: Vec<Held>,
}

fn advertisement(
    a: &v1::netrom::Advertisement,
    at: usize,
) -> Result<(urf::types::netrom::Alias, urf::types::netrom::routing::Quality), Status> {
    let field = format!("netrom.advertise[{at}]");
    let alias =
        a.alias.as_ref().ok_or_else(|| wire::malformed(&format!("{field}.alias"), "not set"))?;
    let alias = urf::types::netrom::Alias::try_from(alias)
        .map_err(|e| wire::malformed(&format!("{field}.alias"), &e.to_string()))?;
    let quality = u8::try_from(a.quality)
        .ok()
        .and_then(urf::types::netrom::routing::Quality::new)
        .ok_or_else(|| wire::malformed(&format!("{field}.quality"), "not 1 to 255"))?;
    Ok((alias, quality))
}

fn up(message: v1::AttachUp) -> Option<circuit::Up> {
    match message.message? {
        v1::attach_up::Message::Data(data) => Some(circuit::Up::Data(Bytes::from(data))),
        v1::attach_up::Message::Disconnect(_) => Some(circuit::Up::Disconnect),
        v1::attach_up::Message::Abort(_) => Some(circuit::Up::Abort),
        v1::attach_up::Message::Options(v1::Options {
            protocol: Some(v1::options::Protocol::Ax25(ax25)),
        }) => wire::paclen(Some(&ax25)).ok().map(circuit::Up::Paclen),
        v1::attach_up::Message::Attach(_) | v1::attach_up::Message::Options(_) => None,
    }
}

fn found_status(found: &v1::Found) -> Status {
    match found.found {
        Some(v1::found::Found::StaleInstance(_)) => refused(Refused::StaleInstance),
        _ => refused(Refused::UnknownDescriptor),
    }
}

#[tonic::async_trait]
impl Packet for Service {
    type AttachStream = Events<v1::CircuitEvent>;
    type CallsStream = Events<v1::CallsEvent>;
    type DatagramStream = Events<v1::DatagramEvent>;
    type MonitorStream = Events<v1::MonitorEvent>;

    async fn register(
        &self,
        request: Request<v1::RegisterRequest>,
    ) -> Result<Response<v1::RegisterReply>, Status> {
        let on = connection_of(&request)?;
        let resume = request.into_inner().resume.map(|client| client.descriptor);
        let registered = self.objects.register(on, resume).await.map_err(refused)?;
        Ok(reply(v1::RegisterReply {
            client: Some(v1::Client { descriptor: registered.client }),
            instance: self.objects.instance().0.to_vec(),
            grace: Some(duration(self.objects.grace())),
            retention: Some(duration(circuit::RETENTION)),
            resumed: registered.resumed,
        }))
    }

    async fn unregister(
        &self,
        request: Request<v1::UnregisterRequest>,
    ) -> Result<Response<v1::UnregisterReply>, Status> {
        let client = request.into_inner().client.map(|c| c.descriptor).unwrap_or_default();
        self.objects.unregister(client).await.map_err(refused)?;
        Ok(reply(v1::UnregisterReply {}))
    }

    async fn connect(
        &self,
        request: Request<v1::ConnectRequest>,
    ) -> Result<Response<v1::ConnectReply>, Status> {
        let on = connection_of(&request)?;
        let owner = self.client(on).await?;
        let request = request.into_inner();
        let placing = match &request.protocol {
            Some(v1::connect_request::Protocol::Ax25(ax25)) => self.place_ax25(ax25)?,
            Some(v1::connect_request::Protocol::Netrom(netrom)) => {
                self.place_netrom(netrom).await?
            }
            Some(v1::connect_request::Protocol::Rose(rose)) => self.place_rose(rose)?,
            None => return Err(wire::malformed("protocol", "not set")),
        };
        Ok(reply(self.place(owner, placing).await?))
    }

    async fn attach(
        &self,
        request: Request<Streaming<v1::AttachUp>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let on = connection_of(&request)?;
        let mut ups = request.into_inner();
        let Some(Ok(v1::AttachUp { message: Some(v1::attach_up::Message::Attach(attach)) })) =
            ups.next().await
        else {
            return Err(status(
                tonic::Code::FailedPrecondition,
                v1::ErrorReason::NotAttachedFirst,
                "an attachment begins with Attach",
            ));
        };
        let handle = match self.circuit(on, attach.circuit).await? {
            Ok(handle) => handle,
            Err(found) => return Err(found_status(&found)),
        };
        let (events_tx, events_rx) = mpsc::channel(crate::session::UP_CAPACITY);
        handle
            .attach(attach.read, events_tx)
            .await
            .ok_or_else(|| refused(Refused::UnknownDescriptor))?;
        tokio::spawn(async move {
            while let Some(Ok(message)) = ups.next().await {
                if let Some(up) = up(message)
                    && !handle.up(up).await
                {
                    return;
                }
            }
        });
        Ok(reply(events(events_rx)))
    }

    async fn set_options(
        &self,
        request: Request<v1::SetOptionsRequest>,
    ) -> Result<Response<v1::SetOptionsReply>, Status> {
        let on = connection_of(&request)?;
        let request = request.into_inner();
        let handle = match self.circuit(on, request.circuit).await? {
            Ok(handle) => handle,
            Err(found) => return Err(found_status(&found)),
        };
        let Some(v1::options::Protocol::Ax25(ax25)) = request.options.and_then(|o| o.protocol)
        else {
            return Err(wire::malformed(
                "options",
                "only an AX.25 paclen can change on a live circuit",
            ));
        };
        let paclen = wire::paclen(Some(&ax25))?;
        if !handle.paclen(paclen).await {
            return Err(wrong_state(State::Closed));
        }
        let effective =
            v1::ax25::Options { paclen: paclen.map(|p| u32::from(p.get())), ..Default::default() };
        Ok(reply(v1::SetOptionsReply {
            effective: Some(v1::Options { protocol: Some(v1::options::Protocol::Ax25(effective)) }),
        }))
    }

    async fn disconnect(
        &self,
        request: Request<v1::DisconnectRequest>,
    ) -> Result<Response<v1::DisconnectReply>, Status> {
        let on = connection_of(&request)?;
        let found = match self.circuit(on, request.into_inner().circuit).await? {
            Err(found) => found,
            Ok(handle) => {
                let state = handle.snapshot().state;
                handle.up(circuit::Up::Disconnect).await;
                found_state(state)
            }
        };
        Ok(reply(v1::DisconnectReply { found: Some(found) }))
    }

    async fn abort(
        &self,
        request: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        let on = connection_of(&request)?;
        let found = match self.circuit(on, request.into_inner().circuit).await? {
            Err(found) => found,
            Ok(handle) => {
                let state = handle.snapshot().state;
                handle.up(circuit::Up::Abort).await;
                found_state(state)
            }
        };
        Ok(reply(v1::AbortReply { found: Some(found) }))
    }

    async fn listen(
        &self,
        request: Request<v1::ListenRequest>,
    ) -> Result<Response<v1::ListenReply>, Status> {
        let on = connection_of(&request)?;
        let owner = self.client(on).await?;
        let request = request.into_inner();
        let listened = self.listened(&request)?;
        let backlog = backlog(request.backlog)?;
        let hold =
            request.hold.as_ref().map_or(default_hold(listened.kind), from_duration).min(MAX_HOLD);
        if listened.advertise.as_ref().is_some_and(|a| self.lock_advertised().taken_by_another(a)) {
            return Err(alias_in_use());
        }
        self.live().holds.hold(owner, listened.holds.clone())?;
        let (number, descriptor) =
            match self.objects.issue_for(owner, objects::Kind::Listener).await {
                Ok(issued) => issued,
                Err(e) => {
                    self.live().holds.release(&listened.holds);
                    return Err(refused(e));
                }
            };
        let (id, calls) = self.switch.listeners().register(
            listened.kind,
            listened.address,
            listened.ports,
            backlog,
        );
        if let Some(advertisement) = listened.advertise {
            self.advertise(id, advertisement);
        }
        if listened.kind == Kind::Ax25 {
            self.switch.offer_links_again();
        }
        self.live().listeners.insert(
            number,
            Listening {
                owner,
                id,
                calls,
                hold,
                backlog,
                paclen: listened.paclen,
                holds: listened.holds,
                request: request.clone(),
                offered: Vec::new(),
                taking: None,
            },
        );
        info!(listener = number.0, client = owner.0, "listening");
        Ok(reply(v1::ListenReply {
            listener: Some(v1::Listener { descriptor }),
            number: number.0,
            backlog: u32::try_from(backlog.get()).unwrap_or(u32::MAX),
            hold: Some(duration(hold)),
        }))
    }

    async fn calls(
        &self,
        request: Request<v1::CallsRequest>,
    ) -> Result<Response<Self::CallsStream>, Status> {
        let on = connection_of(&request)?;
        let named = self
            .named(on, objects::Kind::Listener, request.into_inner().listener.map(|l| l.descriptor))
            .await?;
        let Named::Ours(number) = named else {
            return Err(refused(Refused::StaleInstance));
        };
        let (tx, rx) = mpsc::channel(crate::session::UP_CAPACITY + MAX_BACKLOG);
        let mut live = self.live();
        let circuits: BTreeMap<Number, State> =
            live.circuits.iter().map(|(n, (c, _))| (*n, c.snapshot().state)).collect();
        let listening =
            live.listeners.get_mut(&number).ok_or_else(|| refused(Refused::UnknownDescriptor))?;
        if let Some((old, events)) = listening.taking.take() {
            old.abort();
            let _ = events.try_send(Err(circuit::replaced()));
        }
        listening.offered.retain(|(n, _)| circuits.get(n) == Some(&State::Held));
        for (_, held) in &listening.offered {
            let _ = tx.try_send(Ok(v1::CallsEvent {
                event: Some(v1::calls_event::Event::Held(held.clone())),
            }));
        }
        let (owner, calls, hold, paclen) =
            (listening.owner, listening.calls.clone(), listening.hold, listening.paclen);
        let service = self.clone();
        let calling = tx.clone();
        let task = tokio::spawn(async move {
            service.take_calls(owner, number, calls, hold, paclen, calling).await;
        });
        listening.taking = Some((task.abort_handle(), tx));
        drop(live);
        Ok(reply(events(rx)))
    }

    async fn accept(
        &self,
        request: Request<v1::AcceptRequest>,
    ) -> Result<Response<v1::AcceptReply>, Status> {
        let on = connection_of(&request)?;
        let request = request.into_inner();
        let handle = match self.circuit(on, request.circuit).await? {
            Ok(handle) => handle,
            Err(found) => return Err(found_status(&found)),
        };
        let paclen = match request.options.and_then(|o| o.protocol) {
            Some(v1::options::Protocol::Ax25(ax25)) => wire::paclen(Some(&ax25))?,
            _ => None,
        };
        match handle.accept(paclen).await {
            Ok(established) => Ok(reply(v1::AcceptReply { established: Some(established) })),
            Err(State::Closed) => Err(status(
                tonic::Code::FailedPrecondition,
                v1::ErrorReason::HoldExpired,
                "the call is no longer held",
            )),
            Err(state) => Err(wrong_state(state)),
        }
    }

    async fn refuse(
        &self,
        request: Request<v1::RefuseRequest>,
    ) -> Result<Response<v1::RefuseReply>, Status> {
        let on = connection_of(&request)?;
        let handle = match self.circuit(on, request.into_inner().circuit).await? {
            Ok(handle) => handle,
            Err(found) => return Err(found_status(&found)),
        };
        match handle.snapshot().state {
            State::Held => {
                handle.refuse().await;
                Ok(reply(v1::RefuseReply {}))
            }
            State::Closed => Err(status(
                tonic::Code::FailedPrecondition,
                v1::ErrorReason::HoldExpired,
                "the call is no longer held",
            )),
            state => Err(wrong_state(state)),
        }
    }

    async fn bind(
        &self,
        request: Request<v1::BindRequest>,
    ) -> Result<Response<v1::BindReply>, Status> {
        let on = connection_of(&request)?;
        let owner = self.client(on).await?;
        let request = request.into_inner();
        let port = self.port_named(&request.port, "port")?;
        let (address, held) = match &request.protocol {
            Some(v1::bind_request::Protocol::Ax25(ax25)) => {
                let address = wire::station(Some(ax25), "ax25")?;
                (BoundAddress::Ax25(address), Held::Ax25 { port, address })
            }
            Some(v1::bind_request::Protocol::Arngll(arngll)) => {
                let address = urf::types::arngll::Address::try_from(arngll)
                    .map_err(|e| wire::malformed("arngll.address", &e.to_string()))?
                    .ham_addr();
                (
                    BoundAddress::Arngll(address),
                    Held::Arngll { port, address: address.as_bytes().to_vec() },
                )
            }
            None => return Err(wire::malformed("protocol", "not set")),
        };
        self.live().holds.hold(owner, vec![held.clone()])?;
        let (number, descriptor) = match self.objects.issue_for(owner, objects::Kind::Bind).await {
            Ok(issued) => issued,
            Err(e) => {
                self.live().holds.release(&[held]);
                return Err(refused(e));
            }
        };
        self.live().binds.insert(number, Bound { owner, port, address, holds: vec![held] });
        Ok(reply(v1::BindReply { bind: Some(v1::Bind { descriptor }), number: number.0 }))
    }

    async fn datagram(
        &self,
        request: Request<Streaming<v1::DatagramUp>>,
    ) -> Result<Response<Self::DatagramStream>, Status> {
        let on = connection_of(&request)?;
        let mut ups = request.into_inner();
        let Some(Ok(v1::DatagramUp { message: Some(v1::datagram_up::Message::Open(open)) })) =
            ups.next().await
        else {
            return Err(status(
                tonic::Code::FailedPrecondition,
                v1::ErrorReason::NotAttachedFirst,
                "a datagram stream begins with Open",
            ));
        };
        let number =
            match self.named(on, objects::Kind::Bind, open.bind.map(|b| b.descriptor)).await? {
                Named::Ours(number) => number,
                Named::Stale => return Err(refused(Refused::StaleInstance)),
            };
        let (port, address) = {
            let live = self.live();
            let bound =
                live.binds.get(&number).ok_or_else(|| refused(Refused::UnknownDescriptor))?;
            (bound.port, bound.address)
        };
        self.datagrams(port, address, open.filter, ups)
    }

    async fn close(
        &self,
        request: Request<v1::CloseRequest>,
    ) -> Result<Response<v1::CloseReply>, Status> {
        let on = connection_of(&request)?;
        let (kind, descriptor) = match request.into_inner().object {
            Some(v1::close_request::Object::Listener(l)) => (objects::Kind::Listener, l.descriptor),
            Some(v1::close_request::Object::Bind(b)) => (objects::Kind::Bind, b.descriptor),
            None => return Err(wire::malformed("object", "not set")),
        };
        let found = match self.named(on, kind, Some(descriptor)).await? {
            Named::Stale => stale(),
            Named::Ours(number) => {
                let closed = match kind {
                    objects::Kind::Listener => self.close_listener(number),
                    _ => self.close_bind(number),
                };
                if closed { found_state(State::Closed) } else { forgotten() }
            }
        };
        Ok(reply(v1::CloseReply { found: Some(found) }))
    }

    async fn monitor(
        &self,
        request: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        self.watch(&request.into_inner())
    }
}

#[tonic::async_trait]
impl Station for Service {
    async fn configure(
        &self,
        request: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        let request = request.into_inner();
        let identity = configuring::identity(&request, |name, field| self.port_named(name, field))?;
        let stack = Arc::clone(&self.stack);
        let expected = request.expected_generation;
        let outcome = tokio::task::spawn_blocking(move || stack.configure(expected, identity))
            .await
            .map_err(|_| refused(Refused::Stopping))?
            .map_err(stack_refused)?;
        if outcome.netrom_restarted {
            self.tell_everything();
        }
        info!(?outcome, "configured");
        Ok(self.configured_reply())
    }

    async fn configuration(
        &self,
        _: Request<v1::ConfigurationRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        Ok(self.configured_reply())
    }

    async fn route_add(
        &self,
        request: Request<v1::RouteAddRequest>,
    ) -> Result<Response<v1::RouteAddReply>, Status> {
        let port_named = |name: &str, field: &str| self.port_named(name, field);
        match request.into_inner().protocol {
            Some(v1::route_add_request::Protocol::Netrom(route)) => {
                self.add_netrom(&configuring::netrom_route(&route, port_named)?)
            }
            Some(v1::route_add_request::Protocol::Rose(route)) => {
                self.add_rose(configuring::rose_route(&route, port_named)?)
            }
            None => return Err(wire::malformed("protocol", "not set")),
        }
        .map_err(stack_refused)?;
        Ok(reply(v1::RouteAddReply {}))
    }

    async fn route_remove(
        &self,
        request: Request<v1::RouteRemoveRequest>,
    ) -> Result<Response<v1::RouteRemoveReply>, Status> {
        let port_named = |name: &str, field: &str| self.port_named(name, field);
        let removed = match request.into_inner().protocol {
            Some(v1::route_remove_request::Protocol::Netrom(route)) => {
                self.remove_netrom(configuring::netrom_via(&route, port_named)?)
            }
            Some(v1::route_remove_request::Protocol::Rose(route)) => {
                self.stack.remove_rose(&configuring::rose_route(&route, port_named)?)
            }
            Some(v1::route_remove_request::Protocol::Forget(forget)) => {
                let node = wire::station(forget.node.as_ref(), "forget.node")?;
                self.forget_destination(node).await
            }
            None => return Err(wire::malformed("protocol", "not set")),
        }
        .map_err(stack_refused)?;
        if !removed {
            return Err(status(
                tonic::Code::NotFound,
                v1::ErrorReason::RouteNotFound,
                "there is no such route",
            ));
        }
        Ok(reply(v1::RouteRemoveReply {}))
    }

    async fn info(&self, _: Request<v1::InfoRequest>) -> Result<Response<v1::InfoReply>, Status> {
        let (netrom, rose, arngll) = self.offered();
        Ok(reply(v1::InfoReply {
            instance: self.objects.instance().0.to_vec(),
            software: concat!("packetd ", env!("CARGO_PKG_VERSION")).to_owned(),
            ax25: true,
            netrom,
            rose,
            arngll,
            max_queued: u32::try_from(crate::session::UP_CAPACITY).unwrap_or(u32::MAX),
            keepalive: Some(duration(KEEPALIVE)),
        }))
    }

    async fn ports(
        &self,
        _: Request<v1::PortsRequest>,
    ) -> Result<Response<v1::PortsReply>, Status> {
        Ok(reply(v1::PortsReply {
            ports: self
                .switch
                .port_list()
                .into_iter()
                .map(|p| v1::Port { name: p.name.to_string() })
                .collect(),
        }))
    }

    async fn route_stat(
        &self,
        _: Request<v1::RouteStatRequest>,
    ) -> Result<Response<v1::RouteStatReply>, Status> {
        let table = match self.stack.router() {
            Some(router) => {
                router.routes().await.map_err(|router::NoRouter| refused(Refused::Stopping))?
            }
            None => router::Snapshot::default(),
        };
        Ok(reply(v1::RouteStatReply {
            rose: configuring::rose_routes(self.stack.routes().rose(), |p| self.port_name(p)),
            destinations: table
                .destinations
                .into_iter()
                .map(|d| v1::netrom::Destination {
                    node: Some(wire::ax25(d.station)),
                    alias: Some(v1::netrom::Alias::from(d.alias)),
                    neighbour: Some(wire::ax25(d.neighbor)),
                    quality: u32::from(d.quality.get()),
                    port: self.port_name(d.port),
                    learned: Some(match d.word {
                        router::Word::Netrom { obsolescence } => {
                            v1::netrom::destination::Learned::Nodes(v1::netrom::NodesRoute {
                                obsolescence: u32::from(obsolescence),
                            })
                        }
                        router::Word::Inp3 { hops, time } => {
                            v1::netrom::destination::Learned::Inp3(v1::netrom::Inp3Route {
                                hops: u32::from(hops),
                                trip: Some(duration(Duration::from_millis(
                                    u64::from(time.ticks()) * 10,
                                ))),
                            })
                        }
                    }),
                })
                .collect(),
            neighbours: table
                .neighbors
                .into_iter()
                .map(|n| v1::netrom::Neighbour {
                    node: Some(wire::ax25(n.station)),
                    port: self.port_name(n.port),
                    quality: u32::from(n.quality.get()),
                    locked: n.locked,
                    inp3: n.inp3,
                })
                .collect(),
        }))
    }

    async fn objects(
        &self,
        request: Request<v1::ObjectsRequest>,
    ) -> Result<Response<v1::ObjectsReply>, Status> {
        let on = connection_of(&request)?;
        let me = self.objects.client_of(on).await.ok();
        let live = self.live();
        let mine = |owner: Number| me == Some(owner);
        Ok(reply(v1::ObjectsReply {
            listeners: live
                .listeners
                .iter()
                .map(|(n, l)| listener_status(*n, l, mine(l.owner)))
                .collect(),
            circuits: live
                .circuits
                .iter()
                .map(|(n, (c, _))| circuit_status(*n, c, mine(c.owner)))
                .collect(),
            binds: live
                .binds
                .iter()
                .map(|(number, b)| v1::BindStatus {
                    number: number.0,
                    mine: mine(b.owner),
                    port: self.port_name(b.port),
                    protocol: Some(bound_status(b.address)),
                })
                .collect(),
            text_on_layer3_links: Some(discarded(self.switch.discarded().total())),
        }))
    }
}

mod datagrams;
mod watch;

fn listener_status(number: Number, l: &Listening, mine: bool) -> v1::ListenerStatus {
    v1::ListenerStatus {
        number: first_number(number),
        mine,
        protocol: l.request.protocol.clone().map(|p| match p {
            v1::listen_request::Protocol::Ax25(a) => v1::listener_status::Protocol::Ax25(a),
            v1::listen_request::Protocol::Netrom(n) => v1::listener_status::Protocol::Netrom(n),
            v1::listen_request::Protocol::Rose(r) => v1::listener_status::Protocol::Rose(r),
        }),
        backlog: u32::try_from(l.backlog.get()).unwrap_or(u32::MAX),
        held: u32::try_from(l.calls.waiting()).unwrap_or(u32::MAX),
    }
}

fn circuit_status(number: Number, c: &circuit::Handle, mine: bool) -> v1::CircuitStatus {
    let snapshot = c.snapshot();
    v1::CircuitStatus {
        number: number.0,
        mine,
        inbound: c.inbound,
        attached: snapshot.attached,
        state: snapshot.state.wire().into(),
        opened: Some(prost_types::Timestamp {
            seconds: c.opened.as_second(),
            nanos: c.opened.subsec_nanosecond(),
        }),
        protocol: snapshot.established.protocol.map(|p| match p {
            v1::established::Protocol::Ax25(a) => v1::circuit_status::Protocol::Ax25(a),
            v1::established::Protocol::Netrom(n) => v1::circuit_status::Protocol::Netrom(n),
            v1::established::Protocol::Rose(r) => v1::circuit_status::Protocol::Rose(r),
        }),
    }
}

fn discarded(discards: switch::Discards) -> v1::ax25::Discarded {
    v1::ax25::Discarded { count: discards.count, bytes: discards.bytes }
}

fn bound_status(address: BoundAddress) -> v1::bind_status::Protocol {
    match address {
        BoundAddress::Ax25(id) => v1::bind_status::Protocol::Ax25(wire::ax25(id)),
        BoundAddress::Arngll(h) => {
            v1::bind_status::Protocol::Arngll(v1::arngll::Address { address: h.to_callsign() })
        }
    }
}
