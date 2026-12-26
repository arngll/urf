// SPDX-License-Identifier: ISC

use messagesd_client::Refusal;
use messagesd_client::delivery::Accepted;
use urf::station;
use urf_config::{FilterResult, MailConfig, MailFilterConfig};
use urf_mail::message;
use urf_mail::{Attachment, Delivery};

use crate::filters::{self, what_to_do};
use crate::store::{self, message::Handle};
use crate::sysop::{Address, Hold};

#[cfg(test)]
mod tests;

pub(crate) type Rejection = messagesd_client::forward::Rejection<store::Error>;

impl From<store::Error> for Rejection {
    fn from(error: store::Error) -> Self {
        match error {
            store::Error::Refused(Refusal::DuplicateBid(bid)) => Self::DuplicateBid(bid),
            other => Self::Store(other),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub filters: MailFilterConfig,
    pub sysop: Address,
}

impl Rules {
    pub fn of(mail: &MailConfig, local: &station::Id) -> Self {
        Self { filters: mail.filters.clone(), sysop: Address::of(mail, local) }
    }

    pub fn accept(
        &self,
        store: &Handle,
        delivery: &Delivery,
        also: Option<Hold>,
        now: jiff::Timestamp,
    ) -> Result<Accepted, Rejection> {
        if !message::is_addressable(&delivery.dst) {
            log::info!(
                "Message from {} refused: {} names no addressee's area",
                delivery.from,
                delivery.dst
            );
            return Err(Rejection::Filtered);
        }
        let text = String::from_utf8_lossy(&delivery.body);
        let hold = match self.filtered(delivery, &text) {
            FilterResult::Reject => {
                log::info!("Message from {} to {} rejected by filter", delivery.from, delivery.dst);
                return Err(Rejection::Filtered);
            }
            FilterResult::Hold => Some(Hold::Filter),
            FilterResult::Accept => also,
        };
        let Delivery { msg_type, from, dst, bid, subject, attachments, .. } = delivery;
        let header = message::New {
            msg_type: *msg_type,
            from: from.clone(),
            dst: dst.clone(),
            bid: bid.clone(),
            subject: subject.clone(),
            created: now,
            attachments: attachments.iter().map(Attachment::descriptor).collect(),
            held: hold.is_some(),
        };
        let data: Vec<Vec<u8>> = attachments.iter().map(|a| a.data.to_vec()).collect();
        let id = store.create_message_with_attachments(header, &delivery.body, &data)?;
        let Some(why) = hold else { return Ok(Accepted::Stored(id)) };
        log::info!("Message from {from} to {dst} held: {why}");
        if let Err(e) = self.report_held(store, id, why, now) {
            log::error!("Message {id} is held, but the notice to the sysop was not stored: {e}");
        }
        Ok(Accepted::Held(id))
    }

    fn report_held(
        &self,
        store: &Handle,
        id: message::Id,
        why: Hold,
        now: jiff::Timestamp,
    ) -> Result<(), store::Error> {
        let held = store.get_header(id)?.ok_or(Refusal::NotFound(id))?;
        let places = store.places(id)?;
        let name = places.first().ok_or(Refusal::NotFound(id))?;
        let (notice, said) = self.sysop.held(name, &held, why, now);
        store.create_message(notice, &said)?;
        Ok(())
    }

    fn filtered(&self, delivery: &Delivery, text: &str) -> FilterResult {
        let columns = delivery.dst.columns();
        what_to_do(
            &self.filters,
            &filters::Message {
                kind: delivery.msg_type,
                from: &delivery.from.to_string(),
                to: &columns.to,
                at: &columns.at,
                bid: delivery.bid.as_ref(),
                subject: &delivery.subject,
                body: text,
                length: delivery.body.len(),
            },
        )
    }
}
