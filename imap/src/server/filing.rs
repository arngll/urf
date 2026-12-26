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
use crate::session;

const MADE_UNDER_INBOX: &str = "A mailbox is made under INBOX, with a name like INBOX/Saved";

const PUT_UNDER_INBOX: &str = "Messages are put only in the mailboxes under INBOX";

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
        let Some(area) = session::area_named(name, &operator) else {
            enqueue_no(&mut self.server, tag, MADE_UNDER_INBOX);
            return;
        };
        match self.messages.make_area(&area, Requester::User(operator)).await {
            Ok(()) => enqueue_ok(&mut self.server, tag, "CREATE completed"),
            Err(Error::Refused(Refusal::AreaExists(_))) => {
                enqueue_no(&mut self.server, tag, "There is already such a mailbox");
            }
            Err(Error::Refused(Refusal::NotMakeable(_) | Refusal::AreaNotYours(_))) => {
                enqueue_no(&mut self.server, tag, MADE_UNDER_INBOX);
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
        let Some(filing) = self.filing(&tag, sequence_set, mailbox, uid) else { return };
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
        let Some(filing) = self.filing(&tag, sequence_set, mailbox, uid) else { return };
        let Filing { user, names, into } = filing;
        match self.messages.move_to(&names, &into, user).await {
            Ok(_) => {
                self.refresh().await;
                enqueue_ok(&mut self.server, tag, "MOVE completed");
            }
            Err(e) => self.refuse_filing(tag, &into, &e),
        }
    }

    fn filing(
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
        let Some(into) = session::area_named(&mailbox_name(mailbox), &operator) else {
            enqueue_no(&mut self.server, tag.clone(), PUT_UNDER_INBOX);
            return None;
        };
        Some(Filing { user: Requester::User(operator), names, into })
    }

    fn refuse_filing(&mut self, tag: Tag, into: &Area, why: &Error) {
        let text = match why {
            Error::Refused(Refusal::NoSuchArea(_)) => {
                let code = Some(Code::TryCreate);
                let missing = Status::no(Some(tag), code, "No such mailbox").unwrap();
                self.server.enqueue_status(missing);
                return;
            }
            Error::Refused(Refusal::AreaNotYours(area)) if area == into => PUT_UNDER_INBOX,
            Error::Refused(Refusal::AreaNotYours(_)) => {
                "Messages are moved only from the mailboxes under INBOX"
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
