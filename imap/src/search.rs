// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use imap_next::imap_types::core::{AString, Charset};
use imap_next::imap_types::datetime::NaiveDate;
use imap_next::imap_types::search::SearchKey;
use imap_next::imap_types::sequence::SequenceSet;

use super::server::sequence_set_to_ranges;
use super::session::MailboxMessage;
use internet_utils::rfc822;

pub(super) fn knows(charset: &Charset<'_>) -> bool {
    let name: &str = match charset {
        Charset::Atom(atom) => atom.as_ref(),
        Charset::Quoted(quoted) => quoted.as_ref(),
    };
    ["US-ASCII", "UTF-8"].iter().any(|known| known.eq_ignore_ascii_case(name))
}

pub(super) fn needs_body(key: &SearchKey<'_>) -> bool {
    match key {
        SearchKey::And(keys) => keys.as_ref().iter().any(needs_body),
        SearchKey::Or(one, other) => needs_body(one) || needs_body(other),
        SearchKey::Not(key) => needs_body(key),
        SearchKey::Body(_) | SearchKey::Text(_) | SearchKey::Larger(_) | SearchKey::Smaller(_) => {
            true
        }
        _ => false,
    }
}

pub(super) struct Candidate<'a> {
    pub seq: NonZeroU32,
    pub last_seq: u32,
    pub last_uid: u32,
    pub message: &'a MailboxMessage,
    pub body: &'a [u8],
    pub home: &'a rfc822::Station,
}

impl Candidate<'_> {
    pub(super) fn matches(&self, key: &SearchKey<'_>) -> bool {
        match key {
            SearchKey::All => true,
            SearchKey::And(keys) => keys.as_ref().iter().all(|key| self.matches(key)),
            SearchKey::Or(one, other) => self.matches(one) || self.matches(other),
            SearchKey::Not(key) => !self.matches(key),
            SearchKey::SequenceSet(set) => holds(set, self.last_seq, self.seq),
            SearchKey::Uid(set) => holds(set, self.last_uid, self.message.uid),
            _ => self
                .flagged(key)
                .or_else(|| self.dated(key))
                .or_else(|| self.sized(key))
                .or_else(|| self.written(key))
                .unwrap_or(false),
        }
    }

    fn flagged(&self, key: &SearchKey<'_>) -> Option<bool> {
        match key {
            SearchKey::Seen => Some(self.message.header.read()),
            SearchKey::Unseen => Some(!self.message.header.read()),
            SearchKey::Deleted => Some(self.message.deleted),
            SearchKey::Undeleted => Some(!self.message.deleted),
            SearchKey::Answered
            | SearchKey::Draft
            | SearchKey::Flagged
            | SearchKey::Keyword(_)
            | SearchKey::New
            | SearchKey::Recent => Some(false),
            SearchKey::Unanswered
            | SearchKey::Undraft
            | SearchKey::Unflagged
            | SearchKey::Unkeyword(_)
            | SearchKey::Old => Some(true),
            _ => None,
        }
    }

    fn dated(&self, key: &SearchKey<'_>) -> Option<bool> {
        let created = self.message.header.created.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        match key {
            SearchKey::Before(day) | SearchKey::SentBefore(day) => Some(created < date(day)?),
            SearchKey::On(day) | SearchKey::SentOn(day) => Some(created == date(day)?),
            SearchKey::Since(day) | SearchKey::SentSince(day) => Some(created >= date(day)?),
            _ => None,
        }
    }

    fn sized(&self, key: &SearchKey<'_>) -> Option<bool> {
        let (SearchKey::Larger(limit) | SearchKey::Smaller(limit)) = key else { return None };
        let size = rfc822::size(&self.message.header, self.body, self.home);
        let limit = usize::try_from(*limit).unwrap_or(usize::MAX);
        Some(if matches!(key, SearchKey::Larger(_)) { size > limit } else { size < limit })
    }

    fn written(&self, key: &SearchKey<'_>) -> Option<bool> {
        match key {
            SearchKey::Bcc(text) => Some(self.field_contains("Bcc", text)),
            SearchKey::Cc(text) => Some(self.field_contains("Cc", text)),
            SearchKey::From(text) => Some(self.field_contains("From", text)),
            SearchKey::Subject(text) => Some(self.field_contains("Subject", text)),
            SearchKey::To(text) => Some(self.field_contains("To", text)),
            SearchKey::Header(name, text) => {
                Some(self.field_contains(&String::from_utf8_lossy(name.as_ref()), text))
            }
            SearchKey::Body(text) => {
                Some(contains(&rfc822::decoded(self.body, &self.home.charset), text))
            }
            SearchKey::Text(text) => Some(self.text_contains(text)),
            _ => None,
        }
    }

    fn field_contains(&self, name: &str, text: &AString<'_>) -> bool {
        self.field(name).is_some_and(|value| contains(&value, text))
    }

    fn field(&self, name: &str) -> Option<String> {
        let header = &self.message.header;
        match name.to_ascii_lowercase().as_str() {
            "from" => Some(rfc822::sender_address(&header.from, &self.home.id)),
            "to" => Some(rfc822::recipient_address(&header.dst, &self.home.id)),
            "subject" => Some(rfc822::decoded_field(&header.subject, &self.home.charset)),
            "date" => Some(rfc822::date(header.created)),
            "message-id" => Some(rfc822::message_id(header.id, &self.home.id)),
            _ => None,
        }
    }

    fn text_contains(&self, text: &AString<'_>) -> bool {
        self.field_contains("Subject", text)
            || contains(&rfc822::headers(&self.message.header, self.body, self.home), text)
            || contains(&rfc822::decoded(self.body, &self.home.charset), text)
    }
}

fn holds(set: &SequenceSet, last: u32, number: NonZeroU32) -> bool {
    sequence_set_to_ranges(set, last)
        .iter()
        .any(|&(from, to)| (from.min(to)..=from.max(to)).contains(&number.get()))
}

fn date(day: &NaiveDate) -> Option<jiff::civil::Date> {
    day.as_ref().to_string().parse().ok()
}

fn contains(text: &str, wanted: &AString<'_>) -> bool {
    str::from_utf8(wanted.as_ref())
        .is_ok_and(|wanted| text.to_lowercase().contains(&wanted.to_lowercase()))
}
