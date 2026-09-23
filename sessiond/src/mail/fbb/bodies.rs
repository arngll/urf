// SPDX-License-Identifier: MIT

use bytes::Bytes;
use jiff::Timestamp;

use crate::mail::fbb::b2;
use crate::mail::fbb::lzhuf::{self, Framing};
use crate::mail::fbb::proposal::{self, Proposal};
use crate::mail::{Attachment, Delivery};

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
                let em = b2::Em {
                    mid: proposal.bid.as_ref().map_or_else(String::new, ToString::to_string),
                    date: b2_date(created),
                    msg_type: proposal.msg_type,
                    from: proposal.from.to_string(),
                    to: proposal.to.to_string(),
                    subject: title.to_owned(),
                    mbo: String::new(),
                    body: body.to_vec(),
                    files: Vec::new(),
                }
                .encode();
                let wire = lzhuf::compress(&em, Framing::B1)?;
                let proposal = Proposal::Encapsulated {
                    bid: proposal.bid,
                    size: em.len(),
                    compressed_size: wire.len(),
                };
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
                    from: em.from.into(),
                    to: em.to.into(),
                    at_bbs: None,
                    bid: crate::types::message::Bid::new(&em.mid),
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
                    to: proposal.to.clone(),
                    at_bbs: proposal.at_bbs.clone(),
                    bid: proposal.bid.clone(),
                    subject: title,
                    body: Bytes::from(body),
                    attachments: Vec::new(),
                })
            }
        }
    }
}

fn b2_date(at: Timestamp) -> String {
    crate::types::time::utc(at, "%Y/%m/%d %H:%M")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b2_date_known_timestamp() {
        let dt = Timestamp::from_second(1_700_000_000).unwrap();
        let date = b2_date(dt);
        assert_eq!(date, "2023/11/14 22:13");
    }

    #[test]
    fn b2_date_epoch() {
        let dt = Timestamp::from_second(86400).unwrap();
        let date = b2_date(dt);
        assert_eq!(date, "1970/01/02 00:00");
    }
}
