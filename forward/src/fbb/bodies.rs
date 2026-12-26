// SPDX-License-Identifier: ISC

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

const LIMIT: usize = 10 * 1024 * 1024;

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
        title: &str,
        body: &[u8],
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
                    to,
                    subject: title.to_owned(),
                    mbo: String::new(),
                    body: body.to_vec(),
                    files: Vec::new(),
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
        title: String,
        raw: &[u8],
    ) -> Result<Delivery, lzhuf::Error> {
        match proposal {
            Proposal::Encapsulated { bid, .. } => {
                let container = lzhuf::decompress(raw, Framing::B1, LIMIT)?;
                let em = match b2::Em::parse(&container) {
                    Ok(em) => em,
                    Err(e) => return Ok(unreadable(bid, &e, &container)),
                };
                Ok(Delivery {
                    msg_type: em.msg_type,
                    from: em.from,
                    dst: em.to,
                    bid: em.mid,
                    subject: em.subject,
                    body: Bytes::from(em.body),
                    attachments: em
                        .files
                        .into_iter()
                        .map(|file| Attachment::octet_stream(file.name, file.data))
                        .collect(),
                })
            }
            Proposal::Message(proposal) => {
                let body = lzhuf::decompress(raw, self.framing(), LIMIT)?;
                Ok(proposal.header.delivery(title, Bytes::from(body)))
            }
        }
    }
}

fn unreadable(bid: &message::Bid, why: &b2::Error, container: &[u8]) -> Delivery {
    let mut body = format!("The B2 message {bid} cannot be read: {why}\r\n\r\n").into_bytes();
    body.extend_from_slice(container);
    Delivery {
        msg_type: message::Type::Personal,
        from: "SYSTEM".into(),
        dst: message::Destination::Station { to: "SYSOP".into(), at: None },
        bid: Some(bid.clone()),
        subject: format!("Unreadable message {bid}"),
        body: Bytes::from(body),
        attachments: Vec::new(),
    }
}
