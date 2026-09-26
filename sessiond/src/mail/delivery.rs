// SPDX-License-Identifier: MIT

use bytes::Bytes;

use crate::types::message;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attachment {
    pub name: String,
    pub content_type: String,
    pub data: Bytes,
}

impl Attachment {
    pub(crate) fn new(name: String, content_type: String, data: impl Into<Bytes>) -> Self {
        Self { name, content_type, data: data.into() }
    }

    pub(crate) fn octet_stream(name: String, data: impl Into<Bytes>) -> Self {
        Self::new(name, "application/octet-stream".to_owned(), data)
    }

    pub(crate) fn descriptor(&self) -> message::Attachment {
        message::Attachment {
            name: self.name.clone(),
            content_type: self.content_type.clone(),
            size: self.data.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Delivery {
    pub msg_type: message::Type,
    pub from: message::Originator,
    pub to: message::Recipient,
    pub at_bbs: Option<message::At>,
    pub bid: Option<message::Bid>,
    pub subject: String,
    pub body: Bytes,
    pub attachments: Vec<Attachment>,
}
