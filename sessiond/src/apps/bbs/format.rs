// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Text formatting for BBS output.
//!
//! These functions render structured data from the [`super::Bbs`] controller
//! into text suitable for an interactive terminal session.

use crate::types::{message, user};

use super::{KillResult, Read, SendResult};

/// Format a list of message headers as a text table.
pub fn format_message_list(headers: &[message::Header]) -> String {
    if headers.is_empty() {
        return "No messages.\n".into();
    }
    let mut out = String::new();
    out.push_str("  ID  Typ Stat From       To         Subject\n");
    for h in headers {
        out.push_str(&format!(
            "{:5} {:>3}  {:>1}   {:<10} {:<10} {}\n",
            h.id,
            h.msg_type,
            h.status(),
            truncate(&h.from, 10),
            truncate(&h.to, 10),
            truncate(&h.subject, 40),
        ));
    }
    out
}

/// Format a read message (header + body) as text.
pub fn format_message(read: &Read) -> String {
    let content = match read {
        Read::Message(content) => content,
        Read::NotFound => return "Message not found.\n".into(),
        Read::NotYours => return "Not authorized to read this message.\n".into(),
    };
    let header = &content.header;

    if header.killed {
        return format!("Message {} has been killed.\n", header.id);
    }

    let mut out = format!(
        "Message #{} {} {}\nFrom: {}\nTo: {} {}\nSubject: {}\n\n{}\n",
        header.id,
        header.msg_type,
        header.status(),
        header.from,
        header.to,
        if header.at.is_empty() { String::new() } else { format!("@ {}", header.at) },
        header.subject,
        content.body,
    );

    if !header.attachments.is_empty() {
        out.push_str("\nAttachments:\n");
        for (i, att) in header.attachments.iter().enumerate() {
            out.push_str(&format!(
                "  {}. {} ({}, {} bytes)\n",
                i + 1,
                att.name,
                att.content_type,
                att.size,
            ));
        }
    }

    out
}

/// Format the result of a send operation.
pub fn format_send_result(result: &SendResult) -> String {
    match result {
        SendResult::Saved(id) => format!("Message {id} saved.\n"),
        SendResult::Held(id) => format!("Message {id} held for review.\n"),
        SendResult::Rejected => "Message rejected by filter.\n".into(),
    }
}

/// Format the result of a kill operation.
pub fn format_kill_result(result: &KillResult) -> String {
    match result {
        KillResult::Killed(id) => format!("Message {id} killed.\n"),
    }
}

/// Format a user profile for display.
pub fn format_profile(p: &user::Profile) -> String {
    format!(
        "Call: {}\nName: {}\nHomeBBS: {}\nQTH: {}\nZIP: {}\nFlags: {}\n",
        p.call,
        if p.name.is_empty() { "(not set)" } else { &p.name },
        if p.homebbs.is_empty() { "(not set)" } else { &p.homebbs },
        if p.qth.is_empty() { "(not set)" } else { &p.qth },
        if p.zip.is_empty() { "(not set)" } else { &p.zip },
        p.flags_display(),
    )
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    // Find a char boundary at or before `max` to avoid panicking on multi-byte UTF-8.
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list() {
        assert_eq!(format_message_list(&[]), "No messages.\n");
    }

    #[test]
    fn message_not_found() {
        let content = Read::NotFound;
        assert_eq!(format_message(&content), "Message not found.\n");
    }

    #[test]
    fn send_saved() {
        let result = SendResult::Saved(message::Id(42));
        assert_eq!(format_send_result(&result), "Message 42 saved.\n");
    }

    #[test]
    fn send_held() {
        let result = SendResult::Held(message::Id(7));
        assert_eq!(format_send_result(&result), "Message 7 held for review.\n");
    }

    #[test]
    fn send_rejected() {
        assert_eq!(format_send_result(&SendResult::Rejected), "Message rejected by filter.\n");
    }

    #[test]
    fn kill_result() {
        let result = KillResult::Killed(message::Id(99));
        assert_eq!(format_kill_result(&result), "Message 99 killed.\n");
    }
}
