// SPDX-License-Identifier: ISC

use bytes::Bytes;

use crate::mail::filters::Filter as _;
use crate::types::message;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub content_type: String,
    pub data: Bytes,
}

impl Attachment {
    pub fn new(name: String, content_type: String, data: impl Into<Bytes>) -> Self {
        Self { name, content_type, data: data.into() }
    }

    pub fn octet_stream(name: String, data: impl Into<Bytes>) -> Self {
        Self::new(name, "application/octet-stream".to_owned(), data)
    }

    pub fn descriptor(&self) -> message::Attachment {
        message::Attachment {
            name: self.name.clone(),
            content_type: self.content_type.clone(),
            size: self.data.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub msg_type: message::Type,
    pub from: message::Originator,
    pub dst: message::Destination,
    pub bid: Option<message::Bid>,
    pub subject: String,
    pub body: Bytes,
    pub attachments: Vec<Attachment>,
}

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
    pub store: &'a crate::store::message::Handle,
    pub filters: &'a crate::config::MailFilterConfig,
    pub sysop: &'a crate::mail::sysop::Address,
}

impl Delivery {
    pub fn accept(
        self,
        taking: &Taking<'_>,
        also: Option<crate::mail::sysop::Hold>,
        now: jiff::Timestamp,
    ) -> Result<Accepted, crate::mail::forward::Rejection> {
        use crate::config::FilterResult;
        use crate::mail::sysop::Hold;
        let Self { msg_type, from, dst, bid, subject, body, attachments } = self;
        let columns = dst.columns();
        let text = String::from_utf8_lossy(&body);
        let filtered = taking.filters.what_to_do(&crate::mail::filters::Message {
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
                return Err(crate::mail::forward::Rejection::Filtered);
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
            taking.store.create_message(header.clone(), &text)?
        } else {
            let data: Vec<Vec<u8>> = attachments.iter().map(|a| a.data.to_vec()).collect();
            taking.store.create_message_with_attachments(header.clone(), &text, &data)?
        };
        let Some(why) = hold else { return Ok(Accepted::Stored(id)) };
        log::info!("Message from {} to {} held: {why}", header.from, header.dst);
        let (notice, said) = taking.sysop.held(id, &header, why, now);
        taking.store.create_message(notice, &said)?;
        Ok(Accepted::Held(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MailFilterConfig;
    use crate::mail::forward::Rejection;
    use crate::mail::sysop;

    fn store() -> crate::store::message::Handle {
        crate::store::message::Handle::open(
            std::path::Path::new(":memory:"),
            &crate::test_util::test_call(),
        )
        .unwrap()
    }

    fn note(body: &'static [u8]) -> Delivery {
        Delivery {
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            dst: crate::test_util::station("VK2DOT", ""),
            bid: message::Bid::new("12_N7LEM"),
            subject: "Offer".into(),
            body: Bytes::from_static(body),
            attachments: Vec::new(),
        }
    }

    const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

    #[test]
    fn a_message_the_filters_refuse_is_not_stored() {
        let (store, filters) =
            (store(), MailFilterConfig { rej_to: vec!["VK2DOT".into()], ..Default::default() });
        let taking = Taking { store: &store, filters: &filters, sysop: &sysop::Address::Mailbox };
        assert!(matches!(note(b"hi").accept(&taking, None, NOW), Err(Rejection::Filtered)));
        assert_eq!(store.get_header(message::Id(1)).unwrap(), None);
    }

    #[test]
    fn a_message_is_stored_as_text_however_its_bytes_read() {
        let (store, filters) = (store(), MailFilterConfig::default());
        let taking = Taking { store: &store, filters: &filters, sysop: &sysop::Address::Mailbox };
        assert_eq!(
            note(b"caf\xe9").accept(&taking, None, NOW).unwrap(),
            Accepted::Stored(message::Id(1))
        );
        assert_eq!(store.read_body(message::Id(1)).unwrap(), "caf\u{fffd}");
    }

    #[test]
    fn a_hold_the_filters_or_the_caller_name_holds_it_and_tells_the_sysop_why() {
        let words = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
        for (filters, also, body, why) in [
            (&words, Some(sysop::Hold::Looping), &b"spam"[..], "a hold filter matched"),
            (
                &MailFilterConfig::default(),
                Some(sysop::Hold::Looping),
                &b"hi"[..],
                "it may be looping",
            ),
        ] {
            let store = store();
            let taking = Taking { store: &store, filters, sysop: &sysop::Address::Mailbox };
            let body = Bytes::copy_from_slice(body);
            let held = Delivery { body, ..note(b"") }.accept(&taking, also, NOW).unwrap();
            assert_eq!(held, Accepted::Held(message::Id(1)));
            assert!(store.get_header(message::Id(1)).unwrap().unwrap().held);
            assert_eq!(
                store.read_body(message::Id(2)).unwrap(),
                format!("Held message 1: {why}\nFrom N7LEM to VK2DOT: Offer\n")
            );
        }
    }
}
