// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS message queue with retry timers.
//!
//! Handles outbound message transmission with acknowledgement tracking
//! and exponential backoff retries.

/// Maximum retry attempts.
const MAX_RETRIES: u8 = 5;
/// Base retry interval in seconds.
const BASE_RETRY_SECS: u64 = 30;

/// A queued outbound APRS message.
#[derive(Debug, Clone)]
struct QueuedMessage {
    addressee: String,
    text: String,
    msg_no: String,
    retries: u8,
    next_send: u64,
    last_sent: u64,
}

/// Action produced by the message handler.
#[derive(Debug, Clone, PartialEq)]
pub enum MessageAction {
    /// Send a message packet.
    SendMessage { addressee: String, text: String, msg_no: String },
    /// Send an ACK for a received message.
    SendAck { addressee: String, msg_no: String },
    /// A message was delivered (ACK received).
    Delivered { msg_no: String },
    /// A message was rejected (REJ received).
    Rejected { msg_no: String },
    /// A message timed out after max retries.
    TimedOut { msg_no: String },
}

/// APRS message queue with retry management.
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

    /// Queue a new outbound message.
    pub fn queue_message(&mut self, addressee: &str, text: &str, now: u64) -> String {
        let msg_no = format!("{}", self.next_msg_no);
        self.next_msg_no += 1;

        self.outbound.push(QueuedMessage {
            addressee: addressee.to_string(),
            text: text.to_string(),
            msg_no: msg_no.clone(),
            retries: 0,
            next_send: now,
            last_sent: 0,
        });

        msg_no
    }

    /// Process an incoming message, returning actions (ACK to send).
    pub fn process_incoming_message(
        &self,
        addressee: &str,
        _text: &str,
        msg_no: Option<&str>,
    ) -> Vec<MessageAction> {
        let mut actions = Vec::new();

        // If the message has a sequence number, send an ACK
        if let Some(no) = msg_no {
            actions.push(MessageAction::SendAck {
                addressee: addressee.to_string(),
                msg_no: no.to_string(),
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

    /// Tick the message queue, producing send/timeout actions.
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
                    msg.last_sent = now;
                    msg.next_send = now + self.retry_interval * msg.retries as u64;
                }
            }
        }

        // Remove timed-out messages (in reverse to preserve indices)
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

    #[test]
    fn test_queue_message() {
        let mut q = MessageQueue::new();
        let no = q.queue_message("W1AW", "Hello", 100);
        assert_eq!(no, "1");
        assert_eq!(q.pending_count(), 1);
    }

    #[test]
    fn test_message_numbers_increment() {
        let mut q = MessageQueue::new();
        let n1 = q.queue_message("A", "x", 100);
        let n2 = q.queue_message("B", "y", 100);
        assert_ne!(n1, n2);
    }

    #[test]
    fn test_tick_sends_message() {
        let mut q = MessageQueue::new();
        q.queue_message("W1AW", "Hello", 100);
        let actions = q.tick(100);
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], MessageAction::SendMessage { .. }));
    }

    #[test]
    fn test_tick_retry_backoff() {
        let mut q = MessageQueue::new();
        q.queue_message("W1AW", "Hello", 100);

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
        let no = q.queue_message("W1AW", "Hello", 100);
        let actions = q.process_ack(&no);
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], MessageAction::Delivered { .. }));
        assert_eq!(q.pending_count(), 0);
    }

    #[test]
    fn test_rej_removes_message() {
        let mut q = MessageQueue::new();
        let no = q.queue_message("W1AW", "Hello", 100);
        let actions = q.process_rej(&no);
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], MessageAction::Rejected { .. }));
        assert_eq!(q.pending_count(), 0);
    }

    #[test]
    fn test_timeout_after_max_retries() {
        let mut q = MessageQueue::new();
        q.queue_message("W1AW", "Hello", 0);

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
        assert!(matches!(&actions[0], MessageAction::SendAck { msg_no, .. } if msg_no == "42"));
    }

    #[test]
    fn test_incoming_message_no_seq() {
        let q = MessageQueue::new();
        let actions = q.process_incoming_message("W1AW", "Hi", None);
        assert!(actions.is_empty());
    }
}
