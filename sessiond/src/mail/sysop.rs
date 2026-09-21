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
            Self::Mailbox => "SYSOP".to_owned(),
            Self::Operator(operator) => operator.to_string(),
        };
        from_system(to, subject, body, now)
    }
}

pub(crate) fn from_system(
    to: String,
    subject: String,
    body: String,
    now: Timestamp,
) -> (message::Header, String) {
    let header = message::Header {
        id: message::Id(0),
        msg_type: message::Type::Personal,
        from: SYSTEM.into(),
        to,
        at: String::new(),
        bid: String::new(),
        subject,
        body_length: body.len(),
        created: now,
        read_at: None,
        forwarded_at: None,
        attachments: Vec::new(),
        read: false,
        killed: false,
        held: false,
        delivered: false,
    };
    (header, body)
}

impl Address {
    pub(crate) fn held(
        &self,
        id: message::Id,
        held: &message::Header,
        now: Timestamp,
    ) -> (message::Header, String) {
        let body =
            format!("Held message {id}\nFrom {} to {}: {}\n", held.from, held.to, held.subject);
        self.notice(format!("Held message {id}"), body, now)
    }
}
