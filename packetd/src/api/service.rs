// SPDX-License-Identifier: ISC

use std::marker::PhantomData;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use packet_api::v1;
use packet_api::v1::ErrorReason;
use packet_api::v1::packet_server::Packet;
use packet_api::v1::station_server::Station;
use packet_api::v1::{
    arngll::arngll_server, ax25::ax25_server, netrom::netrom_server, rose::rose_server,
};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};
use urf::arngll::wire::Arngll;
use urf::handover::{Tie, Tied};
use urf::monitor::wire::Watch;
use urf::netrom::Alias;
use urf::packet::calls::{
    self, Ax25, Bind, Bound, Call, ConnectEvent, ConnectRequest, Endpoint, HandedCall, ListenEvent,
    Netrom, Outcome, Reject, Rose,
};
use urf::packet::status;
use urf::packet::wire::{Found, Local, Malformed, each, required};
use urf::station::wire::{CLIENT_KEY, Configuration, Instance, Registered};
use urf::station::{self, Pattern};
use urf::{arngll, ax25, netrom, rose};

use super::calls::Table;
use super::circuit;
use super::client_socket::ClientSocket;
use super::clients::{self, Contact, Registration};
use super::descriptor::{self, Descriptor, Minter};
use super::dialing::{self, Asked, Dials, NotPlaced, Placing};
use super::endpoint;
use super::handed::{Passed, Taker};
use super::identity;
use super::names::{InUse, Lists, Name, Names};
use super::outbox::HANDED_OVER;
use super::shelf::Shelf;
use super::{Number, Refused};
use crate::acks::{Timer, Tokio};
use crate::advertised::{Advertised, Advertisement, Change};
use crate::listener::{self, Address, Ports, Takes};
use crate::modem_adapter::Channels;
use crate::stack::{self, Stack};
use crate::switch::Beneath;
use crate::sync::{Mutex, MutexGuard};
use crate::{port, session, switch};

pub(crate) const STREAM_WINDOW: u32 = 16 * 1024;
pub(crate) const KEEPALIVE: Duration = Duration::from_secs(20);
const LONGEST_ANSWER_TIME: Duration = Duration::from_secs(300);
const BACKLOG: NonZeroUsize = NonZeroUsize::new(16).unwrap();

type Events<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

struct Open<P: Binds>
where
    Endpoint<P>: Descriptor,
{
    name: P::Name,
    bound: P::Bound,
    endpoint: endpoint::Handle,
    names: Vec<Name>,
    listener: P::Listener,
    listen: Option<oneshot::Sender<Status>>,
}

#[derive(Default)]
struct Live {
    names: Names,
    advertised: Advertised,
    ax25: Shelf<Endpoint<Ax25>, Open<Ax25>>,
    netrom: Shelf<Endpoint<Netrom>, Open<Netrom>>,
    rose: Shelf<Endpoint<Rose>, Open<Rose>>,
    arngll: Shelf<Endpoint<Arngll>, Open<Arngll>>,
}

trait Binds: Sized
where
    Endpoint<Self>: Descriptor,
{
    type Event: Send + 'static;
    type Name: Clone + Send;
    type Bound: Send;
    type Listener: Copy + Send + std::convert::From<listener::Id> + Into<Option<listener::Id>>;

    fn endpoints(live: &mut Live) -> &mut Shelf<Endpoint<Self>, Open<Self>>;

    fn listen(
        service: &Service,
        names: descriptor::Names,
        open: &Open<Self>,
        listener: listener::Id,
        events: mpsc::Sender<Self::Event>,
    ) -> Option<endpoint::Handle>;
}

macro_rules! binds {
    ($($protocol:ident in $shelf:ident by $listen:ident: $name:ty, $event:ty, $bound:ty, $listener:ty);+ $(;)?) => {$(
        impl Binds for $protocol {
            type Event = $event;
            type Name = $name;
            type Bound = $bound;
            type Listener = $listener;

            fn endpoints(live: &mut Live) -> &mut Shelf<Endpoint<Self>, Open<Self>> {
                &mut live.$shelf
            }

            fn listen(
                service: &Service,
                names: descriptor::Names,
                open: &Open<Self>,
                listener: listener::Id,
                events: mpsc::Sender<$event>,
            ) -> Option<endpoint::Handle> {
                service.$listen(names, open, listener, events)
            }
        }
    )+};
}

binds! {
    Ax25 in ax25 by answer_calls: urf::ax25::wire::Name, ListenEvent<Ax25>, Bound<Ax25>, Option<listener::Id>;
    Netrom in netrom by answer_calls: netrom::wire::Name, ListenEvent<Netrom>, Bound<Netrom>, Option<listener::Id>;
    Rose in rose by answer_calls: rose::wire::Name, ListenEvent<Rose>, Bound<Rose>, Option<listener::Id>;
    Arngll in arngll by hear_packets: arngll::wire::Name, arngll::wire::ListenEvent, arngll::wire::Bound, listener::Id;
}

trait Rung:
    Dials
    + Binds<Event = ListenEvent<Self>, Name = <Self as calls::Protocol>::Name, Bound = Bound<Self>>
{
    fn calls(inner: &Inner) -> &Arc<Table<Self>>;
}

macro_rules! rung {
    ($($protocol:ident in $table:ident),+ $(,)?) => {$(
        impl Rung for $protocol {
            fn calls(inner: &Inner) -> &Arc<Table<Self>> {
                &inner.$table
            }
        }
    )+};
}

rung!(Ax25 in ax25, Netrom in netrom, Rose in rose);

pub(crate) struct Timers {
    pub(crate) answer: Arc<dyn Timer>,
    pub(crate) ack: Arc<dyn Timer>,
}

impl Timers {
    pub(crate) fn elapsing() -> Self {
        Self { answer: Arc::new(Tokio), ack: Arc::new(Tokio) }
    }
}

struct Answers<N> {
    name: N,
    address: Address,
    ports: Ports,
    takes: Takes,
    names: Vec<Name>,
}

struct Inner {
    switch: switch::Handle,
    stack: Arc<Stack>,
    clients: clients::Handle,
    answer_timer: Arc<dyn Timer>,
    ack_timer: Arc<dyn Timer>,
    client_socket: ClientSocket,
    channels: Channels,
    live: Mutex<Live>,
    ax25: Arc<Table<Ax25>>,
    netrom: Arc<Table<Netrom>>,
    rose: Arc<Table<Rose>>,
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Inner>);

impl From<InUse> for Status {
    fn from(InUse: InUse) -> Self {
        status::refused(ErrorReason::InUse, "another client holds that name")
    }
}

fn no_such_port(field: &str, name: &port::Name) -> Status {
    let why = format!("there is no port {name}");
    status::field(ErrorReason::NoSuchPort, &Malformed::new(field, why))
}

fn not_offered(protocol: &str) -> Status {
    let why = format!("this station does no {protocol}");
    status::refused(ErrorReason::ProtocolNotOffered, why)
}

impl From<stack::Refused> for Status {
    fn from(refused: stack::Refused) -> Self {
        match refused {
            stack::Refused::Changed { generation } => {
                let why = format!("the identity in force is generation {generation}");
                status::refused(ErrorReason::ConfigurationChanged, why)
            }
            stack::Refused::NotOffered(why) => {
                status::refused(ErrorReason::ProtocolNotOffered, why)
            }
            stack::Refused::NoArngllAddress => {
                let why = "a switch of this station has its spanning tree on and needs an address";
                status::field(ErrorReason::Malformed, &Malformed::new("identity.arngll", why))
            }
            stack::Refused::UnknownNeighbor(at) => {
                let why = format!("{} is not a configured neighbor on that port", at.id);
                status::refused(ErrorReason::NeighborNotFound, why)
            }
            stack::Refused::NeighborInUse(at, by) => {
                let why = format!("{} still uses the neighbor {}", by.title(), at.id);
                status::refused(ErrorReason::NeighborInUse, why)
            }
        }
    }
}

fn stopping() -> Status {
    status::refused(ErrorReason::Stopping, "the station is stopping")
}

fn alias_in_use() -> Status {
    status::refused(ErrorReason::AliasInUse, "the alias is advertised already")
}

fn pattern(station: Pattern) -> Address {
    match station.ssid {
        Some(ssid) => Address::Station(urf::station::Id::new(station.callsign, ssid)),
        None => Address::Callsign(station.callsign),
    }
}

fn sent<E, W: From<E>>(event: Result<E, Status>) -> Result<W, Status> {
    event.map(Into::into)
}

fn registered(
    registration: Registration,
    instance: Instance,
    handed: Option<HandedCall>,
) -> Events<v1::RegisterReply> {
    let reply = Registered { client: registration.client().clone(), instance, handed };
    let open = (registration, Some(reply.into()));
    Box::pin(stream::unfold(open, |(registration, reply)| async move {
        match reply {
            Some(reply) => Some((Ok(reply), (registration, None))),
            None => std::future::pending().await,
        }
    }))
}

struct Listening<P: Binds>
where
    Endpoint<P>: Descriptor,
{
    inner: Weak<Inner>,
    number: Number,
    of: PhantomData<fn() -> P>,
}

impl<P: Binds> Drop for Listening<P>
where
    Endpoint<P>: Descriptor,
{
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            let service = Service(inner);
            let _ = service.close_numbered::<P>(
                &mut service.live(),
                self.number,
                Local::EndpointClosed,
            );
        }
    }
}

struct Heard<P: Binds>
where
    Endpoint<P>: Descriptor,
{
    _listening: Listening<P>,
    events: mpsc::Receiver<P::Event>,
    ended: Option<oneshot::Receiver<Status>>,
}

fn listened<P, W>(heard: Heard<P>) -> Events<W>
where
    P: Binds + 'static,
    Endpoint<P>: Descriptor,
    W: From<P::Event> + Send + 'static,
{
    Box::pin(stream::unfold(heard, |mut heard| async move {
        if let Some(event) = heard.events.recv().await {
            return Some((Ok(event.into()), heard));
        }
        let why = heard.ended.take()?.await.ok()?;
        Some((Err(why), heard))
    }))
}

impl Service {
    async fn sent(
        &self,
        client: Number,
        asked: v1::send_pkt_request::Packet,
    ) -> Result<v1::send_pkt_reply::Protocol, Status> {
        use v1::send_pkt_reply::Protocol as Sent;
        use v1::send_pkt_request::Packet as Asked;
        Ok(match asked {
            Asked::Ax25(send) => Sent::Ax25(self.send_ax25(client, &within(send, "ax25")?)?),
            Asked::Ax25Raw(send) => Sent::Ax25(self.send_raw(client, &within(send, "ax25_raw")?)?),
            Asked::Arngll(send) => Sent::Arngll(self.arngll_sent(client, send).await?),
            Asked::Netrom(send) => Sent::Netrom(self.netrom_sent(client, send).await?),
        })
    }

    async fn arngll_sent(
        &self,
        client: Number,
        send: v1::arngll::Send,
    ) -> Result<v1::arngll::Sent, Status> {
        self.send_arngll(client, within(send, "arngll")?).await
    }

    async fn netrom_sent(
        &self,
        client: Number,
        send: v1::netrom::Send,
    ) -> Result<v1::netrom::Sent, Status> {
        self.send_netrom(client, within(send, "netrom")?).await
    }

    pub(crate) fn start(
        switch: switch::Handle,
        stack: Arc<Stack>,
        timers: Timers,
        client_socket: ClientSocket,
        channels: Channels,
    ) -> Result<Self, getrandom::Error> {
        let (clients, mut ended) = clients::start(Minter::random()?);
        let service = Self(Arc::new(Inner {
            ax25: Arc::new(Table::new(clients.clone(), switch.clone())),
            netrom: Arc::new(Table::new(clients.clone(), switch.clone())),
            rose: Arc::new(Table::new(clients.clone(), switch.clone())),
            switch,
            stack,
            answer_timer: timers.answer,
            ack_timer: timers.ack,
            client_socket,
            channels,
            live: Mutex::new(Live::default()),
            clients,
        }));
        let inner = Arc::downgrade(&service.0);
        tokio::spawn(async move {
            while let Some(client) = ended.recv().await {
                let Some(inner) = inner.upgrade() else { return };
                Self(inner).reap(client);
            }
        });
        Ok(service)
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.0.live.lock()
    }

    fn contact<T>(&self, request: &Request<T>) -> Result<Contact, Status> {
        Ok(self.0.clients.contact(request.metadata())?)
    }

    fn caller<T>(&self, request: &Request<T>) -> Result<Option<Number>, Status> {
        if !request.metadata().contains_key(CLIENT_KEY) {
            return Ok(None);
        }
        Ok(Some(self.contact(request)?.client()))
    }

    fn port_named(&self, name: &port::Name, field: &str) -> Result<port::Num, Status> {
        self.0.switch.port_named(name.as_ref()).ok_or_else(|| no_such_port(field, name))
    }

    fn answer_on<P>(
        &self,
        contact: &Contact,
        live: &mut Live,
        answers: Answers<<P as Binds>::Name>,
        (backlog, answer_time): (Option<NonZeroUsize>, Option<Duration>),
    ) -> Result<(Bound<P>, listener::Id), Status>
    where
        P: Rung,
        Endpoint<P>: Descriptor,
    {
        let Answers { name, address, ports, takes, names } = answers;
        let issued = self.0.clients.issue(contact.client())?;
        live.names.hold(issued.owner, &names)?;
        let listener = self.0.switch.listeners().bind(P::KIND, address, ports, takes);
        let held = (names, listener.into());
        Ok((self.put(live, issued, name, held, (backlog, answer_time)), listener))
    }

    fn put<P>(
        &self,
        live: &mut Live,
        issued: descriptor::Names,
        name: <P as Binds>::Name,
        (names, listener): (Vec<Name>, <P as Binds>::Listener),
        (backlog, answer_time): (Option<NonZeroUsize>, Option<Duration>),
    ) -> Bound<P>
    where
        P: Rung,
        Endpoint<P>: Descriptor,
    {
        let backlog = backlog.unwrap_or(BACKLOG);
        let answer_time =
            answer_time.unwrap_or(P::ANSWER_TIME).clamp(P::ANSWER_TIME, LONGEST_ANSWER_TIME);
        let bound = Bound {
            endpoint: self.0.clients.name(issued),
            number: issued.number.0,
            backlog: u32::try_from(backlog.get()).unwrap_or(u32::MAX),
            answer_time,
        };
        let open = Open {
            name,
            bound: bound.clone(),
            endpoint: endpoint::Handle::default(),
            names,
            listener,
            listen: None,
        };
        P::endpoints(live).put(issued, open);
        bound
    }

    fn answer_calls<P>(
        &self,
        names: descriptor::Names,
        open: &Open<P>,
        listener: listener::Id,
        events: mpsc::Sender<ListenEvent<P>>,
    ) -> Option<endpoint::Handle>
    where
        P: Rung,
        Endpoint<P>: Descriptor,
    {
        Some(endpoint::answering::<P>(endpoint::Setup {
            names,
            name: open.name.clone(),
            arrivals: self.0.switch.listeners().listen(listener)?,
            events,
            backlog: usize::try_from(open.bound.backlog).unwrap_or(usize::MAX),
            answer_time: open.bound.answer_time,
            timer: Arc::clone(&self.0.answer_timer),
            table: Arc::clone(P::calls(&self.0)),
            switch: self.0.switch.clone(),
        }))
    }

    fn hear_packets(
        &self,
        _names: descriptor::Names,
        _open: &Open<Arngll>,
        listener: listener::Id,
        events: mpsc::Sender<arngll::wire::ListenEvent>,
    ) -> Option<endpoint::Handle> {
        Some(endpoint::hearing(
            self.0.switch.listeners().listen_arngll(listener)?,
            arngll::wire::ListenEvent::Received,
            arngll::wire::ListenEvent::PortChanged,
            arngll::wire::ListenEvent::Dropped,
            events,
        ))
    }

    fn ax25_ports(&self, name: &urf::ax25::wire::Name) -> Result<Ports, Status> {
        let ports = name
            .ports
            .iter()
            .enumerate()
            .map(|(at, name)| self.port_named(name, &format!("ax25.name.ports[{at}]")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Ports::named(ports))
    }

    fn on_ports(&self, ports: &Ports) -> Vec<port::Num> {
        match ports {
            Ports::Every => self.0.switch.port_list().iter().map(|port| port.id).collect(),
            Ports::Only(named) => named.iter().copied().collect(),
        }
    }

    fn ax25_names(&self, ports: &Ports, station: Pattern, lists: &[Lists]) -> Vec<Name> {
        let on = self.on_ports(ports);
        on.into_iter()
            .flat_map(|port| lists.iter().map(move |&lists| Name::Ax25 { port, station, lists }))
            .collect()
    }

    fn bind_calls_only<P>(
        &self,
        contact: &Contact,
        live: &mut Live,
        name: <P as Binds>::Name,
        asked: (Option<NonZeroUsize>, Option<Duration>),
    ) -> Result<Bound<P>, Status>
    where
        P: Rung + Binds<Listener = Option<listener::Id>>,
        Endpoint<P>: Descriptor,
    {
        let issued = self.0.clients.issue(contact.client())?;
        Ok(self.put(live, issued, name, (Vec::new(), None), asked))
    }

    fn ax25_answers(
        &self,
        name: &ax25::wire::Name,
        ports: Ports,
    ) -> Option<Answers<ax25::wire::Name>> {
        match &name.role {
            ax25::wire::Role::Station { station, lists } => {
                let names = self.ax25_names(&ports, *station, &ax25_lists(lists.as_ref()));
                let takes = Takes::from(lists.as_ref());
                let address = pattern(*station);
                Some(Answers { name: name.clone(), address, ports, takes, names })
            }
            ax25::wire::Role::Digipeater(id) => {
                let on = self.on_ports(&ports);
                let names = on.into_iter().map(|port| Name::Digipeater { port, id: *id }).collect();
                let address = Address::Digipeater(*id);
                Some(Answers { name: name.clone(), address, ports, takes: Takes::Rest, names })
            }
            ax25::wire::Role::CallsOnly(_) => None,
        }
    }

    fn bind_ax25(&self, contact: &Contact, bind: Bind<Ax25>) -> Result<Bound<Ax25>, Status> {
        let ports = self.ax25_ports(&bind.name)?;
        let answers = self.ax25_answers(&bind.name, ports);
        let asked = (backlog(bind.backlog), bind.answer_time);
        let mut live = self.live();
        self.admits_ax25_name(&bind.name)?;
        match answers {
            Some(answers) => Ok(self.answer_on(contact, &mut live, answers, asked)?.0),
            None => self.bind_calls_only(contact, &mut live, bind.name, asked),
        }
    }

    fn alias_taken(&self, live: &Live, advertisement: Option<&Advertisement>) -> bool {
        advertisement.is_some_and(|wanted| {
            live.advertised.taken_by_another(wanted) || self.is_the_nodes(wanted)
        })
    }

    fn bind_netrom(&self, contact: &Contact, bind: Bind<Netrom>) -> Result<Bound<Netrom>, Status> {
        if !self.0.stack.offers_netrom() {
            return Err(not_offered("NET/ROM"));
        }
        let mut live = self.live();
        self.admits_netrom(&bind.name)?;
        let name = bind.name.clone();
        let asked = (backlog(bind.backlog), bind.answer_time);
        match netrom_binding(bind.name) {
            NetromBinding::Station(station, advertisement) => {
                self.bind_station(contact, &mut live, (station, advertisement), name, asked)
            }
            NetromBinding::Datagrams(node, families) => {
                self.bind_datagrams(contact, &mut live, (node, &families), name, asked)
            }
            NetromBinding::CallsOnly => self.bind_calls_only(contact, &mut live, name, asked),
        }
    }

    fn bind_station(
        &self,
        contact: &Contact,
        live: &mut Live,
        (station, advertisement): (Pattern, Option<Advertisement>),
        name: netrom::wire::Name,
        asked: (Option<NonZeroUsize>, Option<Duration>),
    ) -> Result<Bound<Netrom>, Status> {
        if self.alias_taken(live, advertisement.as_ref()) {
            return Err(alias_in_use());
        }
        let names = vec![Name::Netrom(station)];
        let answers = Answers {
            name,
            address: pattern(station),
            ports: Ports::Every,
            takes: Takes::Rest,
            names,
        };
        let (bound, listener) = self.answer_on(contact, live, answers, asked)?;
        if let Some(advertisement) = advertisement {
            live.advertised.hold(listener, advertisement);
        }
        Ok(bound)
    }

    fn bind_datagrams(
        &self,
        contact: &Contact,
        live: &mut Live,
        (node, families): (station::Id, &netrom::wire::Families),
        name: netrom::wire::Name,
        asked: (Option<NonZeroUsize>, Option<Duration>),
    ) -> Result<Bound<Netrom>, Status> {
        let names = families.iter().map(|family| Name::Datagrams { node, family }).collect();
        let takes = Takes::Families(families.iter().collect());
        let address = Address::Station(node);
        let answers = Answers { name, address, ports: Ports::Every, takes, names };
        Ok(self.answer_on(contact, live, answers, asked)?.0)
    }

    fn is_the_nodes(&self, wanted: &Advertisement) -> bool {
        self.nodes_alias().is_some_and(|nodes| wanted.aliases.iter().any(|(a, _)| *a == nodes))
    }

    fn nodes_alias(&self) -> Option<Alias> {
        let (_, identity) = self.0.stack.configuration();
        identity.netrom.map(|node| node.alias)
    }

    fn bind_rose(&self, contact: &Contact, bind: Bind<Rose>) -> Result<Bound<Rose>, Status> {
        if !self.0.stack.offers_rose() {
            return Err(not_offered("ROSE"));
        }
        let mut live = self.live();
        self.rose_node_at(bind.name.address())?;
        let asked = (backlog(bind.backlog), bind.answer_time);
        match rose_answers(&bind.name) {
            Some(answers) => Ok(self.answer_on(contact, &mut live, answers, asked)?.0),
            None => self.bind_calls_only(contact, &mut live, bind.name, asked),
        }
    }

    fn bind_arngll(
        &self,
        contact: &Contact,
        bind: &arngll::wire::Bind,
    ) -> Result<arngll::wire::Bound, Status> {
        let port = self.port_named(&bind.name.port, "arngll.name.port")?;
        let address = bind.name.address.ham_addr();
        let names = arngll_names(port, address, bind.name.protocols.as_ref());
        let mut live = self.live();
        let issued = self.0.clients.issue(contact.client())?;
        live.names.hold(issued.owner, &names)?;
        let groups = bind.name.groups.clone();
        let protocols = listed_protocols(bind.name.protocols.as_ref());
        let listener = self.0.switch.listeners().bind_arngll(port, address, groups, protocols);
        let bound =
            arngll::wire::Bound { endpoint: self.0.clients.name(issued), number: issued.number.0 };
        let (name, bound_as) = (bind.name.clone(), bound.clone());
        let open = Open {
            name,
            bound: bound_as,
            endpoint: endpoint::Handle::default(),
            names,
            listener,
            listen: None,
        };
        live.arngll.put(issued, open);
        Ok(bound)
    }

    fn tell(&self, changes: Vec<Change>) {
        if let Some(router) = self.0.stack.router() {
            for change in changes {
                change.tell(&router);
            }
        }
    }

    fn stop_answering(&self, live: &mut Live, listener: Option<listener::Id>) {
        if let Some(listener) = listener {
            self.0.switch.listeners().remove(listener);
            self.tell(live.advertised.release(listener, self.nodes_alias()));
        }
    }

    fn close_numbered<P: Binds>(
        &self,
        live: &mut Live,
        number: Number,
        why: Local,
    ) -> Result<(), Refused>
    where
        Endpoint<P>: Descriptor,
    {
        self.take_down::<P>(live, number, why).map(drop)
    }

    fn take_down<P: Binds>(
        &self,
        live: &mut Live,
        number: Number,
        why: Local,
    ) -> Result<Option<oneshot::Sender<Status>>, Refused>
    where
        Endpoint<P>: Descriptor,
    {
        let open = P::endpoints(live).take(number)?;
        live.names.release(&open.names);
        self.stop_answering(live, open.listener.into());
        open.endpoint.close(why);
        Ok(open.listen)
    }

    fn close_named<P: Binds>(&self, contact: &Contact, named: &Endpoint<P>) -> Result<Found, Status>
    where
        Endpoint<P>: Descriptor,
    {
        let closed = contact.ours(named).and_then(|number| {
            self.close_numbered::<P>(&mut self.live(), number, Local::EndpointClosed)
        });
        found(closed.map(|()| Found::Live))
    }

    async fn answer_ringing<P: Rung>(
        &self,
        contact: &Contact,
        calls::Answer { ringing, options }: calls::Answer<P>,
    ) -> Result<Outcome<P>, Status> {
        let call = self.ringing_call::<P>(contact, &ringing)?;
        self.claim_answer(contact, &call, &options)?;
        Ok(call.answer(options).await?)
    }

    fn ringing_call<P: Rung>(
        &self,
        contact: &Contact,
        ringing: &calls::Ringing<P>,
    ) -> Result<super::ringing::Handle<P>, Status> {
        Ok(P::calls(&self.0).ringing(contact.ours(ringing)?)?)
    }

    fn claim_answer<P: Rung>(
        &self,
        contact: &Contact,
        call: &super::ringing::Handle<P>,
        options: &[P::Setting],
    ) -> Result<(), Status> {
        let rang = call.rang();
        P::may_be_given(&rang.name, options)?;
        let port = |name: &port::Name| self.0.switch.port_named(name.as_ref());
        match P::answering_as(&rang.name, &rang.caller, options, port) {
            Some(name) => {
                self.ours(contact.client(), name).or_else(|_| self.ours(rang.client, name))
            }
            None => Ok(()),
        }
    }

    async fn hand_ringing<P: Rung>(
        &self,
        contact: &Contact,
        ringing: &calls::Ringing<P>,
    ) -> Result<(), Refused> {
        let known_as = contact.ours(ringing)?;
        let call = P::calls(&self.0).ringing(known_as)?;
        let taker = Taker {
            service: self.clone(),
            registration: self.0.clients.register(),
            known_as,
            descriptors: contact.descriptor_socket()?,
        };
        call.hand(taker).await
    }

    pub(super) fn clients(&self) -> &clients::Handle {
        &self.0.clients
    }

    pub(super) fn serve_handed(&self, connection: Tied<Passed>) {
        self.0.client_socket.serve_handed(self, connection);
    }

    async fn reject_call<P: Rung>(
        &self,
        contact: &Contact,
        Reject { call, clear }: Reject<P>,
    ) -> Result<Found, Status> {
        let number = match call {
            Call::Ringing(of) => contact.ours(&of),
            Call::Dialed(of) => contact.ours(&of),
        };
        match number {
            Ok(number) => Ok(self.give_up::<P>(number, clear.map(P::clear)).await),
            Err(refused) => found(Err(refused)),
        }
    }

    async fn abort_circuit<P: Rung>(
        &self,
        contact: &Contact,
        calls::Abort { circuit, clear }: calls::Abort<P>,
    ) -> Result<Found, Status> {
        let circuit = contact.ours(&circuit).and_then(|n| P::calls(&self.0).circuit(n));
        found(match circuit {
            Ok(circuit) => circuit.abort(clear.map(P::clear)).await,
            Err(refused) => Err(refused),
        })
    }

    async fn give_up<P: Rung>(&self, call: Number, clear: Option<session::Clear>) -> Found {
        let calls = P::calls(&self.0);
        let rejected = match (calls.ringing(call), calls.dialed(call)) {
            (Ok(ringing), _) => ringing.reject(clear).await,
            (Err(_), Ok(dialed)) => dialed.reject(clear).await,
            (Err(_), Err(_)) => None,
        };
        match rejected {
            Some(()) => Found::Live,
            None if calls.became(call) => Found::Connected,
            None => Found::Ended,
        }
    }

    async fn connect_from<P, W>(
        &self,
        contact: Contact,
        ConnectRequest { endpoint, dial }: ConnectRequest<P>,
        place: impl FnOnce(&Self, &placing::From<'_, P>, &P::Dial) -> Result<Placing<P>, Status>,
    ) -> Result<Response<Events<W>>, Status>
    where
        P: Rung,
        Endpoint<P>: Descriptor,
        W: From<ConnectEvent<P>> + Send + 'static,
    {
        let number = contact.ours(&endpoint)?;
        let name = P::endpoints(&mut self.live()).get(number)?.name.clone();
        let source = P::source(&name, &dial)?;
        let from = placing::From { client: contact.client(), name: &name, source };
        let placed = match place(self, &from, &dial)?.await {
            Ok(placed) => Ok(placed),
            Err(NotPlaced::Failed(why)) => Err(why),
            Err(NotPlaced::Refused(why)) => return Err(why),
        };
        let connecting = dialing::start(dialing::Setup {
            owner: contact.client(),
            asked: Asked { source, dial },
            placed,
            table: Arc::clone(P::calls(&self.0)),
            switch: self.0.switch.clone(),
        })?;
        Ok(Response::new(Box::pin(stream::unfold(connecting, |mut connecting| async move {
            let event = connecting.next().await?;
            Some((Ok(event.into()), connecting))
        }))))
    }

    async fn attach_to<P, M, W>(
        &self,
        contact: Contact,
        written: impl Stream<Item = Result<M, Status>> + Send + 'static,
    ) -> Result<Response<Events<W>>, Status>
    where
        P: Rung,
        calls::AttachRequest<P>: TryFrom<M, Error = calls::Unfit>,
        M: Send + 'static,
        W: From<calls::AttachEvent<P>> + Send + 'static,
    {
        let mut written: circuit::Written<P> = Box::pin(written.map(|read| {
            let message = read.map_err(circuit::Unreadable::Over)?;
            Ok(calls::AttachRequest::<P>::try_from(message)?)
        }));
        let calls::Attach { circuit } = circuit::first(&mut written).await?;
        let circuit = P::calls(&self.0).circuit(contact.ours(&circuit)?)?;
        let (events, received) = mpsc::channel(HANDED_OVER);
        circuit.attach(written, events).await?;
        let said = ReceiverStream::new(received).map(sent);
        Ok(Response::new(Box::pin(said)))
    }

    fn reap(&self, client: Number) {
        self.reap_bound::<Ax25>(client);
        self.reap_bound::<Netrom>(client);
        self.reap_bound::<Rose>(client);
        self.reap_bound::<Arngll>(client);
        self.0.ax25.reap(client);
        self.0.netrom.reap(client);
        self.0.rose.reap(client);
    }

    fn reap_bound<P: Binds>(&self, client: Number)
    where
        Endpoint<P>: Descriptor,
    {
        let mut live = self.live();
        let theirs: Vec<Number> = P::endpoints(&mut live).of(client).map(|(n, _)| n).collect();
        for number in theirs {
            let _ = self.close_numbered::<P>(&mut live, number, Local::OwnerGone);
        }
    }

    fn listen_on<P, M, W>(
        &self,
        contact: &Contact,
        endpoint: Option<M>,
    ) -> Result<Response<Events<W>>, Status>
    where
        P: Binds + 'static,
        Endpoint<P>: Descriptor + TryFrom<M, Error = Malformed>,
        W: From<P::Event> + Send + 'static,
    {
        let endpoint: Endpoint<P> = required(endpoint, "endpoint")?;
        let number = contact.ours(&endpoint)?;
        let names = descriptor::Names { number, owner: contact.client() };
        Ok(Response::new(listened(self.start_listening::<P>(names)?)))
    }

    fn start_listening<P: Binds>(&self, names: descriptor::Names) -> Result<Heard<P>, Status>
    where
        Endpoint<P>: Descriptor,
    {
        let (told, events) = mpsc::channel(HANDED_OVER);
        let (listen, ended) = oneshot::channel();
        let mut live = self.live();
        let (open, listener) = answering_at::<P>(&mut live, names.number)?;
        open.endpoint = P::listen(self, names, open, listener, told).ok_or(Refused::AlreadyOpen)?;
        open.listen = Some(listen);
        self.tell(live.advertised.listen(listener, self.nodes_alias()));
        let listening =
            Listening { inner: Arc::downgrade(&self.0), number: names.number, of: PhantomData };
        Ok(Heard { _listening: listening, events, ended: Some(ended) })
    }
}

fn answering_at<P: Binds>(
    live: &mut Live,
    number: Number,
) -> Result<(&mut Open<P>, listener::Id), Status>
where
    Endpoint<P>: Descriptor,
{
    let open = P::endpoints(live).get_mut(number)?;
    let listener = open.listener.into().ok_or_else(|| {
        Malformed::new("endpoint", "an endpoint that only places calls hears none")
    })?;
    Ok((open, listener))
}

fn backlog(asked: Option<urf::packet::wire::Bounded<1, 1024>>) -> Option<NonZeroUsize> {
    asked.and_then(|asked| usize::try_from(asked.get()).ok()).and_then(NonZeroUsize::new)
}

fn found(ended: Result<Found, Refused>) -> Result<Found, Status> {
    match ended {
        Ok(found) => Ok(found),
        Err(Refused::Ended) => Ok(Found::Ended),
        Err(Refused::StaleInstance) => Ok(Found::StaleInstance),
        Err(refused) => Err(refused.into()),
    }
}

async fn while_registered<T>(
    contact: &Contact,
    answer: impl Future<Output = Result<T, Status>>,
) -> Result<T, Status> {
    let answered = contact.ended().run_until_cancelled_owned(answer).await;
    answered.unwrap_or_else(|| Err(Refused::NotRegistered.into()))
}

fn within<T, M>(message: M, field: &str) -> Result<T, Malformed>
where
    T: TryFrom<M, Error = Malformed>,
{
    required(Some(message), field)
}

#[tonic::async_trait]
impl Packet for Service {
    type RegisterStream = Events<v1::RegisterReply>;
    async fn register(
        &self,
        request: Request<v1::RegisterRequest>,
    ) -> Result<Response<Self::RegisterStream>, Status> {
        let clients = &self.0.clients;
        let (registration, handed) = match request.extensions().get::<Tie<Passed>>() {
            Some(tie) => {
                let Passed { registration, call } = tie.take().ok_or(Refused::AlreadyOpen)?;
                (registration, Some(call))
            }
            None => (clients.register(), None),
        };
        Ok(Response::new(registered(registration, clients.instance(), handed)))
    }

    async fn bind(&self, request: Request<v1::BindRequest>) -> Result<Response<v1::Bound>, Status> {
        use v1::bind_request::Protocol as Asked;
        use v1::bound::Protocol as Granted;
        let contact = self.contact(&request)?;
        let asked = request.into_inner().protocol.ok_or_else(|| Malformed::absent("protocol"))?;
        let granted = match asked {
            Asked::Ax25(bind) => {
                Granted::Ax25(self.bind_ax25(&contact, within(bind, "ax25")?)?.into())
            }
            Asked::Netrom(bind) => {
                Granted::Netrom(self.bind_netrom(&contact, within(bind, "netrom")?)?.into())
            }
            Asked::Rose(bind) => {
                Granted::Rose(self.bind_rose(&contact, within(bind, "rose")?)?.into())
            }
            Asked::Arngll(bind) => {
                Granted::Arngll(self.bind_arngll(&contact, &within(bind, "arngll")?)?.into())
            }
        };
        Ok(Response::new(v1::Bound { protocol: Some(granted) }))
    }

    async fn close(
        &self,
        request: Request<v1::CloseRequest>,
    ) -> Result<Response<v1::CloseReply>, Status> {
        use v1::close_request::Endpoint as Named;
        let contact = self.contact(&request)?;
        let named = request.into_inner().endpoint.ok_or_else(|| Malformed::absent("endpoint"))?;
        let found = match named {
            Named::Ax25(of) => self.close_named::<Ax25>(&contact, &within(of, "ax25")?),
            Named::Netrom(of) => self.close_named::<Netrom>(&contact, &within(of, "netrom")?),
            Named::Rose(of) => self.close_named::<Rose>(&contact, &within(of, "rose")?),
            Named::Arngll(of) => self.close_named::<Arngll>(&contact, &within(of, "arngll")?),
        }?;
        Ok(Response::new(v1::CloseReply { found: found.into() }))
    }

    async fn set_groups(
        &self,
        request: Request<v1::SetGroupsRequest>,
    ) -> Result<Response<v1::SetGroupsReply>, Status> {
        let contact = self.contact(&request)?;
        let asked = request.into_inner();
        let endpoint: Endpoint<Arngll> = required(asked.endpoint, "endpoint")?;
        let groups: Vec<urf::arngll::Group> = each(asked.groups, "groups")?;
        let number = contact.ours(&endpoint)?;
        let mut live = self.live();
        let open = live.arngll.get_mut(number)?;
        self.0.switch.listeners().regroup(open.listener, groups.clone());
        open.name.groups = groups;
        Ok(Response::new(v1::SetGroupsReply {}))
    }

    async fn answer(
        &self,
        request: Request<v1::AnswerRequest>,
    ) -> Result<Response<v1::AnswerReply>, Status> {
        use v1::answer_reply::Protocol as Answered;
        use v1::answer_request::Protocol as Asked;
        let contact = self.contact(&request)?;
        let asked = request.into_inner().protocol.ok_or_else(|| Malformed::absent("protocol"))?;
        let answered = match asked {
            Asked::Ax25(of) => Answered::Ax25(
                self.answer_ringing::<Ax25>(&contact, within(of, "ax25")?).await?.into(),
            ),
            Asked::Netrom(of) => Answered::Netrom(
                self.answer_ringing::<Netrom>(&contact, within(of, "netrom")?).await?.into(),
            ),
            Asked::Rose(of) => Answered::Rose(
                self.answer_ringing::<Rose>(&contact, within(of, "rose")?).await?.into(),
            ),
        };
        Ok(Response::new(v1::AnswerReply { protocol: Some(answered) }))
    }

    async fn reject(
        &self,
        request: Request<v1::RejectRequest>,
    ) -> Result<Response<v1::RejectReply>, Status> {
        use v1::reject_request::Protocol as Asked;
        let contact = self.contact(&request)?;
        let asked = request.into_inner().protocol.ok_or_else(|| Malformed::absent("protocol"))?;
        let found = match asked {
            Asked::Ax25(of) => self.reject_call::<Ax25>(&contact, within(of, "ax25")?).await,
            Asked::Netrom(of) => self.reject_call::<Netrom>(&contact, within(of, "netrom")?).await,
            Asked::Rose(of) => self.reject_call::<Rose>(&contact, within(of, "rose")?).await,
        }?;
        Ok(Response::new(v1::RejectReply { found: found.into() }))
    }

    async fn hand(
        &self,
        request: Request<v1::HandRequest>,
    ) -> Result<Response<v1::HandReply>, Status> {
        use v1::hand_request::Ringing as Asked;
        let contact = self.contact(&request)?;
        let asked = request.into_inner().ringing.ok_or_else(|| Malformed::absent("ringing"))?;
        match asked {
            Asked::Ax25(of) => self.hand_ringing::<Ax25>(&contact, &within(of, "ax25")?).await,
            Asked::Netrom(of) => {
                self.hand_ringing::<Netrom>(&contact, &within(of, "netrom")?).await
            }
            Asked::Rose(of) => self.hand_ringing::<Rose>(&contact, &within(of, "rose")?).await,
        }?;
        Ok(Response::new(v1::HandReply {}))
    }

    async fn abort(
        &self,
        request: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        use v1::abort_request::Protocol as Asked;
        let contact = self.contact(&request)?;
        let asked = request.into_inner().protocol.ok_or_else(|| Malformed::absent("protocol"))?;
        let found = match asked {
            Asked::Ax25(of) => self.abort_circuit::<Ax25>(&contact, within(of, "ax25")?).await,
            Asked::Netrom(of) => {
                self.abort_circuit::<Netrom>(&contact, within(of, "netrom")?).await
            }
            Asked::Rose(of) => self.abort_circuit::<Rose>(&contact, within(of, "rose")?).await,
        }?;
        Ok(Response::new(v1::AbortReply { found: found.into() }))
    }

    async fn send_pkt(
        &self,
        request: Request<v1::SendPktRequest>,
    ) -> Result<Response<v1::SendPktReply>, Status> {
        let contact = self.contact(&request)?;
        let client = contact.client();
        let asked = request.into_inner().packet.ok_or_else(|| Malformed::absent("packet"))?;
        let sent = self.sent(client, asked).await?;
        Ok(Response::new(v1::SendPktReply { protocol: Some(sent) }))
    }

    async fn circuit_stat(
        &self,
        request: Request<v1::CircuitStatRequest>,
    ) -> Result<Response<v1::CircuitStatReply>, Status> {
        use v1::circuit_stat_reply::Protocol as Status;
        use v1::circuit_stat_request::Circuit as Asked;
        let contact = self.contact(&request)?;
        let asked = request.into_inner().circuit.ok_or_else(|| Malformed::absent("circuit"))?;
        let status = match asked {
            Asked::Ax25(of) => {
                Status::Ax25(self.status::<Ax25>(&contact, within(of, "ax25")?).await?.into())
            }
            Asked::Netrom(of) => {
                Status::Netrom(self.status::<Netrom>(&contact, within(of, "netrom")?).await?.into())
            }
            Asked::Rose(of) => {
                Status::Rose(self.status::<Rose>(&contact, within(of, "rose")?).await?.into())
            }
        };
        Ok(Response::new(v1::CircuitStatReply { protocol: Some(status) }))
    }

    type MonitorStream = Events<v1::MonitorEvent>;

    async fn monitor(
        &self,
        request: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        let contact = self.contact(&request)?;
        let watch = Watch::try_from(request.into_inner())?;
        Ok(Response::new(self.watch(&contact, watch)?))
    }
}

#[tonic::async_trait]
impl Station for Service {
    async fn configuration(
        &self,
        _: Request<v1::ConfigurationRequest>,
    ) -> Result<Response<v1::ConfigurationReply>, Status> {
        let (generation, identity) = self.0.stack.configuration();
        let identity = identity::in_force(identity, |port| {
            self.0.switch.link_on(Beneath::Port(port, None)).port
        });
        Ok(Response::new(Configuration { generation, identity }.into()))
    }

    async fn neighbor_stat(
        &self,
        _: Request<v1::NeighborStatRequest>,
    ) -> Result<Response<v1::NeighborStatReply>, Status> {
        let neighbors = self.neighbors().await?.into_iter().map(Into::into).collect();
        Ok(Response::new(v1::NeighborStatReply { neighbors }))
    }

    async fn route_stat(
        &self,
        _: Request<v1::RouteStatRequest>,
    ) -> Result<Response<v1::RouteStatReply>, Status> {
        Ok(Response::new(self.routes().await?.into()))
    }

    async fn info(&self, _: Request<v1::InfoRequest>) -> Result<Response<v1::InfoReply>, Status> {
        Ok(Response::new(self.information().into()))
    }

    async fn ports(
        &self,
        _: Request<v1::PortsRequest>,
    ) -> Result<Response<v1::PortsReply>, Status> {
        let ports = self.described_ports().await.into_iter().map(Into::into).collect();
        Ok(Response::new(v1::PortsReply { ports }))
    }

    async fn objects(
        &self,
        request: Request<v1::ObjectsRequest>,
    ) -> Result<Response<v1::ObjectsReply>, Status> {
        let client = self.caller(&request)?;
        self.held(client).await.map(v1::ObjectsReply::from).map(Response::new)
    }
}

macro_rules! calls_served {
    ($(
        $P:ident = $wire:ident :: $server:ident by $place:ident $({ $($unary:tt)* })?
    ),+ $(,)?) => {$(
        #[tonic::async_trait]
        impl $server::$P for Service {
            type ListenStream = Events<v1::$wire::ListenEvent>;

            async fn listen(
                &self,
                request: Request<v1::$wire::ListenRequest>,
            ) -> Result<Response<Self::ListenStream>, Status> {
                let contact = self.contact(&request)?;
                self.listen_on::<$P, _, _>(&contact, request.into_inner().endpoint)
            }

            type ConnectStream = Events<v1::$wire::ConnectEvent>;

            async fn connect(
                &self,
                request: Request<v1::$wire::ConnectRequest>,
            ) -> Result<Response<Self::ConnectStream>, Status> {
                let contact = self.contact(&request)?;
                let asked = ConnectRequest::<$P>::try_from(request.into_inner())?;
                self.connect_from(contact, asked, Self::$place).await
            }

            type AttachStream = Events<v1::$wire::AttachEvent>;

            async fn attach(
                &self,
                request: Request<Streaming<v1::$wire::AttachRequest>>,
            ) -> Result<Response<Self::AttachStream>, Status> {
                let contact = self.contact(&request)?;
                self.attach_to::<$P, _, _>(contact, request.into_inner()).await
            }

            $($($unary)*)?
        }
    )+};
}

calls_served! {
    Ax25 = ax25::ax25_server by place_ax25 {
        async fn test(
            &self,
            request: Request<v1::ax25::TestRequest>,
        ) -> Result<Response<v1::ax25::TestReply>, Status> {
            let contact = self.contact(&request)?;
            let test = ax25::wire::Test::try_from(request.into_inner())?;
            let tested = while_registered(&contact, self.test(contact.client(), test)).await?;
            Ok(Response::new(tested.into()))
        }

        async fn query(
            &self,
            request: Request<v1::ax25::QueryRequest>,
        ) -> Result<Response<v1::ax25::QueryReply>, Status> {
            let contact = self.contact(&request)?;
            let query = ax25::wire::Query::try_from(request.into_inner())?;
            let queried = while_registered(&contact, self.query(contact.client(), query)).await?;
            Ok(Response::new(queried.into()))
        }
    },
    Netrom = netrom::netrom_server by place_netrom,
    Rose = rose::rose_server by place_rose,
}

#[tonic::async_trait]
impl arngll_server::Arngll for Service {
    type ListenStream = Events<v1::arngll::ListenEvent>;

    async fn listen(
        &self,
        request: Request<v1::arngll::ListenRequest>,
    ) -> Result<Response<Self::ListenStream>, Status> {
        let contact = self.contact(&request)?;
        self.listen_on::<Arngll, _, _>(&contact, request.into_inner().endpoint)
    }
}

mod addresses;
mod asking;
mod control;
mod info;
mod neighbors;
mod objects;
mod placing;
mod routes;
mod sending;
mod watching;

#[cfg(test)]
mod tests;

fn ax25_lists(lists: Option<&ax25::wire::Listed>) -> Vec<Lists> {
    lists.map_or_else(
        || vec![Lists::Nothing],
        |listed| listed.pids.iter().map(|pid| Lists::Pid(pid.into())).collect(),
    )
}

fn arngll_names(
    port: port::Num,
    address: urf::arngll::HamAddr,
    protocols: Option<&arngll::wire::Protocols>,
) -> Vec<Name> {
    match protocols {
        None => vec![Name::Arngll { port, address, protocol: None }],
        Some(listed) => listed
            .iter()
            .map(|protocol| Name::Arngll { port, address, protocol: Some(protocol) })
            .collect(),
    }
}

fn rose_answers(name: &rose::wire::Name) -> Option<Answers<rose::wire::Name>> {
    let rose::wire::Name::Station { address, ax25, identifiers } = name else { return None };
    let (takes, names) = rose_names(*address, *ax25, identifiers.as_ref());
    let at = Address::Rose { address: *address, ax25: *ax25 };
    Some(Answers { name: name.clone(), address: at, ports: Ports::Every, takes, names })
}

fn rose_names(
    address: rose::Address,
    ax25: Option<station::Id>,
    identifiers: Option<&rose::wire::Identifiers>,
) -> (Takes, Vec<Name>) {
    let Some(listed) = identifiers else {
        return (Takes::Rest, vec![Name::Rose { address, ax25, identifier: None }]);
    };
    let takes = Takes::Only(listener::Listing { octets: listed.iter().collect(), peers: vec![] });
    let names = listed
        .iter()
        .map(|identifier| Name::Rose { address, ax25, identifier: Some(identifier) })
        .collect();
    (takes, names)
}

enum NetromBinding {
    CallsOnly,
    Station(Pattern, Option<Advertisement>),
    Datagrams(station::Id, netrom::wire::Families),
}

fn netrom_binding(name: netrom::wire::Name) -> NetromBinding {
    match name {
        netrom::wire::Name::CallsOnly => NetromBinding::CallsOnly,
        netrom::wire::Name::Station { id, advertise } => {
            let aliases: Vec<_> = advertise.into_iter().map(|of| (of.alias, of.quality)).collect();
            let advertises = !aliases.is_empty();
            let advertisement = advertises.then_some(Advertisement { station: id, aliases });
            NetromBinding::Station(id.into(), advertisement)
        }
        netrom::wire::Name::AnySsid(callsign) => {
            NetromBinding::Station(Pattern { callsign, ssid: None }, None)
        }
        netrom::wire::Name::Datagrams { node, families } => {
            NetromBinding::Datagrams(node, families)
        }
    }
}

fn listed_protocols(
    protocols: Option<&arngll::wire::Protocols>,
) -> Option<std::collections::BTreeSet<urf::arngll::Protocol>> {
    Some(protocols?.iter().collect())
}
