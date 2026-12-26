// SPDX-License-Identifier: ISC

use imap_next::imap_types::mailbox::Mailbox;
use imap_next::imap_types::response::{Code, Status};
use imap_next::imap_types::sequence::SequenceSet;
use messagesd_client::message::Requester;
use messagesd_client::{Error, Refusal};
use urf_mail::message::{Area, Name};

use super::{
    Connection, Tag, enqueue_bad, enqueue_no, enqueue_ok, mailbox_name, sequence_set_to_ranges,
};
use crate::mailbox::NotCreatable;

const UNNAMEABLE: &str = "Each level of a mailbox's name is a letter and then letters, digits, \
                          - or _, and is not SENT";

struct Filing {
    user: Requester,
    names: Vec<Name>,
    into: Area,
}

impl Connection<'_> {
    pub(super) async fn create(&mut self, tag: Tag, mailbox: &Mailbox<'_>) {
        let Some(operator) = self.authenticated(&tag) else { return };
        let name = mailbox_name(mailbox);
        let name = name.strip_suffix('/').unwrap_or(&name);
        let Some(mailboxes) = self.mailboxes(&tag, &operator).await else { return };
        let area = match mailboxes.creatable(name) {
            Ok(area) => area,
            Err(why) => {
                enqueue_no(&mut self.server, tag, not_creatable(why));
                return;
            }
        };
        match self.messages.make_area(&area, Requester::User(operator)).await {
            Ok(()) => enqueue_ok(&mut self.server, tag, "CREATE completed"),
            Err(Error::Refused(Refusal::AreaExists(_))) => {
                enqueue_no(&mut self.server, tag, not_creatable(NotCreatable::Exists));
            }
            Err(Error::Refused(Refusal::NotMakeable(_))) => {
                enqueue_no(&mut self.server, tag, not_creatable(NotCreatable::Unnameable));
            }
            Err(e) => {
                log::error!("IMAP CREATE error: {e}");
                enqueue_no(&mut self.server, tag, "CREATE failed");
            }
        }
    }

    pub(super) async fn delete(&mut self, tag: Tag, mailbox: &Mailbox<'_>) {
        let Some(operator) = self.authenticated(&tag) else { return };
        let Some(area) = self.find_mailbox(&tag, &operator, mailbox).await else { return };
        match self.messages.remove_area(&area, Requester::User(operator)).await {
            Ok(()) => enqueue_ok(&mut self.server, tag, "DELETE completed"),
            Err(Error::Refused(Refusal::AreaNotEmpty(_))) => {
                enqueue_no(&mut self.server, tag, "The mailbox is not empty");
            }
            Err(Error::Refused(Refusal::NotMakeable(_) | Refusal::AreaNotYours(_))) => {
                enqueue_no(&mut self.server, tag, "That mailbox cannot be deleted");
            }
            Err(Error::Refused(Refusal::NoSuchArea(_))) => {
                enqueue_no(&mut self.server, tag, "No such mailbox");
            }
            Err(e) => {
                log::error!("IMAP DELETE error: {e}");
                enqueue_no(&mut self.server, tag, "DELETE failed");
            }
        }
    }

    pub(super) async fn copy(
        &mut self,
        tag: Tag,
        sequence_set: &SequenceSet,
        mailbox: &Mailbox<'_>,
        uid: bool,
    ) {
        let Some(filing) = self.filing(&tag, sequence_set, mailbox, uid).await else { return };
        let Filing { user, names, into } = filing;
        match self.messages.file(&names, &into, user).await {
            Ok(_) => enqueue_ok(&mut self.server, tag, "COPY completed"),
            Err(e) => self.refuse_filing(tag, &into, &e),
        }
    }

    pub(super) async fn move_to(
        &mut self,
        tag: Tag,
        sequence_set: &SequenceSet,
        mailbox: &Mailbox<'_>,
        uid: bool,
    ) {
        if !self.writable(&tag) {
            return;
        }
        let Some(filing) = self.filing(&tag, sequence_set, mailbox, uid).await else { return };
        let Filing { user, names, into } = filing;
        match self.messages.move_to(&names, &into, user).await {
            Ok(_) => {
                self.refresh().await;
                enqueue_ok(&mut self.server, tag, "MOVE completed");
            }
            Err(e) => self.refuse_filing(tag, &into, &e),
        }
    }

    async fn filing(
        &mut self,
        tag: &Tag,
        sequence_set: &SequenceSet,
        mailbox: &Mailbox<'_>,
        uid: bool,
    ) -> Option<Filing> {
        let Some((&operator, area)) = self.session.selection() else {
            enqueue_bad(&mut self.server, tag.clone(), "No mailbox selected");
            return None;
        };
        let ranges = sequence_set_to_ranges(sequence_set, self.session.max_value(uid));
        let chosen = self.session.resolve_set(&ranges, uid);
        let names = self.session.names(area, &chosen);
        let mailboxes = self.mailboxes(tag, &operator).await?;
        let Some(into) = mailboxes.find(&mailbox_name(mailbox)).cloned() else {
            self.refuse_missing(tag.clone());
            return None;
        };
        Some(Filing { user: Requester::User(operator), names, into })
    }

    fn refuse_missing(&mut self, tag: Tag) {
        let missing = Status::no(Some(tag), Some(Code::TryCreate), "No such mailbox").unwrap();
        self.server.enqueue_status(missing);
    }

    fn refuse_filing(&mut self, tag: Tag, into: &Area, why: &Error) {
        let text = match why {
            Error::Refused(Refusal::NoSuchArea(_)) => {
                self.refuse_missing(tag);
                return;
            }
            Error::Refused(Refusal::AreaNotYours(area)) if area == into => {
                "Messages cannot be put in a bulletin area's mailbox"
            }
            Error::Refused(Refusal::AreaNotYours(_)) => {
                "Messages cannot be moved out of a bulletin area's mailbox"
            }
            Error::Refused(Refusal::NotFiledIn(_)) => {
                "That mailbox takes only the messages that belong in it"
            }
            Error::Refused(Refusal::NoneAt(_)) => "Some of the messages are no longer there",
            why => {
                log::error!("IMAP could not file messages: {why}");
                "The messages could not be put in that mailbox"
            }
        };
        enqueue_no(&mut self.server, tag, text);
    }
}

fn not_creatable(why: NotCreatable) -> &'static str {
    match why {
        NotCreatable::Exists => "There is already such a mailbox",
        NotCreatable::UnderAnother => "A mailbox cannot be made under that one",
        NotCreatable::Unnameable => UNNAMEABLE,
    }
}
