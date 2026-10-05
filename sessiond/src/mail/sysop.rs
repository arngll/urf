// SPDX-License-Identifier: MIT

use jiff::Timestamp;

use crate::types::{message, station};

pub(crate) const SYSTEM: &str = "SYSTEM";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Address {
    #[default]
    Mailbox,
    Operator(station::Callsign),
}

impl Address {
    pub(crate) fn from_station_config(config: &station::Config) -> Self {
        match config.mail() {
            Some(mail) if mail.sys_messages_to_sysop => {
                Self::Operator(config.station.id.operator().clone())
            }
            _ => Self::Mailbox,
        }
    }

    pub(crate) fn housekeeping(&self, said: &str, now: Timestamp) -> (message::Header, String) {
        self.notice("Housekeeping".to_owned(), said.to_owned(), now)
    }

    fn notice(&self, subject: String, body: String, now: Timestamp) -> (message::Header, String) {
        let to = match self {
            Self::Mailbox => message::Recipient::from("SYSOP"),
            Self::Operator(operator) => message::Recipient::from(operator.as_str()),
        };
        from_system(message::Destination::Station { to, at: None }, subject, body, now)
    }
}

pub(crate) fn from_system(
    dst: message::Destination,
    subject: String,
    body: String,
    now: Timestamp,
) -> (message::Header, String) {
    let header = message::Header {
        id: message::Id(0),
        msg_type: message::Type::Personal,
        from: SYSTEM.into(),
        dst,
        bid: None,
        subject,
        body_length: body.len(),
        created: now,
        ..Default::default()
    };
    (header, body)
}

impl Address {
    pub(crate) fn held(
        &self,
        id: message::Id,
        held: &message::Header,
        why: Hold,
        now: Timestamp,
    ) -> (message::Header, String) {
        let body = format!(
            "Held message {id}: {why}\nFrom {} to {}: {}\n",
            held.from, held.dst, held.subject
        );
        self.notice(format!("Held message {id}"), body, now)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub(crate) enum Hold {
    #[strum(to_string = "a hold filter matched")]
    Filter,
    #[strum(to_string = "it may be looping")]
    Looping,
    #[strum(to_string = "the date on its R: lines cannot be read")]
    Undated,
    #[strum(to_string = "its R: lines date it more than a week ahead")]
    Ahead,
    #[strum(to_string = "its R: lines date it too long ago")]
    TooOld,
}
