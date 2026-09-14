// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Message store — trait definition and SQLite-backed [`Handle`].
//!
//! The [`Store`] trait defines the interface for all message store
//! operations.  [`Handle`] is the concrete SQLite-backed implementation
//! using a channel-based actor on a dedicated OS thread.

pub mod handle;

pub use handle::Handle;

use jiff::{SignedDuration, Timestamp};

use crate::store::error::StoreError;
use crate::types::{message, station};

/// Trait for message store operations.
///
/// All methods take `&self`; implementations must handle interior
/// mutability (e.g. via channels or mutexes).
pub trait Store: Send + Sync {
    /// Run periodic maintenance (purge killed messages, expire old BIDs).
    ///
    /// Returns `(purged_count, expired_bid_count)`.
    fn run_housekeeping(&self, bid_max_age: SignedDuration) -> Result<(usize, usize), StoreError>;

    // -- Write ---------------------------------------------------------------

    /// Create a new message with the given header and body text.
    ///
    /// The store assigns a [`message::Id`] and returns it.
    fn create_message(
        &self,
        header: message::Header,
        body: &str,
    ) -> Result<message::Id, StoreError>;

    /// Create a new message with attachments.
    fn create_message_with_attachments(
        &self,
        header: message::Header,
        body: &str,
        attachment_data: &[Vec<u8>],
    ) -> Result<message::Id, StoreError>;

    /// Mark a message as killed.  Fails if the caller lacks authority.
    fn kill_message(&self, id: message::Id, caller: &str, is_sysop: bool)
    -> Result<(), StoreError>;

    /// Place a message on hold (sysop action).
    fn hold_message(&self, id: message::Id) -> Result<(), StoreError>;

    /// Release a held message.
    fn unhold_message(&self, id: message::Id) -> Result<(), StoreError>;

    /// Mark a message as read by its recipient.
    fn mark_read(&self, id: message::Id) -> Result<(), StoreError>;

    /// Mark a message as delivered (NTS confirmed delivery).
    fn mark_delivered(&self, id: message::Id) -> Result<(), StoreError>;

    /// Reverse a kill, restoring the message to its prior state.
    fn unkill_message(&self, id: message::Id) -> Result<(), StoreError>;

    /// Kill multiple messages by ID.
    fn kill_by_ids(&self, ids: &[message::Id]) -> Result<(), StoreError>;

    /// Permanently remove all killed messages from the store.
    fn purge_killed(&self) -> Result<Vec<message::Id>, StoreError>;

    /// Remove BIDs older than `max_age` relative to `now`.
    fn expire_bids(&self, max_age: SignedDuration, now: Timestamp) -> Result<usize, StoreError>;

    /// Override the next message ID counter.
    ///
    /// Rejects values that would collide with existing IDs.
    fn set_next_id(&self, id: message::Id) -> Result<(), StoreError>;

    /// Store raw attachment data for the given message and attachment index.
    fn store_attachment(
        &self,
        msg_id: message::Id,
        index: usize,
        data: &[u8],
    ) -> Result<(), StoreError>;

    // -- Read ----------------------------------------------------------------

    /// Retrieve a single message header by ID.
    fn get_header(&self, id: message::Id) -> Result<Option<message::Header>, StoreError>;

    /// Read the body text of a message.
    fn read_body(&self, id: message::Id) -> Result<String, StoreError>;

    /// Read raw attachment data.
    fn read_attachment(&self, msg_id: message::Id, index: usize) -> Result<Vec<u8>, StoreError>;

    /// List personal messages for a user, starting after `since_id`, up to `limit`.
    fn list_for_user(
        &self,
        call: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError>;

    /// List bulletins in a category, starting after `since_id`, up to `limit`.
    fn list_bulletins(
        &self,
        category: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError>;

    /// List all messages starting after `since_id`, up to `limit`.
    fn list_all(
        &self,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError>;

    /// Count unread personal messages for a user.
    fn count_new_for(&self, call: &str) -> Result<usize, StoreError>;

    /// Check whether a BID already exists.
    fn has_bid(&self, bid: &str) -> Result<bool, StoreError>;

    /// Return the total number of live (non-killed) messages.
    fn message_count(&self) -> Result<usize, StoreError>;

    /// Return all message headers (owned).
    fn all_headers(&self) -> Result<Vec<message::Header>, StoreError>;

    /// Return the next message ID that will be assigned.
    fn next_id(&self) -> Result<message::Id, StoreError>;

    // -- Send queue ----------------------------------------------------------

    /// Add a message to the send queue for the given remotes.
    fn enqueue_for_remotes(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
    ) -> Result<(), StoreError>;

    /// Queue a message for each remote and mark it considered, in one
    /// transaction.
    fn enqueue_and_mark_routed(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
    ) -> Result<(), StoreError>;

    /// Messages the forward engine has not yet considered, oldest first.
    fn unrouted(&self) -> Result<Vec<message::Id>, StoreError>;

    /// Confirm successful delivery of a message to a remote.
    ///
    /// Deletes the queue entry.  If no queue entries remain for this message,
    /// atomically sets `forwarded_at` (unless killed or delivered).
    fn confirm_sent(&self, msg_id: message::Id, remote: &station::Id) -> Result<(), StoreError>;

    /// Return message IDs pending delivery for a remote.
    ///
    /// Excludes killed, held, and delivered messages.
    fn pending_for_remote(&self, remote: &station::Id) -> Result<Vec<message::Id>, StoreError>;

    /// Record a delivery attempt timestamp for a queue entry.
    fn record_delivery_attempt(
        &self,
        msg_id: message::Id,
        remote: &station::Id,
    ) -> Result<(), StoreError>;
}

impl Store for Handle {
    fn run_housekeeping(&self, bid_max_age: SignedDuration) -> Result<(usize, usize), StoreError> {
        self.run_housekeeping(bid_max_age)
    }

    fn create_message(
        &self,
        header: message::Header,
        body: &str,
    ) -> Result<message::Id, StoreError> {
        self.create_message(header, body)
    }

    fn create_message_with_attachments(
        &self,
        header: message::Header,
        body: &str,
        attachment_data: &[Vec<u8>],
    ) -> Result<message::Id, StoreError> {
        self.create_message_with_attachments(header, body, attachment_data)
    }

    fn kill_message(
        &self,
        id: message::Id,
        caller: &str,
        is_sysop: bool,
    ) -> Result<(), StoreError> {
        self.kill_message(id, caller, is_sysop)
    }

    fn hold_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.hold_message(id)
    }

    fn unhold_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.unhold_message(id)
    }

    fn mark_read(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark_read(id)
    }

    fn mark_delivered(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark_delivered(id)
    }

    fn unkill_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.unkill_message(id)
    }

    fn kill_by_ids(&self, ids: &[message::Id]) -> Result<(), StoreError> {
        self.kill_by_ids(ids)
    }

    fn purge_killed(&self) -> Result<Vec<message::Id>, StoreError> {
        self.purge_killed()
    }

    fn expire_bids(&self, max_age: SignedDuration, now: Timestamp) -> Result<usize, StoreError> {
        self.expire_bids(max_age, now)
    }

    fn set_next_id(&self, id: message::Id) -> Result<(), StoreError> {
        self.set_next_id(id)
    }

    fn store_attachment(
        &self,
        msg_id: message::Id,
        index: usize,
        data: &[u8],
    ) -> Result<(), StoreError> {
        self.store_attachment(msg_id, index, data)
    }

    fn get_header(&self, id: message::Id) -> Result<Option<message::Header>, StoreError> {
        self.get_header(id)
    }

    fn read_body(&self, id: message::Id) -> Result<String, StoreError> {
        self.read_body(id)
    }

    fn read_attachment(&self, msg_id: message::Id, index: usize) -> Result<Vec<u8>, StoreError> {
        self.read_attachment(msg_id, index)
    }

    fn list_for_user(
        &self,
        call: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError> {
        self.list_for_user(call, since_id, limit)
    }

    fn list_bulletins(
        &self,
        category: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError> {
        self.list_bulletins(category, since_id, limit)
    }

    fn list_all(
        &self,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError> {
        self.list_all(since_id, limit)
    }

    fn count_new_for(&self, call: &str) -> Result<usize, StoreError> {
        self.count_new_for(call)
    }

    fn has_bid(&self, bid: &str) -> Result<bool, StoreError> {
        self.has_bid(bid)
    }

    fn message_count(&self) -> Result<usize, StoreError> {
        self.message_count()
    }

    fn all_headers(&self) -> Result<Vec<message::Header>, StoreError> {
        self.all_headers()
    }

    fn next_id(&self) -> Result<message::Id, StoreError> {
        self.next_id()
    }

    fn enqueue_for_remotes(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
    ) -> Result<(), StoreError> {
        self.enqueue_for_remotes(msg_id, remotes)
    }

    fn confirm_sent(&self, msg_id: message::Id, remote: &station::Id) -> Result<(), StoreError> {
        self.confirm_sent(msg_id, remote)
    }

    fn pending_for_remote(&self, remote: &station::Id) -> Result<Vec<message::Id>, StoreError> {
        self.pending_for_remote(remote)
    }

    fn enqueue_and_mark_routed(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
    ) -> Result<(), StoreError> {
        self.enqueue_and_mark_routed(msg_id, remotes)
    }

    fn unrouted(&self) -> Result<Vec<message::Id>, StoreError> {
        self.unrouted()
    }

    fn record_delivery_attempt(
        &self,
        msg_id: message::Id,
        remote: &station::Id,
    ) -> Result<(), StoreError> {
        self.record_delivery_attempt(msg_id, remote)
    }
}
