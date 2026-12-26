// SPDX-License-Identifier: ISC

use jiff::Timestamp;

use urf::station;
use urf_config::MailConfig;
use urf_mail::message;

pub const SYSTEM: &str = "SYSTEM";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Address {
    #[default]
    Mailbox,
    Operator(station::Callsign),
}

impl Address {
    pub fn of(mail: &MailConfig, local: &station::Id) -> Self {
        if mail.sys_messages_to_sysop { Self::Operator(*local.operator()) } else { Self::Mailbox }
    }

    pub fn housekeeping(&self, said: &str, now: Timestamp) -> (message::New, String) {
        self.notice("Housekeeping".to_owned(), said.to_owned(), now)
    }

    fn notice(&self, subject: String, body: String, now: Timestamp) -> (message::New, String) {
        let to = match self {
            Self::Mailbox => message::Recipient::from("SYSOP"),
            Self::Operator(operator) => message::Recipient::from(operator.as_str()),
        };
        from_system(message::Destination::Station { to, at: None }, subject, body, now)
    }
}

pub fn from_system(
    dst: message::Destination,
    subject: String,
    body: String,
    now: Timestamp,
) -> (message::New, String) {
    let header = message::New {
        msg_type: message::Type::Personal,
        from: SYSTEM.into(),
        dst,
        subject: subject.into(),
        created: now,
        ..Default::default()
    };
    (header, body)
}

impl Address {
    pub fn held(
        &self,
        name: &message::Name,
        held: &message::Header,
        why: Hold,
        now: Timestamp,
    ) -> (message::New, String) {
        let body = format!(
            "Held message {name}: {why}\nFrom {} to {}: {}\n",
            held.from, held.dst, held.subject
        );
        self.notice(format!("Held message {name}"), body, now)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum Hold {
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
