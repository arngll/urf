// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;
use tokio::sync::mpsc;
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Node {
    Here,
    Remote(String),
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
pub enum Up {
    Join { topic: Topic, attributes: Attributes },
    Leave { topic: Topic },
    Say { topic: Topic, kind: Kind, text: String, to: Option<String> },
    Update { topic: Topic, attributes: Attributes },
    Rename { name: String },
    Invite { to: String, topic: Topic },
    SetTopic { topic: Topic, text: String },
    Members { topic: Topic },
    History { topic: Topic },
    Topics { conference: Conference },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Joined { topic: Topic, members: Vec<Member> },
    Arrived { topic: Topic, member: Member },
    Departed { topic: Topic, member: Member },
    Said { topic: Topic, from: Member, kind: Kind, text: String, to: Option<String> },
    Changed { topic: Topic, member: Member },
    Invited { topic: Topic, from: Member, to: String },
    TopicSet { topic: Topic, by: Member, text: String },
    Topics { conference: Conference, topics: Vec<(Topic, Vec<Member>)> },
}

impl Event {
    pub fn topic(&self) -> Option<&Topic> {
        Some(match self {
            Self::Joined { topic, .. }
            | Self::Arrived { topic, .. }
            | Self::Departed { topic, .. }
            | Self::Said { topic, .. }
            | Self::Changed { topic, .. }
            | Self::Invited { topic, .. }
            | Self::TopicSet { topic, .. } => topic,
            Self::Topics { .. } => return None,
        })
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
            v1::node::Node::Remote(remote) => Ok(Self::Remote(remote)),
        }
    }
}

impl From<&Node> for v1::Node {
    fn from(node: &Node) -> Self {
        let node = match node {
            Node::Here => v1::node::Node::Here(v1::Here {}),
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

impl TryFrom<v1::Up> for Up {
    type Error = Error;

    fn try_from(up: v1::Up) -> Result<Self, Error> {
        use v1::up::Message as M;
        Ok(match up.message.ok_or(Error::Malformed("message"))? {
            M::Join(join) => Self::Join {
                topic: topic(join.topic)?,
                attributes: join.attributes.unwrap_or_default().into(),
            },
            M::Leave(leave) => Self::Leave { topic: topic(leave.topic)? },
            M::Say(say) => Self::Say {
                kind: say.kind().try_into()?,
                topic: topic(say.topic)?,
                text: say.text,
                to: say.to,
            },
            M::Update(update) => Self::Update {
                topic: topic(update.topic)?,
                attributes: update.attributes.unwrap_or_default().into(),
            },
            M::Rename(rename) => Self::Rename { name: rename.name },
            M::Invite(invite) => Self::Invite { to: invite.to, topic: topic(invite.topic)? },
            M::SetTopic(set) => Self::SetTopic { topic: topic(set.topic)?, text: set.text },
            M::Members(members) => Self::Members { topic: topic(members.topic)? },
            M::History(history) => Self::History { topic: topic(history.topic)? },
            M::Topics(topics) => Self::Topics { conference: topics.conference().try_into()? },
        })
    }
}

impl From<&Up> for v1::Up {
    fn from(up: &Up) -> Self {
        use v1::up::Message as M;
        let message = match up {
            Up::Join { topic, attributes } => {
                M::Join(v1::Join { topic: Some(topic.into()), attributes: Some(attributes.into()) })
            }
            Up::Leave { topic } => M::Leave(v1::Leave { topic: Some(topic.into()) }),
            Up::Say { topic, kind, text, to } => M::Say(v1::Say {
                topic: Some(topic.into()),
                kind: v1::Kind::from(*kind).into(),
                text: text.clone(),
                to: to.clone(),
            }),
            Up::Update { topic, attributes } => M::Update(v1::Update {
                topic: Some(topic.into()),
                attributes: Some(attributes.into()),
            }),
            Up::Rename { name } => M::Rename(v1::Rename { name: name.clone() }),
            Up::Invite { to, topic } => {
                M::Invite(v1::Invite { to: to.clone(), topic: Some(topic.into()) })
            }
            Up::SetTopic { topic, text } => {
                M::SetTopic(v1::SetTopic { topic: Some(topic.into()), text: text.clone() })
            }
            Up::Members { topic } => M::Members(v1::Members { topic: Some(topic.into()) }),
            Up::History { topic } => M::History(v1::History { topic: Some(topic.into()) }),
            Up::Topics { conference } => {
                M::Topics(v1::Topics { conference: v1::Conference::from(*conference).into() })
            }
        };
        Self { message: Some(message) }
    }
}

impl TryFrom<v1::Down> for Down {
    type Error = Error;

    fn try_from(down: v1::Down) -> Result<Self, Error> {
        use v1::down::Message as M;
        let at = down.at.ok_or(Error::Malformed("time"))?;
        let at = Timestamp::new(at.seconds, at.nanos).map_err(malformed("time"))?;
        let event = match down.message.ok_or(Error::Malformed("message"))? {
            M::Joined(joined) => {
                let (topic, members) = joined_of(joined)?;
                Event::Joined { topic, members }
            }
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
            M::TopicList(list) => Event::Topics {
                conference: list.conference().try_into()?,
                topics: list.topics.into_iter().map(joined_of).collect::<Result<_, _>>()?,
            },
        };
        Ok(Self {
            at,
            origin: down.origin.ok_or(Error::Malformed("origin"))?.try_into()?,
            sequence: down.sequence,
            event,
        })
    }
}

fn joined_of(joined: v1::Joined) -> Result<(Topic, Vec<Member>), Error> {
    let members = joined.members.into_iter().map(Member::try_from).collect::<Result<_, _>>()?;
    Ok((topic(joined.topic)?, members))
}

fn joined(topic: &Topic, members: &[Member]) -> v1::Joined {
    v1::Joined { topic: Some(topic.into()), members: members.iter().map(Into::into).collect() }
}

impl From<&Down> for v1::Down {
    fn from(down: &Down) -> Self {
        use v1::down::Message as M;
        let topic = down.event.topic().map(Into::into);
        let message = match &down.event {
            Event::Joined { topic, members } => M::Joined(joined(topic, members)),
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
            Event::Topics { conference, topics } => M::TopicList(v1::TopicList {
                conference: v1::Conference::from(*conference).into(),
                topics: topics.iter().map(|(topic, members)| joined(topic, members)).collect(),
            }),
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

const SAYING: usize = 16;

pub struct Speaker {
    up: mpsc::Sender<v1::Up>,
}

impl Speaker {
    pub async fn send(&self, up: &Up) -> Result<(), Error> {
        self.up.send(up.into()).await.map_err(|_| Error::Malformed("bus stream"))
    }
}

pub struct Listener {
    down: tonic::Streaming<v1::Down>,
}

impl Listener {
    pub async fn next(&mut self) -> Result<Option<Down>, Error> {
        match self.down.message().await? {
            Some(down) => Ok(Some(down.try_into()?)),
            None => Ok(None),
        }
    }
}

#[derive(Clone)]
pub struct Bus {
    client: v1::bus_client::BusClient<Channel>,
}

impl Bus {
    pub(super) fn new(channel: Channel) -> Self {
        Self { client: v1::bus_client::BusClient::new(channel) }
    }

    pub async fn attach(&mut self) -> Result<(Speaker, Listener), Error> {
        let (up, said) = mpsc::channel(SAYING);
        let stream = tokio_stream::wrappers::ReceiverStream::new(said);
        let down = self.client.attach(stream).await?.into_inner();
        Ok((Speaker { up }, Listener { down }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_topics_request_and_its_listing_cross_the_wire_unchanged() {
        let up = Up::Topics { conference: Conference::Chat };
        assert_eq!(Up::try_from(v1::Up::from(&up)).unwrap(), up);
        let member = Member {
            callsign: "KZ2X".into(),
            node: Node::Here,
            attributes: Attributes { name: "Dan".into(), ..Attributes::default() },
        };
        let down = Down {
            at: Timestamp::constant(1_760_000_000, 0),
            origin: Node::Here,
            sequence: 0,
            event: Event::Topics {
                conference: Conference::Chat,
                topics: vec![(Topic::Chat(Room::new("General")), vec![member])],
            },
        };
        assert_eq!(Down::try_from(v1::Down::from(&down)).unwrap(), down);
    }
}
