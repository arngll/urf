// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;
use tonic::transport::Channel;

use super::Error;
use crate::chat::message::Topic as Room;
use crate::convers::protocol::Channel as Number;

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

impl std::fmt::Display for Topic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Chat(room) => write!(f, "chat/{room}"),
            Self::Convers(channel) => write!(f, "convers/{channel}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attributes {
    pub name: String,
    pub qth: String,
    pub personal: String,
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
    pub callsign: String,
    pub node: Node,
    pub attributes: Attributes,
}

impl Member {
    pub fn answers_to(&self, who: &str) -> bool {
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
    Said { topic: Topic, from: Member, kind: Kind, text: String, to: Option<String> },
    Changed { topic: Topic, member: Member },
    Invited { topic: Topic, from: Member, to: String },
    TopicSet { topic: Topic, by: Member, text: String },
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
    Station(String),
}

impl Address {
    pub fn frame(&self) -> String {
        match self {
            Self::Topic(topic) => topic.to_string(),
            Self::Station(call) => format!("to/{}/", call.to_ascii_uppercase()),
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

impl TryFrom<v1::Topic> for Topic {
    type Error = Error;

    fn try_from(topic: v1::Topic) -> Result<Self, Error> {
        match topic.conference.ok_or(Error::Malformed("topic"))? {
            v1::topic::Conference::Chat(room) if !room.trim().is_empty() => {
                Ok(Self::Chat(Room::new(room.trim())))
            }
            v1::topic::Conference::Chat(_) => Err(Error::Malformed("chat room")),
            v1::topic::Conference::Convers(number) => Ok(Self::Convers(Number(number))),
        }
    }
}

impl From<&Topic> for v1::Topic {
    fn from(topic: &Topic) -> Self {
        let conference = match topic {
            Topic::Chat(room) => v1::topic::Conference::Chat(room.as_str().to_owned()),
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
        Self { name: attributes.name, qth: attributes.qth, personal: attributes.personal }
    }
}

impl From<&Attributes> for v1::Attributes {
    fn from(attributes: &Attributes) -> Self {
        Self {
            name: attributes.name.clone(),
            qth: attributes.qth.clone(),
            personal: attributes.personal.clone(),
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
            callsign: member.callsign,
            node: member.node.ok_or(Error::Malformed("member node"))?.try_into()?,
            attributes: member.attributes.unwrap_or_default().into(),
        })
    }
}

impl From<&Member> for v1::Member {
    fn from(member: &Member) -> Self {
        Self {
            callsign: member.callsign.clone(),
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
        let at = Timestamp::new(at.seconds, at.nanos).map_err(malformed("time"))?;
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
                text: said.text,
                to: said.to,
            },
            M::Changed(changed) => {
                Event::Changed { topic: topic(changed.topic)?, member: member(changed.member)? }
            }
            M::Invited(invited) => Event::Invited {
                topic: topic(invited.topic)?,
                from: member(invited.from)?,
                to: invited.to,
            },
            M::TopicSet(set) => {
                Event::TopicSet { topic: topic(set.topic)?, by: member(set.by)?, text: set.text }
            }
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
                text: text.clone(),
                to: to.clone(),
            }),
            Event::Changed { member, .. } => {
                M::Changed(v1::Changed { topic, member: Some(member.into()) })
            }
            Event::Invited { from, to, .. } => {
                M::Invited(v1::Invited { topic, from: Some(from.into()), to: to.clone() })
            }
            Event::TopicSet { by, text, .. } => {
                M::TopicSet(v1::TopicSet { topic, by: Some(by.into()), text: text.clone() })
            }
        };
        Self {
            at: Some(prost_types::Timestamp {
                seconds: down.at.as_second(),
                nanos: down.at.subsec_nanosecond(),
            }),
            origin: Some((&down.origin).into()),
            sequence: down.sequence,
            message: Some(message),
        }
    }
}

pub struct Subscription {
    downs: tokio::sync::mpsc::Receiver<Down>,
}

const HEARD: usize = 256;
const LISTENING: i32 = 500;

impl Subscription {
    pub fn open(endpoint: &str, conference: Conference, me: &str) -> Result<Self, Error> {
        let context = zmq::Context::new();
        let socket = context.socket(zmq::SUB).map_err(malformed("subscription"))?;
        socket.set_rcvtimeo(LISTENING).map_err(malformed("subscription"))?;
        socket.connect(endpoint).map_err(malformed("subscription"))?;
        socket.set_subscribe(conference.prefix().as_bytes()).map_err(malformed("subscription"))?;
        let private = Address::Station(me.to_owned()).frame();
        socket.set_subscribe(private.as_bytes()).map_err(malformed("subscription"))?;
        let (heard, downs) = tokio::sync::mpsc::channel(HEARD);
        std::thread::spawn(move || listen(&socket, &heard));
        Ok(Self { downs })
    }

    pub async fn next(&mut self) -> Option<Down> {
        self.downs.recv().await
    }
}

fn listen(socket: &zmq::Socket, heard: &tokio::sync::mpsc::Sender<Down>) {
    use prost::Message as _;
    while !heard.is_closed() {
        let Ok(frames) = socket.recv_multipart(0) else { continue };
        let Some(body) = frames.get(1) else { continue };
        let Some(down) =
            v1::Down::decode(body.as_slice()).ok().and_then(|down| Down::try_from(down).ok())
        else {
            continue;
        };
        if heard.blocking_send(down).is_err() {
            return;
        }
    }
}

pub fn frames(address: &Address, down: &Down) -> [Vec<u8>; 2] {
    use prost::Message as _;
    [address.frame().into_bytes(), v1::Down::from(down).encode_to_vec()]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownNode {
    pub id: crate::types::station::Id,
    pub alias: Option<crate::types::netrom::Alias>,
    pub version: Option<String>,
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLink {
    pub id: crate::types::station::Id,
    pub alias: Option<crate::types::netrom::Alias>,
    pub state: String,
}

fn station_id(id: &str) -> Result<crate::types::station::Id, Error> {
    crate::types::station::Id::parse(id).map_err(malformed("node"))
}

fn alias(alias: &str) -> Result<Option<crate::types::netrom::Alias>, Error> {
    if alias.is_empty() {
        return Ok(None);
    }
    crate::types::netrom::Alias::parse(alias).map(Some).map_err(malformed("alias"))
}

fn alias_text(alias: Option<&crate::types::netrom::Alias>) -> String {
    alias.map(ToString::to_string).unwrap_or_default()
}

impl TryFrom<v1::KnownNode> for KnownNode {
    type Error = Error;

    fn try_from(node: v1::KnownNode) -> Result<Self, Error> {
        Ok(Self {
            id: station_id(&node.id)?,
            alias: alias(&node.alias)?,
            version: node.version,
            local: node.local,
        })
    }
}

impl From<&KnownNode> for v1::KnownNode {
    fn from(node: &KnownNode) -> Self {
        Self {
            id: node.id.to_string(),
            alias: alias_text(node.alias.as_ref()),
            version: node.version.clone(),
            local: node.local,
        }
    }
}

impl TryFrom<v1::ChatLink> for ChatLink {
    type Error = Error;

    fn try_from(link: v1::ChatLink) -> Result<Self, Error> {
        Ok(Self { id: station_id(&link.id)?, alias: alias(&link.alias)?, state: link.state })
    }
}

impl From<&ChatLink> for v1::ChatLink {
    fn from(link: &ChatLink) -> Self {
        Self {
            id: link.id.to_string(),
            alias: alias_text(link.alias.as_ref()),
            state: link.state.clone(),
        }
    }
}

#[derive(Clone)]
pub struct Conferences {
    client: v1::conferences_client::ConferencesClient<Channel>,
}

impl Conferences {
    pub(super) fn new(channel: Channel) -> Self {
        Self { client: v1::conferences_client::ConferencesClient::new(channel) }
    }

    pub async fn subscribe(
        &mut self,
        conference: Conference,
        me: &str,
    ) -> Result<Subscription, Error> {
        let endpoint = self.client.endpoint(v1::EndpointRequest {}).await?.into_inner().address;
        Subscription::open(&endpoint, conference, me)
    }

    pub async fn join(
        &mut self,
        topic: &Topic,
        attributes: &Attributes,
    ) -> Result<(Seat, Vec<Member>), Error> {
        let request =
            v1::JoinRequest { topic: Some(topic.into()), attributes: Some(attributes.into()) };
        let joined = self.client.join(request).await?.into_inner();
        Ok((Seat(joined.seat), members_of(joined.members)?))
    }

    pub async fn leave(&mut self, topic: &Topic) -> Result<(), Error> {
        self.client.leave(v1::LeaveRequest { topic: Some(topic.into()) }).await?;
        Ok(())
    }

    pub async fn say(
        &mut self,
        topic: &Topic,
        kind: Kind,
        text: &str,
        to: Option<&str>,
    ) -> Result<(), Error> {
        let request = v1::SayRequest {
            topic: Some(topic.into()),
            kind: v1::Kind::from(kind).into(),
            text: text.to_owned(),
            to: to.map(str::to_owned),
        };
        self.client.say(request).await?;
        Ok(())
    }

    pub async fn update(&mut self, topic: &Topic, attributes: &Attributes) -> Result<(), Error> {
        let request =
            v1::UpdateRequest { topic: Some(topic.into()), attributes: Some(attributes.into()) };
        self.client.update(request).await?;
        Ok(())
    }

    pub async fn rename(&mut self, name: &str) -> Result<(), Error> {
        self.client.rename(v1::RenameRequest { name: name.to_owned() }).await?;
        Ok(())
    }

    pub async fn invite(&mut self, to: &str, topic: &Topic) -> Result<(), Error> {
        let request = v1::InviteRequest { to: to.to_owned(), topic: Some(topic.into()) };
        self.client.invite(request).await?;
        Ok(())
    }

    pub async fn set_topic(&mut self, topic: &Topic, text: &str) -> Result<(), Error> {
        let request = v1::SetTopicRequest { topic: Some(topic.into()), text: text.to_owned() };
        self.client.set_topic(request).await?;
        Ok(())
    }

    pub async fn members(&mut self, topic: &Topic) -> Result<Vec<Member>, Error> {
        let request = v1::MembersRequest { topic: Some(topic.into()) };
        let joined = self.client.members(request).await?.into_inner();
        Ok(joined_of(joined)?.1)
    }

    pub async fn history(&mut self, topic: &Topic) -> Result<Vec<Down>, Error> {
        let request = v1::HistoryRequest { topic: Some(topic.into()) };
        let reply = self.client.history(request).await?.into_inner();
        reply.said.into_iter().map(Down::try_from).collect()
    }

    pub async fn topics(
        &mut self,
        conference: Conference,
    ) -> Result<Vec<(Topic, Vec<Member>)>, Error> {
        let request = v1::TopicsRequest { conference: v1::Conference::from(conference).into() };
        let list = self.client.topics(request).await?.into_inner();
        list.topics.into_iter().map(joined_of).collect()
    }

    pub async fn nodes(&mut self) -> Result<Vec<KnownNode>, Error> {
        let list = self.client.nodes(v1::NodesRequest {}).await?.into_inner();
        list.nodes.into_iter().map(KnownNode::try_from).collect()
    }

    pub async fn links(&mut self) -> Result<Vec<ChatLink>, Error> {
        let list = self.client.links(v1::LinksRequest {}).await?.into_inner();
        list.links.into_iter().map(ChatLink::try_from).collect()
    }

    pub async fn relink(&mut self) -> Result<(), Error> {
        self.client.relink(v1::RelinkRequest {}).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_said_line_crosses_the_wire_unchanged() {
        let member = Member {
            callsign: "KZ2X".into(),
            node: Node::Seat(Seat(7)),
            attributes: Attributes { name: "Dan".into(), ..Attributes::default() },
        };
        let down = Down {
            at: Timestamp::constant(1_760_000_000, 0),
            origin: Node::Here,
            sequence: 3,
            event: Event::Said {
                topic: Topic::Chat(Room::new("General")),
                from: member,
                kind: Kind::Line,
                text: "hello".into(),
                to: None,
            },
        };
        assert_eq!(Down::try_from(v1::Down::from(&down)).unwrap(), down);
    }

    #[test]
    fn a_seat_is_no_origin() {
        let member =
            Member { callsign: "KZ2X".into(), node: Node::Here, attributes: Attributes::default() };
        let down = Down {
            at: Timestamp::constant(1_760_000_000, 0),
            origin: Node::Seat(Seat(7)),
            sequence: 3,
            event: Event::Arrived { topic: Topic::Chat(Room::new("General")), member },
        };
        let refused = Down::try_from(v1::Down::from(&down)).unwrap_err();
        assert!(matches!(refused, Error::Malformed("origin")));
    }
}
