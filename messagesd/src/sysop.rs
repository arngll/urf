// SPDX-License-Identifier: ISC

use bstr::{BString, ByteSlice};
use jiff::Timestamp;

use urf::station;
use urf_config::MailConfig;
use urf_mail::message;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Mailbox,
    Operator(station::Callsign),
}

impl Address {
    pub fn of(mail: &MailConfig, local: &station::Id) -> Self {
        if mail.sys_messages_to_sysop { Self::Operator(*local.operator()) } else { Self::Mailbox }
    }

    pub fn housekeeping(&self, said: &str, now: Timestamp) -> (message::New, BString) {
        self.notice("Housekeeping".into(), said.into(), now)
    }

    fn notice(
        &self,
        subject: message::Subject,
        body: BString,
        now: Timestamp,
    ) -> (message::New, BString) {
        let to = match self {
            Self::Mailbox => message::Recipient::sysop(),
            Self::Operator(operator) => operator.into(),
        };
        from_system(message::Destination::Station { to, at: None }, subject, body, now)
    }
}

pub fn from_system(
    dst: message::Destination,
    subject: message::Subject,
    body: BString,
    now: Timestamp,
) -> (message::New, BString) {
    let header = message::New {
        msg_type: message::Type::Personal,
        from: message::Originator::Station(message::Sender::system()),
        dst,
        bid: None,
        subject,
        created: now,
        attachments: Vec::new(),
        held: false,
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
    ) -> (message::New, BString) {
        let title = [b"Held message ", name.to_bstring().as_bytes()].concat();
        let body = bstr::concat([
            &title[..],
            format!(": {why}\nFrom ").as_bytes(),
            &held.from.to_bstring(),
            b" to ",
            &held.dst.to_bstring(),
            b": ",
            &held.subject,
            b"\n",
        ]);
        self.notice(title.into(), body.into(), now)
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
    #[strum(to_string = "it is a bulletin or traffic from the Internet")]
    FromInternet,
}

impl Hold {
    pub(crate) fn from_internet(kind: message::Type) -> Option<Self> {
        match kind {
            message::Type::Bulletin | message::Type::Traffic => Some(Self::FromInternet),
            message::Type::Personal => None,
        }
    }
}
