// SPDX-License-Identifier: ISC

use bstr::BString;
use bytes::Bytes;
use jiff::Timestamp;

use crate::fbb::b2;
use crate::fbb::lzhuf;
use crate::fbb::lzhuf::Framing;
use crate::fbb::proposal;
use crate::fbb::proposal::Proposal;
use urf_mail::Attachment;
use urf_mail::Delivery;
use urf_mail::message;

pub(crate) const LIMIT: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bodies {
    B0,
    B1,
    B2,
}

impl Bodies {
    fn framing(self) -> Framing {
        match self {
            Self::B0 => Framing::B0,
            Self::B1 | Self::B2 => Framing::B1,
        }
    }

    pub(crate) fn pack(
        self,
        proposal: proposal::Message,
        created: Timestamp,
        title: &message::Subject,
        body: &[u8],
        attachments: Vec<Attachment>,
    ) -> Result<(Proposal, Vec<u8>), lzhuf::Error> {
        Ok(match self {
            Self::B0 | Self::B1 => {
                (Proposal::Message(proposal), lzhuf::compress(body, self.framing())?)
            }
            Self::B2 => {
                let to = proposal.header.dst();
                let proposal::Header { msg_type, from, bid, .. } = proposal.header;
                let em = b2::Em {
                    mid: Some(bid.clone()),
                    date: created,
                    msg_type,
                    from,
                    to: vec![to],
                    subject: title.clone(),
                    mbo: BString::default(),
                    body: body.to_vec(),
                    files: attachments
                        .into_iter()
                        .map(|attached| b2::File {
                            name: attached.name,
                            data: attached.data.into(),
                        })
                        .collect(),
                }
                .encode();
                let wire = lzhuf::compress(&em, Framing::B1)?;
                let proposal =
                    Proposal::Encapsulated { bid, size: em.len(), compressed_size: wire.len() };
                (proposal, wire)
            }
        })
    }

    pub fn unpack(
        self,
        proposal: &Proposal,
        title: message::Subject,
        raw: &[u8],
    ) -> Result<Vec<Delivery>, lzhuf::Error> {
        match proposal {
            Proposal::Encapsulated { bid, .. } => {
                let container = lzhuf::decompress(raw, Framing::B1, LIMIT)?;
                Ok(match b2::Em::parse(&container) {
                    Ok(em) => deliveries(em, bid),
                    Err(e) => vec![unreadable(bid, &e, &container)],
                })
            }
            Proposal::Message(proposal) => {
                let body = lzhuf::decompress(raw, self.framing(), LIMIT)?;
                Ok(vec![proposal.header.delivery(title, Bytes::from(body))])
            }
        }
    }
}

fn deliveries(em: b2::Em, proposed: &message::Bid) -> Vec<Delivery> {
    let bid = em.mid.unwrap_or_else(|| proposed.clone());
    let body = Bytes::from(em.body);
    let attachments: Vec<Attachment> =
        em.files.into_iter().map(|file| Attachment::octet_stream(file.name, file.data)).collect();
    let last = em.to.len().saturating_sub(1);
    em.to
        .into_iter()
        .enumerate()
        .map(|(index, dst)| Delivery {
            msg_type: em.msg_type,
            from: em.from.clone(),
            bid: Some(if index == last { bid.clone() } else { copy_bid(&bid, &dst) }),
            dst,
            subject: em.subject.clone(),
            body: body.clone(),
            attachments: attachments.clone(),
        })
        .collect()
}

fn copy_bid(bid: &message::Bid, dst: &message::Destination) -> message::Bid {
    let message::Columns { to, at } = dst.columns();
    message::Bid::hashed(message::Origin::Fbb, &[bid, &to, &at])
}

fn unreadable(bid: &message::Bid, why: &b2::Error, container: &[u8]) -> Delivery {
    let why = format!(" cannot be read: {why}\r\n\r\n");
    let body = [&b"The B2 message "[..], bid, why.as_bytes(), container].concat();
    Delivery {
        msg_type: message::Type::Personal,
        from: message::Originator::Station(message::Sender::system()),
        dst: message::Destination::Station { to: message::Recipient::sysop(), at: None },
        bid: Some(bid.clone()),
        subject: [&b"Unreadable message "[..], bid].concat().into(),
        body: Bytes::from(body),
        attachments: Vec::new(),
    }
}
