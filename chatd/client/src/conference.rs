// SPDX-License-Identifier: ISC

use bstr::{BStr, BString};
use chat_api::v1;
use jiff::Timestamp;
use tokio::sync::mpsc;
use tonic::transport::Channel;
use zeromq::{Socket, SocketOptions, SocketRecv, SubSocket, ZmqMessage};

use urf::netrom;
use urf::station;
use urf::time;

use crate::Error;
use crate::chat::{Life, LinkId, Topic as Room, User, Via};
use crate::convers::Channel as Number;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Conference {
    Chat,
    Convers,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Topic {
    Chat(Room),
    Convers(Number),
}

impl Topic {
    pub fn conference(&self) -> Conference {
        match self {
            Self::Chat(_) => Conference::Chat,
            Self::Convers(_) => Conference::Convers,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attributes {
    pub name: BString,
    pub qth: BString,
    pub personal: BString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Seat(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Node {
    Here,
    Seat(Seat),
    Remote(String),
}

impl Node {
    pub fn is_here(&self) -> bool {
        matches!(self, Self::Here | Self::Seat(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub callsign: BString,
    pub node: Node,
    pub attributes: Attributes,
}

impl Member {
    pub fn answers_to(&self, who: &BStr) -> bool {
        self.callsign.eq_ignore_ascii_case(who) || self.attributes.name.eq_ignore_ascii_case(who)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Line,
    Action,
    Notice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Arrived { topic: Topic, member: Member },
    Departed { topic: Topic, member: Member },
    Said { topic: Topic, from: Member, kind: Kind, text: BString, to: Option<BString> },
    Changed { topic: Topic, member: Member },
    Invited { topic: Topic, from: Member, to: BString },
    TopicSet { topic: Topic, by: Member, text: BString },
}

impl Event {
    pub fn topic(&self) -> &Topic {
        match self {
            Self::Arrived { topic, .. }
            | Self::Departed { topic, .. }
            | Self::Said { topic, .. }
            | Self::Changed { topic, .. }
            | Self::Invited { topic, .. }
            | Self::TopicSet { topic, .. } => topic,
        }
    }

    pub fn is_private(&self) -> bool {
        matches!(self, Self::Said { to: Some(_), .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Topic(Topic),
    Station(BString),
}

impl Address {
    pub fn frame(&self) -> Vec<u8> {
        match self {
            Self::Topic(Topic::Chat(room)) => {
                [Conference::Chat.prefix().as_bytes(), room.as_bstr()].concat()
            }
            Self::Topic(Topic::Convers(channel)) => {
                format!("{}{channel}", Conference::Convers.prefix()).into_bytes()
            }
            Self::Station(call) => ["to/".as_bytes(), &call.to_ascii_uppercase(), b"/"].concat(),
        }
    }
}

impl Conference {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Chat => "chat/",
            Self::Convers => "convers/",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Down {
    pub at: Timestamp,
    pub origin: Node,
    pub sequence: u64,
    pub event: Event,
}

fn malformed<T>(field: &'static str) -> impl FnOnce(T) -> Error {
    move |_| Error::Malformed(field)
}

impl TryFrom<v1::Conference> for Conference {
    type Error = Error;

    fn try_from(conference: v1::Conference) -> Result<Self, Error> {
        match conference {
            v1::Conference::Unspecified => Err(Error::Malformed("conference")),
            v1::Conference::Chat => Ok(Self::Chat),
            v1::Conference::Convers => Ok(Self::Convers),
        }
    }
}

impl From<Conference> for v1::Conference {
    fn from(conference: Conference) -> Self {
        match conference {
            Conference::Chat => Self::Chat,
            Conference::Convers => Self::Convers,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} is the number of no conference")]
pub struct NotAConference(u64);

impl Conference {
    pub fn number(self) -> u64 {
        match self {
            Self::Chat => 1,
            Self::Convers => 2,
        }
    }
}

impl TryFrom<u64> for Conference {
    type Error = NotAConference;

    fn try_from(number: u64) -> Result<Self, NotAConference> {
        [Self::Chat, Self::Convers]
            .into_iter()
            .find(|conference| conference.number() == number)
            .ok_or(NotAConference(number))
    }
}

impl TryFrom<v1::Topic> for Topic {
    type Error = Error;

    fn try_from(topic: v1::Topic) -> Result<Self, Error> {
        match topic.conference.ok_or(Error::Malformed("topic"))? {
            v1::topic::Conference::Chat(room) if !room.trim_ascii().is_empty() => {
                Ok(Self::Chat(Room::new(room.trim_ascii())))
            }
            v1::topic::Conference::Chat(_) => Err(Error::Malformed("chat room")),
            v1::topic::Conference::Convers(number) => Ok(Self::Convers(Number(number))),
        }
    }
}

impl From<&Topic> for v1::Topic {
    fn from(topic: &Topic) -> Self {
        let conference = match topic {
            Topic::Chat(room) => v1::topic::Conference::Chat(room.as_bstr().to_vec()),
            Topic::Convers(Number(number)) => v1::topic::Conference::Convers(*number),
        };
        Self { conference: Some(conference) }
    }
}

fn topic(topic: Option<v1::Topic>) -> Result<Topic, Error> {
    topic.ok_or(Error::Malformed("topic"))?.try_into()
}

impl From<v1::Attributes> for Attributes {
    fn from(attributes: v1::Attributes) -> Self {
        Self {
            name: attributes.name.into(),
            qth: attributes.qth.into(),
            personal: attributes.personal.into(),
        }
    }
}

impl From<&Attributes> for v1::Attributes {
    fn from(attributes: &Attributes) -> Self {
        Self {
            name: attributes.name.to_vec(),
            qth: attributes.qth.to_vec(),
            personal: attributes.personal.to_vec(),
        }
    }
}

impl TryFrom<v1::Node> for Node {
    type Error = Error;

    fn try_from(node: v1::Node) -> Result<Self, Error> {
        match node.node.ok_or(Error::Malformed("node"))? {
            v1::node::Node::Here(_) => Ok(Self::Here),
            v1::node::Node::Seat(seat) => Ok(Self::Seat(Seat(seat))),
            v1::node::Node::Remote(remote) => Ok(Self::Remote(remote)),
        }
    }
}

impl From<&Node> for v1::Node {
    fn from(node: &Node) -> Self {
        let node = match node {
            Node::Here => v1::node::Node::Here(v1::Here {}),
            Node::Seat(Seat(seat)) => v1::node::Node::Seat(*seat),
            Node::Remote(remote) => v1::node::Node::Remote(remote.clone()),
        };
        Self { node: Some(node) }
    }
}

impl TryFrom<v1::Member> for Member {
    type Error = Error;

    fn try_from(member: v1::Member) -> Result<Self, Error> {
        Ok(Self {
            callsign: member.callsign.into(),
            node: member.node.ok_or(Error::Malformed("member node"))?.try_into()?,
            attributes: member.attributes.unwrap_or_default().into(),
        })
    }
}

impl From<&Member> for v1::Member {
    fn from(member: &Member) -> Self {
        Self {
            callsign: member.callsign.to_vec(),
            node: Some((&member.node).into()),
            attributes: Some((&member.attributes).into()),
        }
    }
}

fn member(member: Option<v1::Member>) -> Result<Member, Error> {
    member.ok_or(Error::Malformed("member"))?.try_into()
}

fn origin(origin: Option<v1::Node>) -> Result<Node, Error> {
    match Node::try_from(origin.ok_or(Error::Malformed("origin"))?)? {
        Node::Seat(_) => Err(Error::Malformed("origin")),
        node => Ok(node),
    }
}

impl TryFrom<v1::Kind> for Kind {
    type Error = Error;

    fn try_from(kind: v1::Kind) -> Result<Self, Error> {
        match kind {
            v1::Kind::Unspecified => Err(Error::Malformed("kind")),
            v1::Kind::Line => Ok(Self::Line),
            v1::Kind::Action => Ok(Self::Action),
            v1::Kind::Notice => Ok(Self::Notice),
        }
    }
}

impl From<Kind> for v1::Kind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Line => Self::Line,
            Kind::Action => Self::Action,
            Kind::Notice => Self::Notice,
        }
    }
}

impl TryFrom<v1::Down> for Down {
    type Error = Error;

    fn try_from(down: v1::Down) -> Result<Self, Error> {
        use v1::down::Message as M;
        let at = down.at.ok_or(Error::Malformed("time"))?;
        let at = time::timestamp(&at).map_err(malformed("time"))?;
        let event = match down.message.ok_or(Error::Malformed("message"))? {
            M::Arrived(arrived) => {
                Event::Arrived { topic: topic(arrived.topic)?, member: member(arrived.member)? }
            }
            M::Departed(departed) => {
                Event::Departed { topic: topic(departed.topic)?, member: member(departed.member)? }
            }
            M::Said(said) => Event::Said {
                kind: said.kind().try_into()?,
                topic: topic(said.topic)?,
                from: member(said.from)?,
                text: said.text.into(),
                to: said.to.map(BString::from),
            },
            M::Changed(changed) => {
                Event::Changed { topic: topic(changed.topic)?, member: member(changed.member)? }
            }
            M::Invited(invited) => Event::Invited {
                topic: topic(invited.topic)?,
                from: member(invited.from)?,
                to: invited.to.into(),
            },
            M::TopicSet(set) => Event::TopicSet {
                topic: topic(set.topic)?,
                by: member(set.by)?,
                text: set.text.into(),
            },
        };
        Ok(Self { at, origin: origin(down.origin)?, sequence: down.sequence, event })
    }
}

fn members_of(members: Vec<v1::Member>) -> Result<Vec<Member>, Error> {
    members.into_iter().map(Member::try_from).collect()
}

fn joined_of(joined: v1::Joined) -> Result<(Topic, Vec<Member>), Error> {
    Ok((topic(joined.topic)?, members_of(joined.members)?))
}

impl From<&Down> for v1::Down {
    fn from(down: &Down) -> Self {
        use v1::down::Message as M;
        let topic = Some(down.event.topic().into());
        let message = match &down.event {
            Event::Arrived { member, .. } => {
                M::Arrived(v1::Arrived { topic, member: Some(member.into()) })
            }
            Event::Departed { member, .. } => {
                M::Departed(v1::Departed { topic, member: Some(member.into()) })
            }
            Event::Said { from, kind, text, to, .. } => M::Said(v1::Said {
                topic,
                from: Some(from.into()),
                kind: v1::Kind::from(*kind).into(),
                text: text.to_vec(),
                to: to.as_ref().map(|to| to.to_vec()),
            }),
            Event::Changed { member, .. } => {
                M::Changed(v1::Changed { topic, member: Some(member.into()) })
            }
            Event::Invited { from, to, .. } => {
                M::Invited(v1::Invited { topic, from: Some(from.into()), to: to.to_vec() })
            }
            Event::TopicSet { by, text, .. } => {
                M::TopicSet(v1::TopicSet { topic, by: Some(by.into()), text: text.to_vec() })
            }
        };
        Self {
            at: Some(time::wire_timestamp(down.at)),
            origin: Some((&down.origin).into()),
            sequence: down.sequence,
            message: Some(message),
        }
    }
}

pub struct Subscription {
    downs: mpsc::Receiver<Down>,
}

const SUBSCRIBER_QUEUE: usize = 1000;

impl Subscription {
    pub async fn open(endpoint: &str, conference: Conference, me: &str) -> Result<Self, Error> {
        let private = Address::Station(me.into()).frame();
        let private = std::str::from_utf8(&private).map_err(malformed("caller"))?;
        let mut options = SocketOptions::default();
        options.connect_timeout(urf::dial::REPLY);
        let mut socket = SubSocket::with_options(options);
        socket.subscribe(conference.prefix()).await?;
        socket.subscribe(private).await?;
        socket.connect(endpoint).await?;
        Ok(Self::over(socket))
    }

    fn over(socket: impl SocketRecv + Send + 'static) -> Self {
        let (heard, downs) = mpsc::channel(SUBSCRIBER_QUEUE);
        tokio::spawn(listen(socket, heard));
        Self { downs }
    }

    pub async fn next(&mut self) -> Option<Down> {
        self.downs.recv().await
    }
}

async fn listen(mut socket: impl SocketRecv, heard: mpsc::Sender<Down>) {
    loop {
        let received = tokio::select! {
            () = heard.closed() => return,
            received = socket.recv() => received,
        };
        let Ok(message) = received else { continue };
        if let Some(down) = published(&message) {
            let _ = heard.try_send(down);
        }
    }
}

fn published(message: &ZmqMessage) -> Option<Down> {
    use prost::Message as _;
    let body = message.get(1)?;
    let down = v1::Down::decode(body.as_ref()).ok()?;
    Down::try_from(down).ok()
}

pub fn message(address: &Address, down: &Down) -> ZmqMessage {
    use prost::Message as _;
    let mut message = ZmqMessage::from(address.frame());
    message.push_back(v1::Down::from(down).encode_to_vec().into());
    message
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownNode {
    pub id: station::Id,
    pub alias: Option<netrom::Alias>,
    pub version: Option<BString>,
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLink {
    pub id: station::Id,
    pub alias: Option<netrom::Alias>,
    pub life: Life,
}

fn station_id(id: &str) -> Result<station::Id, Error> {
    id.parse::<station::Id>().map_err(malformed("node"))
}

fn alias(alias: &str) -> Result<Option<netrom::Alias>, Error> {
    if alias.is_empty() {
        return Ok(None);
    }
    netrom::Alias::parse(alias).map(Some).map_err(malformed("alias"))
}

fn alias_text(alias: Option<&netrom::Alias>) -> String {
    alias.map(ToString::to_string).unwrap_or_default()
}

impl TryFrom<v1::KnownNode> for KnownNode {
    type Error = Error;

    fn try_from(node: v1::KnownNode) -> Result<Self, Error> {
        Ok(Self {
            id: station_id(&node.id)?,
            alias: alias(&node.alias)?,
            version: node.version.map(BString::from),
            local: node.local,
        })
    }
}

impl From<&KnownNode> for v1::KnownNode {
    fn from(node: &KnownNode) -> Self {
        Self {
            id: node.id.to_string(),
            alias: alias_text(node.alias.as_ref()),
            version: node.version.as_ref().map(|version| version.to_vec()),
            local: node.local,
        }
    }
}

impl TryFrom<v1::Life> for Life {
    type Error = Error;

    fn try_from(life: v1::Life) -> Result<Self, Error> {
        match life {
            v1::Life::Unspecified => Err(Error::Malformed("link state")),
            v1::Life::Idle => Ok(Self::Idle),
            v1::Life::Connecting => Ok(Self::Connecting),
            v1::Life::Greeting => Ok(Self::Greeting),
            v1::Life::Linked => Ok(Self::Linked),
            v1::Life::Answering => Ok(Self::Answering),
        }
    }
}

impl From<Life> for v1::Life {
    fn from(life: Life) -> Self {
        match life {
            Life::Idle => Self::Idle,
            Life::Connecting => Self::Connecting,
            Life::Greeting => Self::Greeting,
            Life::Linked => Self::Linked,
            Life::Answering => Self::Answering,
        }
    }
}

impl TryFrom<v1::User> for User {
    type Error = Error;

    fn try_from(user: v1::User) -> Result<Self, Error> {
        Ok(Self {
            id: user.id.parse::<station::Id>().map_err(malformed("user"))?,
            name: user.name.into(),
            qth: user.qth.into(),
            node: station_id(&user.node)?,
            topic: Room::new(user.topic),
            via: user.link.map_or(Via::Local, |link| Via::Link(LinkId(link))),
        })
    }
}

impl From<&User> for v1::User {
    fn from(user: &User) -> Self {
        Self {
            id: user.id.to_string(),
            name: user.name.to_vec(),
            qth: user.qth.to_vec(),
            node: user.node.to_string(),
            topic: user.topic.as_bstr().to_vec(),
            link: match user.via {
                Via::Local => None,
                Via::Link(LinkId(link)) => Some(link),
            },
        }
    }
}

impl TryFrom<v1::ChatLink> for ChatLink {
    type Error = Error;

    fn try_from(link: v1::ChatLink) -> Result<Self, Error> {
        let life = link.life().try_into()?;
        Ok(Self { id: station_id(&link.id)?, alias: alias(&link.alias)?, life })
    }
}

impl From<&ChatLink> for v1::ChatLink {
    fn from(link: &ChatLink) -> Self {
        Self {
            id: link.id.to_string(),
            alias: alias_text(link.alias.as_ref()),
            life: v1::Life::from(link.life).into(),
        }
    }
}

#[derive(Clone)]
pub struct Conferences {
    client: v1::conferences_client::ConferencesClient<Channel>,
}

impl Conferences {
    pub fn at(address: &urf::dial::Address) -> Self {
        Self::over(urf::dial::dial_lazy_within(address, urf::dial::REPLY))
    }

    pub fn over(channel: Channel) -> Self {
        Self { client: v1::conferences_client::ConferencesClient::new(channel) }
    }

    pub async fn sit(&self, caller: &station::Id, conference: Conference) -> Result<Seated, Error> {
        let caller = caller.to_string();
        let mut client = self.client.clone();
        let endpoint = client.endpoint(v1::EndpointRequest {}).await?.into_inner().address;
        let subscription = Subscription::open(&endpoint, conference, &caller).await?;
        let request =
            v1::SitRequest { caller, conference: v1::Conference::from(conference).into() };
        let mut held = client.sit(request).await?.into_inner();
        let seated = held.message().await?.ok_or(Error::Malformed("answer to a seat taken"))?;
        Ok(Seated { client, seat: Seat(seated.seat), subscription, held })
    }

    pub async fn members(&self, topic: &Topic) -> Result<Vec<Member>, Error> {
        let request = v1::MembersRequest { topic: Some(topic.into()) };
        let joined = self.client.clone().members(request).await?.into_inner();
        Ok(joined_of(joined)?.1)
    }

    pub async fn history(&self, topic: &Topic) -> Result<Vec<Down>, Error> {
        let request = v1::HistoryRequest { topic: Some(topic.into()) };
        let reply = self.client.clone().history(request).await?.into_inner();
        reply.said.into_iter().map(Down::try_from).collect()
    }

    pub async fn topics(&self, conference: Conference) -> Result<Vec<(Topic, Vec<Member>)>, Error> {
        let request = v1::TopicsRequest { conference: v1::Conference::from(conference).into() };
        let list = self.client.clone().topics(request).await?.into_inner();
        list.topics.into_iter().map(joined_of).collect()
    }

    pub async fn nodes(&self) -> Result<Vec<KnownNode>, Error> {
        let list = self.client.clone().nodes(v1::NodesRequest {}).await?.into_inner();
        list.nodes.into_iter().map(KnownNode::try_from).collect()
    }

    pub async fn links(&self) -> Result<Vec<ChatLink>, Error> {
        let list = self.client.clone().links(v1::LinksRequest {}).await?.into_inner();
        list.links.into_iter().map(ChatLink::try_from).collect()
    }

    pub async fn relink(&self) -> Result<(), Error> {
        self.client.clone().relink(v1::RelinkRequest {}).await?;
        Ok(())
    }

    pub async fn users(&self) -> Result<Vec<User>, Error> {
        let list = self.client.clone().users(v1::UsersRequest {}).await?.into_inner();
        list.users.into_iter().map(User::try_from).collect()
    }

    pub async fn post(
        &self,
        caller: &station::Id,
        topic: &Topic,
        text: &BStr,
    ) -> Result<(), Error> {
        let request = v1::PostRequest {
            caller: caller.to_string(),
            topic: Some(topic.into()),
            text: text.to_vec(),
        };
        self.client.clone().post(request).await?;
        Ok(())
    }

    pub async fn is_partner(
        &self,
        caller: &station::Id,
        conference: Conference,
    ) -> Result<bool, Error> {
        let request = v1::IsPartnerRequest {
            caller: caller.to_string(),
            conference: v1::Conference::from(conference).into(),
        };
        Ok(self.client.clone().is_partner(request).await?.into_inner().partner)
    }
}

pub struct Seated {
    client: v1::conferences_client::ConferencesClient<Channel>,
    seat: Seat,
    subscription: Subscription,
    held: tonic::Streaming<v1::Seated>,
}

impl Seated {
    pub fn seat(&self) -> Seat {
        self.seat
    }

    pub async fn next(&mut self) -> Option<Down> {
        tokio::select! {
            biased;
            down = self.subscription.next() => down,
            _ = self.held.message() => None,
        }
    }

    pub async fn join(
        &mut self,
        topic: &Topic,
        attributes: &Attributes,
    ) -> Result<Vec<Member>, Error> {
        let request = v1::JoinRequest {
            seat: self.seat.0,
            topic: Some(topic.into()),
            attributes: Some(attributes.into()),
        };
        let joined = self.client.join(request).await?.into_inner();
        Ok(joined_of(joined)?.1)
    }

    pub async fn leave(&mut self, topic: &Topic) -> Result<(), Error> {
        let request = v1::LeaveRequest { seat: self.seat.0, topic: Some(topic.into()) };
        self.client.leave(request).await?;
        Ok(())
    }

    pub async fn say(
        &mut self,
        topic: &Topic,
        kind: Kind,
        text: &BStr,
        to: Option<&BStr>,
    ) -> Result<(), Error> {
        let request = v1::SayRequest {
            seat: self.seat.0,
            topic: Some(topic.into()),
            kind: v1::Kind::from(kind).into(),
            text: text.to_vec(),
            to: to.map(|to| to.to_vec()),
        };
        self.client.say(request).await?;
        Ok(())
    }

    pub async fn update(&mut self, topic: &Topic, attributes: &Attributes) -> Result<(), Error> {
        let request = v1::UpdateRequest {
            seat: self.seat.0,
            topic: Some(topic.into()),
            attributes: Some(attributes.into()),
        };
        self.client.update(request).await?;
        Ok(())
    }

    pub async fn rename(&mut self, name: &BStr) -> Result<(), Error> {
        self.client.rename(v1::RenameRequest { seat: self.seat.0, name: name.to_vec() }).await?;
        Ok(())
    }

    pub async fn invite(&mut self, to: &BStr, topic: &Topic) -> Result<(), Error> {
        let request =
            v1::InviteRequest { seat: self.seat.0, to: to.to_vec(), topic: Some(topic.into()) };
        self.client.invite(request).await?;
        Ok(())
    }

    pub async fn set_topic(&mut self, topic: &Topic, text: &BStr) -> Result<(), Error> {
        let request = v1::SetTopicRequest {
            seat: self.seat.0,
            topic: Some(topic.into()),
            text: text.to_vec(),
        };
        self.client.set_topic(request).await?;
        Ok(())
    }
}

#[cfg(test)]
mod properties;
#[cfg(test)]
mod tests;
