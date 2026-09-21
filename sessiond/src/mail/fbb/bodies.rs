// SPDX-License-Identifier: MIT

use bytes::Bytes;
use jiff::Timestamp;

use crate::mail::fbb::b2;
use crate::mail::fbb::lzhuf::{self, Framing};
use crate::mail::fbb::proposal::{self, Proposal};
use crate::mail::{Attachment, Delivery};

const LIMIT: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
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
                let header = b2::B2Header {
                    mid: proposal.bid.clone(),
                    date: b2_date(created),
                    msg_type: proposal.msg_type,
                    from: proposal.from.clone(),
                    to: proposal.to.clone(),
                    subject: title.to_owned(),
                    mbo: String::new(),
                    body_size: body.len(),
                    files: Vec::new(),
                };
                let em = b2::encode_b2_message(&header, body, &[]);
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
                let (header, body, files) = b2::parse_b2_message(&em)?;
                Ok(Delivery {
                    msg_type: header.msg_type,
                    from: header.from,
                    to: header.to,
                    at_bbs: String::new(),
                    bid: header.mid,
                    subject: header.subject,
                    body: Bytes::from(body),
                    attachments: header
                        .files
                        .into_iter()
                        .zip(files)
                        .map(|(file, data)| Attachment::octet_stream(file.name, data))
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
    at.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y/%m/%d %H:%M").to_string()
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
