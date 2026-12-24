// SPDX-License-Identifier: ISC

use urf::mail::{Attachment, Delivery};
use urf::types::message;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    Stored(message::Id),
    Held(message::Id),
}

impl Accepted {
    pub fn id(self) -> message::Id {
        match self {
            Self::Stored(id) | Self::Held(id) => id,
        }
    }
}

pub struct Taking<'a> {
    pub store: &'a crate::message::Handle,
    pub filters: &'a urf::config::MailFilterConfig,
    pub sysop: &'a urf::mail::sysop::Address,
}

impl Taking<'_> {
    pub fn accept(
        &self,
        delivery: Delivery,
        also: Option<urf::mail::sysop::Hold>,
        now: jiff::Timestamp,
    ) -> Result<Accepted, urf::mail::forward::Rejection> {
        use urf::config::FilterResult;
        use urf::mail::sysop::Hold;
        let Delivery { msg_type, from, dst, bid, subject, body, attachments } = delivery;
        let columns = dst.columns();
        let text = String::from_utf8_lossy(&body);
        let filtered = self.filters.what_to_do(&urf::mail::filters::Message {
            kind: msg_type,
            from: &from.to_string(),
            to: &columns.to,
            at: &columns.at,
            bid: bid.as_ref(),
            subject: &subject,
            body: &text,
            length: body.len(),
        });
        let hold = match filtered {
            FilterResult::Reject => {
                log::info!("Message from {from} to {dst} rejected by filter");
                return Err(urf::mail::forward::Rejection::Filtered);
            }
            FilterResult::Hold => Some(Hold::Filter),
            FilterResult::Accept => also,
        };
        let header = message::New {
            msg_type,
            from,
            dst,
            bid,
            subject,
            created: now,
            attachments: attachments.iter().map(Attachment::descriptor).collect(),
            held: hold.is_some(),
        };
        let id = if attachments.is_empty() {
            self.store.create_message(header.clone(), &text)?
        } else {
            let data: Vec<Vec<u8>> = attachments.iter().map(|a| a.data.to_vec()).collect();
            self.store.create_message_with_attachments(header.clone(), &text, &data)?
        };
        let Some(why) = hold else { return Ok(Accepted::Stored(id)) };
        log::info!("Message from {} to {} held: {why}", header.from, header.dst);
        let (notice, said) = self.sysop.held(id, &header, why, now);
        self.store.create_message(notice, &said)?;
        Ok(Accepted::Held(id))
    }
}
