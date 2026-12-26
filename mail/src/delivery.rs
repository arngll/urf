// SPDX-License-Identifier: ISC

use bytes::Bytes;

use crate::attachment;
use crate::message;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: attachment::Name,
    pub content_type: String,
    pub data: Bytes,
}

impl Attachment {
    pub fn new(name: attachment::Name, content_type: String, data: impl Into<Bytes>) -> Self {
        Self { name, content_type, data: data.into() }
    }

    pub fn octet_stream(name: attachment::Name, data: impl Into<Bytes>) -> Self {
        Self::new(name, "application/octet-stream".to_owned(), data)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub msg_type: message::Type,
    pub from: message::Originator,
    pub dst: message::Destination,
    pub bid: Option<message::Bid>,
    pub subject: message::Subject,
    pub body: Bytes,
    pub attachments: Vec<Attachment>,
}
