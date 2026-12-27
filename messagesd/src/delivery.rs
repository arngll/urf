// SPDX-License-Identifier: ISC

use bstr::ByteSlice;
use messagesd_client::Refusal;
use messagesd_client::delivery::Accepted;
use urf::station;
use urf_config::{FilterResult, MailConfig, MailFilterConfig};
use urf_mail::message;
use urf_mail::{Caller, Delivery};

use crate::filters;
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

#[derive(Debug, Clone)]
pub struct Rules {
    pub filters: MailFilterConfig,
    pub sysop: Address,
}

impl Rules {
    pub fn of(mail: &MailConfig, local: &station::Id) -> Self {
        Self { filters: mail.filters.clone(), sysop: Address::of(mail, local) }
    }

    pub fn what_to_do(
        &self,
        message: &filters::Message<'_>,
        dst: &message::Destination,
    ) -> FilterResult {
        let from = message.from;
        if !message::is_deliverable(from, dst) {
            log::info!(
                "Message from {:?} to {:?} refused: a sender or an addressee has a name that \
                 no area can have",
                from.to_bstring(),
                dst.to_bstring()
            );
            return FilterResult::Reject;
        }
        let said = filters::what_to_do(&self.filters, message);
        if said == FilterResult::Reject {
            log::info!(
                "Message from {:?} to {:?} rejected by filter",
                from.to_bstring(),
                dst.to_bstring()
            );
        }
        said
    }

    pub fn accept(
        &self,
        store: &Handle,
        caller: Caller,
        delivery: &Delivery,
        also: Option<Hold>,
        now: jiff::Timestamp,
    ) -> Result<Accepted, Rejection> {
        let columns = delivery.dst.columns();
        let message = filters::Message {
            kind: delivery.msg_type,
            from: &delivery.from,
            to: columns.to.as_bstr(),
            at: columns.at.as_bstr(),
            bid: delivery.bid.as_ref(),
            subject: delivery.subject.as_bstr(),
            body: delivery.body.as_bstr(),
            length: delivery.body.len(),
        };
        let hold = match self.what_to_do(&message, &delivery.dst) {
            FilterResult::Reject => return Err(Rejection::Filtered),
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
            attachments: attachments.clone(),
            held: hold.is_some(),
        };
        let id = store.create_message_from(caller, header, &delivery.body)?;
        let Some(why) = hold else { return Ok(Accepted::Stored(id)) };
        log::info!("Message from {:?} to {:?} held: {why}", from.to_bstring(), dst.to_bstring());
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
}
