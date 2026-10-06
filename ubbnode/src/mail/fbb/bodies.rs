// SPDX-License-Identifier: ISC

use bytes::Bytes;
use jiff::Timestamp;

use crate::mail::Attachment;
use crate::mail::Delivery;
use crate::mail::fbb::b2;
use crate::mail::fbb::lzhuf;
use crate::mail::fbb::lzhuf::Framing;
use crate::mail::fbb::proposal;
use crate::mail::fbb::proposal::Proposal;

const LIMIT: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error("{0}")]
    Lzhuf(#[from] lzhuf::Error),
    #[error("B2 message: {0}")]
    B2(#[from] b2::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bodies {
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
                let to = proposal.dst();
                let proposal::Message { msg_type, from, bid, .. } = proposal;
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

    pub(crate) fn unpack(
        self,
        proposal: &Proposal,
        title: String,
        raw: &[u8],
    ) -> Result<Delivery, Error> {
        match proposal {
            Proposal::Encapsulated { .. } => {
                let em = lzhuf::decompress(raw, Framing::B1, LIMIT)?;
                let em = b2::Em::parse(&em)?;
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
                Ok(Delivery {
                    msg_type: proposal.msg_type,
                    from: proposal.from.clone(),
                    dst: proposal.dst(),
                    bid: Some(proposal.bid.clone()),
                    subject: title,
                    body: Bytes::from(body),
                    attachments: Vec::new(),
                })
            }
        }
    }
}
