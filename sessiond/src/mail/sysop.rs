// SPDX-License-Identifier: MIT
// Portions ported from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

use jiff::Timestamp;

use crate::types::{message, station};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Address {
    #[default]
    Mailbox,
    Callsign(station::Id),
}

impl Address {
    pub fn from_station_config(config: &station::Config) -> Self {
        match (config.mail(), &config.station.callsign) {
            (Some(mail), Some(call)) if mail.sys_messages_to_sysop => Self::Callsign(call.clone()),
            _ => Self::Mailbox,
        }
    }

    pub fn housekeeping(&self, said: &str, now: Timestamp) -> (message::Header, String) {
        self.notice("Housekeeping".to_owned(), said.to_owned(), now)
    }

    fn notice(&self, subject: String, body: String, now: Timestamp) -> (message::Header, String) {
        let to = match self {
            Self::Mailbox => "SYSOP".to_owned(),
            Self::Callsign(call) => call.to_string(),
        };
        let header = message::Header {
            id: message::Id(0),
            msg_type: message::Type::Personal,
            from: "SYSTEM".into(),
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

    pub fn held(
        &self,
        id: message::Id,
        held: &message::Header,
        now: Timestamp,
    ) -> (message::Header, String) {
        let body =
            format!("Message {id} Held\nFrom {} to {}: {}\n", held.from, held.to, held.subject);
        let to = match self {
            Self::Mailbox => "SYSOP".to_owned(),
            Self::Callsign(call) => call.to_string(),
        };
        let header = message::Header {
            id: message::Id(0),
            msg_type: message::Type::Personal,
            from: "SYSTEM".into(),
            to,
            at: String::new(),
            bid: String::new(),
            subject: format!("Message {id} Held"),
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
}
