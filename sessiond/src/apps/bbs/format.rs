// SPDX-License-Identifier: ISC

//! Text formatting for BBS output.
//!
//! These functions render structured data from the [`super::Bbs`] controller
//! into text suitable for an interactive terminal session.

use crate::types::user;
use std::fmt::Write as _;

use super::{Holding, KillResult, Read, SendResult};

/// Format a read message (header + body) as text.
pub(crate) fn format_message(read: &Read) -> String {
    let content = match read {
        Read::Message(content) => content,
        Read::NotFound => return "Message not found.\n".into(),
        Read::NotYours => return "Not authorized to read this message.\n".into(),
    };
    let header = &content.header;

    if header.killed {
        return format!("Message {} has been killed.\n", header.id);
    }

    let columns = header.dst.columns();
    let mut out = format!(
        "Message #{} {} {}\nFrom: {}\nTo: {}{}\nSubject: {}\n\n{}\n",
        header.id,
        header.msg_type,
        header.status(),
        header.from,
        columns.to,
        if columns.at.is_empty() { String::new() } else { format!(" @ {}", columns.at) },
        header.subject,
        content.body,
    );

    if !header.attachments.is_empty() {
        out.push_str("\nAttachments:\n");
        for (i, att) in header.attachments.iter().enumerate() {
            let _ = writeln!(
                out,
                "  {}. {} ({}, {} bytes)",
                i + 1,
                att.name,
                att.content_type,
                att.size,
            );
        }
    }

    out
}

/// Format the result of a send operation.
pub(crate) fn format_send_result(result: &SendResult) -> String {
    match result {
        SendResult::Saved(id) => format!("Message {id} saved.\n"),
        SendResult::Held(id) => format!("Message {id} held for review.\n"),
        SendResult::Rejected => "Message rejected by filter.\n".into(),
    }
}

/// Format the result of a kill operation.
pub(crate) fn format_kill_result(result: &KillResult) -> String {
    match result {
        KillResult::Killed(id) => format!("Message {id} killed.\n"),
        KillResult::NotYours => "Not authorized to kill this message.\n".to_owned(),
    }
}

pub(crate) fn format_holding(holding: Holding) -> String {
    match holding {
        Holding::Held(id) => format!("Message #{id} held\n"),
        Holding::AlreadyHeld(id) => format!("Message #{id} was already held\n"),
        Holding::Released(id) => format!("Message #{id} Unheld\n"),
        Holding::NotHeld(id) => format!("Message #{id} was not held\n"),
        Holding::NotFound(id) => format!("Message #{id} not found\n"),
    }
}

/// Format a user profile for display.
pub(crate) fn format_profile(p: &user::Profile) -> String {
    format!(
        "Call: {}\nName: {}\nHomeBBS: {}\nQTH: {}\nZIP: {}\n",
        p.call,
        if p.name.is_empty() { "(not set)" } else { &p.name },
        p.homebbs.as_deref().unwrap_or("(not set)"),
        if p.qth.is_empty() { "(not set)" } else { &p.qth },
        if p.zip.is_empty() { "(not set)" } else { &p.zip },
    )
}

pub(crate) fn format_known(found: &[super::controller::Known]) -> String {
    let said = |s: &str| if s.is_empty() { "-".to_owned() } else { s.to_owned() };
    let mut out =
        String::from("Callsign   Name             Home BBS         QTH              Zip\n");
    for known in found {
        let _ = writeln!(
            out,
            "{:<10} {:<16} {:<16} {:<16} {}",
            known.call,
            said(&known.name),
            known.homebbs.as_deref().unwrap_or("-"),
            said(&known.qth),
            said(&known.zip),
        );
    }
    out
}

/// `subject` under `tag` (`Re:` or `FW:`), unless it already is.
pub(crate) fn prefixed(subject: &str, tag: &str) -> String {
    if subject.get(..tag.len()).is_some_and(|head| head.eq_ignore_ascii_case(tag)) {
        subject.to_owned()
    } else {
        format!("{tag} {subject}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message;

    #[test]
    fn message_not_found() {
        let content = Read::NotFound;
        assert_eq!(format_message(&content), "Message not found.\n");
    }

    #[test]
    fn a_message_says_whom_it_is_to_and_at_which_bbs_with_nothing_after() {
        let read = |at: &str| {
            let header = message::Header {
                dst: crate::test_util::station("KD8QQQ", at),
                ..crate::test_util::header(
                    1,
                    message::Type::Personal,
                    "KD8XYZ",
                    "KD8QQQ",
                    "Hi",
                    jiff::Timestamp::UNIX_EPOCH,
                )
            };
            format_message(&Read::Message(Box::new(super::super::controller::MessageContent {
                header,
                body: "Hello".into(),
            })))
        };
        assert_eq!(read(""), "Message #1 P N\nFrom: KD8XYZ\nTo: KD8QQQ\nSubject: Hi\n\nHello\n");
        assert_eq!(
            read("AB8PB"),
            "Message #1 P N\nFrom: KD8XYZ\nTo: KD8QQQ @ AB8PB\nSubject: Hi\n\nHello\n"
        );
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

    #[test]
    fn a_subject_is_prefixed_once_whatever_the_case() {
        assert_eq!(prefixed("Hello", "Re:"), "Re: Hello");
        assert_eq!(prefixed("re: Hello", "Re:"), "re: Hello");
        assert_eq!(prefixed("RE:", "Re:"), "RE:");
        assert_eq!(prefixed("Re", "Re:"), "Re: Re");
        assert_eq!(prefixed("Fw: Hello", "FW:"), "Fw: Hello");
        assert_eq!(prefixed("Re: Hello", "FW:"), "FW: Re: Hello");
    }
}
