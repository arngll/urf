// SPDX-License-Identifier: ISC

use bytes::Bytes;
use futures_util::stream::BoxStream;
use futures_util::{FutureExt as _, StreamExt as _};
use station_api::v1;
use tonic::{Status, Streaming};

use urf::circuit::{Circuit, Reader, Received, Sender, Terminal};
use urf::dial::Address;
use urf::packet::wire::Malformed;
use urf::station;
use urf::transport::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Party {
    Operator(station::Callsign),
    Caller { id: station::Id, protocol: Protocol, local_echo: bool },
}

impl From<Party> for v1::Party {
    fn from(party: Party) -> Self {
        let party = match party {
            Party::Operator(callsign) => {
                v1::party::Party::Operator(v1::Operator { callsign: callsign.to_string() })
            }
            Party::Caller { id, protocol, local_echo } => v1::party::Party::Caller(v1::Caller {
                id: id.to_string(),
                protocol: protocol.env_word().to_owned(),
                local_echo,
            }),
        };
        Self { party: Some(party) }
    }
}

impl TryFrom<v1::Party> for Party {
    type Error = Malformed;

    fn try_from(party: v1::Party) -> Result<Self, Malformed> {
        match party.party.ok_or_else(|| Malformed::absent("party"))? {
            v1::party::Party::Operator(v1::Operator { callsign }) => {
                station::Callsign::new(&callsign)
                    .map(Self::Operator)
                    .map_err(|e| Malformed::new("callsign", e))
            }
            v1::party::Party::Caller(v1::Caller { id, protocol, local_echo }) => Ok(Self::Caller {
                id: station::Id::parse(&id).map_err(|e| Malformed::new("id", e))?,
                protocol: protocol.parse().map_err(|e| Malformed::new("protocol", e))?,
                local_echo,
            }),
        }
    }
}

pub struct Attached {
    shown: Streaming<v1::AttachReply>,
    sender: Sender,
}

fn saying(party: Party, reader: Box<dyn Reader>) -> BoxStream<'static, v1::AttachRequest> {
    let party = v1::attach_request::Said::Party(party.into());
    futures_util::stream::iter([party])
        .chain(futures_util::stream::unfold(reader, typed))
        .map(|said| v1::AttachRequest { said: Some(said) })
        .boxed()
}

pub async fn attach(address: &Address, party: Party, circuit: Circuit) -> Result<Attached, Status> {
    let (sender, reader) = circuit.split();
    let mut client = v1::tty_link_client::TtyLinkClient::new(urf::dial::dial_lazy(address));
    let shown = client.attach(saying(party, reader)).boxed().await?.into_inner();
    Ok(Attached { shown, sender })
}

async fn typed(mut reader: Box<dyn Reader>) -> Option<(v1::attach_request::Said, Box<dyn Reader>)> {
    loop {
        let said = match reader.recv().await {
            Received::Data(data) => v1::attach_request::Said::Data(data.into()),
            Received::Terminal(Terminal::LocalEcho(local)) => {
                v1::attach_request::Said::LocalEcho(local)
            }
            Received::Terminal(_) | Received::Reset(_) | Received::Lost(_) => continue,
            Received::Closed(_) => return None,
        };
        return Some((said, reader));
    }
}

impl Attached {
    pub async fn carry(self) {
        let Self { mut shown, sender } = self;
        let showing = async {
            while let Ok(Some(v1::AttachReply { data })) = shown.message().await {
                let _ = sender.send(Bytes::from(data)).await;
            }
        };
        sender.unless_given_up(showing).await;
        sender.disconnect();
    }
}

#[cfg(test)]
mod tests;
