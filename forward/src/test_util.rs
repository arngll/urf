// SPDX-License-Identifier: ISC

use urf_mail::message;
use urf_mail::message::testing::{NOW, originator, recipient};

use crate::fbb::proposal;
use crate::session::TxEntry;

pub fn tx_entry(msg_id: u32, bid: &str, to: &str, body: &[u8]) -> TxEntry {
    TxEntry {
        proposal: proposal::Message {
            format: proposal::Kind::Binary,
            header: proposal::Header {
                msg_type: message::Type::Personal,
                from: originator("N7LEM"),
                to: recipient(to),
                at_bbs: message::At::new("NOAM"),
                bid: message::Bid::new(bid).expect("a test BID is not blank"),
            },
            size: body.len(),
        },
        msg_id: message::Id(msg_id),
        body: body.to_vec(),
        created: NOW,
        subject: message::Subject::default(),
        attachments: Vec::new(),
    }
}
