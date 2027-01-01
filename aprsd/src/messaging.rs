// SPDX-License-Identifier: ISC

//! APRS message queue with retry timers.
//!
//! Tracks outbound messages until they are acknowledged, and retries them
//! at increasing intervals.

use crate::types::MessageText;

/// Maximum number of times a message is sent.
const MAX_RETRIES: u8 = 5;
/// Base retry interval in seconds.  After the nth transmission, the wait is
/// n times this.
const BASE_RETRY_SECS: u64 = 30;

/// A queued outbound APRS message.
#[derive(Debug, Clone)]
struct QueuedMessage {
    addressee: String,
    text: MessageText,
    msg_no: String,
    retries: u8,
    next_send: u64,
}

/// Action produced by the message queue.
#[derive(Debug, Clone, PartialEq)]
pub enum MessageAction {
    /// Send a message packet.
    SendMessage { addressee: String, text: MessageText, msg_no: String },
    /// Send an ACK for a received message.
    SendAck { addressee: String, identifier: String },
    /// A message was delivered (ACK received).
    Delivered { msg_no: String },
    /// A message was rejected (REJ received).
    Rejected { msg_no: String },
    /// A message timed out after max retries.
    TimedOut { msg_no: String },
}

/// Outbound APRS messages waiting to be acknowledged.
pub struct MessageQueue {
    outbound: Vec<QueuedMessage>,
    next_msg_no: u32,
    max_retries: u8,
    retry_interval: u64,
}

impl MessageQueue {
    pub fn new() -> Self {
        Self {
            outbound: Vec::new(),
            next_msg_no: 1,
            max_retries: MAX_RETRIES,
            retry_interval: BASE_RETRY_SECS,
        }
    }

    /// Queue a new outbound message and return its message number.
    pub fn queue_message(&mut self, addressee: &str, text: MessageText, now: u64) -> String {
        let msg_no = format!("{}", self.next_msg_no);
        self.next_msg_no += 1;

        self.outbound.push(QueuedMessage {
            addressee: addressee.to_string(),
            text,
            msg_no: msg_no.clone(),
            retries: 0,
            next_send: now,
        });

        msg_no
    }

    /// Process an incoming message, and return the ACK to send if the
    /// message has a message number.
    pub fn process_incoming_message(
        &self,
        addressee: &str,
        _text: &str,
        identifier: Option<&str>,
    ) -> Vec<MessageAction> {
        let mut actions = Vec::new();

        if let Some(identifier) = identifier {
            actions.push(MessageAction::SendAck {
                addressee: addressee.to_string(),
                identifier: identifier.to_string(),
            });
        }

        actions
    }

    /// Process an incoming ACK.
    pub fn process_ack(&mut self, msg_no: &str) -> Vec<MessageAction> {
        let mut actions = Vec::new();

        if let Some(pos) = self.outbound.iter().position(|m| m.msg_no == msg_no) {
            self.outbound.remove(pos);
            actions.push(MessageAction::Delivered { msg_no: msg_no.to_string() });
        }

        actions
    }

    /// Process an incoming REJ.
    pub fn process_rej(&mut self, msg_no: &str) -> Vec<MessageAction> {
        let mut actions = Vec::new();

        if let Some(pos) = self.outbound.iter().position(|m| m.msg_no == msg_no) {
            self.outbound.remove(pos);
            actions.push(MessageAction::Rejected { msg_no: msg_no.to_string() });
        }

        actions
    }

    /// Return an action for each message that is due to be sent at `now`,
    /// and for each that has timed out.
    pub fn tick(&mut self, now: u64) -> Vec<MessageAction> {
        let mut actions = Vec::new();
        let mut timed_out = Vec::new();

        for (i, msg) in self.outbound.iter_mut().enumerate() {
            if now >= msg.next_send {
                if msg.retries >= self.max_retries {
                    timed_out.push(i);
                    actions.push(MessageAction::TimedOut { msg_no: msg.msg_no.clone() });
                } else {
                    actions.push(MessageAction::SendMessage {
                        addressee: msg.addressee.clone(),
                        text: msg.text.clone(),
                        msg_no: msg.msg_no.clone(),
                    });
                    msg.retries += 1;
                    msg.next_send = now + self.retry_interval * u64::from(msg.retries);
                }
            }
        }

        // Remove timed-out messages, in reverse to preserve the indices
        for &i in timed_out.iter().rev() {
            self.outbound.remove(i);
        }

        actions
    }

    /// Number of pending outbound messages.
    pub fn pending_count(&self) -> usize {
        self.outbound.len()
    }
}

impl Default for MessageQueue {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bstr::BString;

    fn text(text: &str) -> MessageText {
        MessageText::try_from(BString::from(text)).unwrap()
    }

    #[test]
    fn test_queue_message() {
        let mut q = MessageQueue::new();
        let no = q.queue_message("W1AW", text("Hello"), 100);
        assert_eq!(no, "1");
        assert_eq!(q.pending_count(), 1);
    }

    #[test]
    fn test_message_numbers_increment() {
        let mut q = MessageQueue::new();
        let n1 = q.queue_message("A", text("x"), 100);
        let n2 = q.queue_message("B", text("y"), 100);
        assert_ne!(n1, n2);
    }

    #[test]
    fn test_tick_sends_message() {
        let mut q = MessageQueue::new();
        q.queue_message("W1AW", text("Hello"), 100);
        let actions = q.tick(100);
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], MessageAction::SendMessage { .. }));
    }

    #[test]
    fn test_tick_retry_backoff() {
        let mut q = MessageQueue::new();
        q.queue_message("W1AW", text("Hello"), 100);

        // First send
        let actions = q.tick(100);
        assert_eq!(actions.len(), 1);

        // Too soon for retry
        let actions = q.tick(105);
        assert!(actions.is_empty());

        // After backoff (30 * 1 = 30s)
        let actions = q.tick(131);
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn test_ack_removes_message() {
        let mut q = MessageQueue::new();
        let no = q.queue_message("W1AW", text("Hello"), 100);
        let actions = q.process_ack(&no);
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], MessageAction::Delivered { .. }));
        assert_eq!(q.pending_count(), 0);
    }

    #[test]
    fn test_rej_removes_message() {
        let mut q = MessageQueue::new();
        let no = q.queue_message("W1AW", text("Hello"), 100);
        let actions = q.process_rej(&no);
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], MessageAction::Rejected { .. }));
        assert_eq!(q.pending_count(), 0);
    }

    #[test]
    fn test_timeout_after_max_retries() {
        let mut q = MessageQueue::new();
        q.queue_message("W1AW", text("Hello"), 0);

        // Exhaust all retries
        let mut time = 0u64;
        for _ in 0..MAX_RETRIES {
            let actions = q.tick(time);
            assert!(actions.iter().any(|a| matches!(a, MessageAction::SendMessage { .. })));
            time += 1000; // big jump to ensure next_send passed
        }

        // Next tick should produce timeout
        let actions = q.tick(time);
        assert!(actions.iter().any(|a| matches!(a, MessageAction::TimedOut { .. })));
        assert_eq!(q.pending_count(), 0);
    }

    #[test]
    fn test_incoming_message_ack() {
        let q = MessageQueue::new();
        let actions = q.process_incoming_message("W1AW", "Hi", Some("42"));
        assert_eq!(actions.len(), 1);
        assert!(
            matches!(&actions[0], MessageAction::SendAck { identifier, .. } if identifier == "42")
        );
    }

    #[test]
    fn test_incoming_message_no_seq() {
        let q = MessageQueue::new();
        let actions = q.process_incoming_message("W1AW", "Hi", None);
        assert!(actions.is_empty());
    }
}
