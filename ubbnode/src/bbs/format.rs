// SPDX-License-Identifier: ISC

//! Text formatting for BBS output.
//!
//! These functions render structured data from messagesd and userd
//! into text suitable for an interactive terminal session.

use messagesd_client::message::Sequence;
use std::fmt::Write as _;
use urf_mail::message;
use userd_client::profile;

use super::{Holding, KillResult, Read, SendResult};

/// Format a read message (header + body) as text.
pub(crate) fn format_message(read: &Read) -> String {
    let content = match read {
        Read::Message(content) => content,
        Read::NotFound => return "Message not found.\n".into(),
        Read::NotYours => return "Not authorized to read this message.\n".into(),
    };
    let header = &content.header;
    let name = &content.name;

    if header.killed {
        return format!("Message {name} has been killed.\n");
    }

    let columns = header.dst.columns();
    let mut out = format!(
        "Message {name} {} {}\nFrom: {}\nTo: {}{}\nSubject: {}\n\n{}\n",
        header.msg_type,
        header.status(),
        header.from,
        columns.to,
        if columns.at.is_empty() { String::new() } else { format!(" @ {}", columns.at) },
        header.subject,
        content.text(),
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

pub(crate) fn format_sequences(sequences: &[Sequence]) -> String {
    if sequences.is_empty() {
        return "No sequences.\n".to_owned();
    }
    let mut out = String::new();
    for Sequence { area, name, members } in sequences {
        let _ = writeln!(out, "{area:<12} {name:<10} {members:>5}");
    }
    out
}

/// Format the result of a send operation.
pub(crate) fn format_send_result(result: &SendResult) -> String {
    match result {
        SendResult::Saved(name) => format!("Message {name} saved.\n"),
        SendResult::Held(name) => format!("Message {name} held for review.\n"),
        SendResult::Rejected => "Message rejected by filter.\n".into(),
        SendResult::NoGateway => "*** Internet mail is not configured on this BBS\n".into(),
    }
}

/// Format the result of a kill operation.
pub(crate) fn format_kill_result(result: &KillResult, name: &message::Name) -> String {
    match result {
        KillResult::Killed => format!("Message {name} killed.\n"),
        KillResult::NotFound => "Message not found.\n".to_owned(),
        KillResult::NotYours => "Not authorized to kill this message.\n".to_owned(),
    }
}

pub(crate) fn format_holding(holding: Holding, name: &message::Name) -> String {
    match holding {
        Holding::Held => format!("Message {name} held\n"),
        Holding::AlreadyHeld => format!("Message {name} was already held\n"),
        Holding::Released => format!("Message {name} Unheld\n"),
        Holding::NotHeld => format!("Message {name} was not held\n"),
        Holding::NotFound => format!("Message {name} not found\n"),
        Holding::NotYours => "Not authorized to hold or release this message.\n".to_owned(),
    }
}

/// Format a user profile for display.
pub(crate) fn format_profile(p: &profile::Profile) -> String {
    format!(
        "Call: {}\nName: {}\nHomeBBS: {}\nQTH: {}\nZIP: {}\n",
        p.call,
        if p.name.is_empty() { "(not set)" } else { &p.name },
        p.homebbs.as_deref().unwrap_or("(not set)"),
        if p.qth.is_empty() { "(not set)" } else { &p.qth },
        if p.zip.is_empty() { "(not set)" } else { &p.zip },
    )
}

pub(crate) fn format_known(found: &[profile::Known]) -> String {
    use userd_client::profile::Said;

    let said = |field: &Option<Said<String>>| {
        field.as_ref().map_or_else(|| "-".to_owned(), |said| said.value.clone())
    };
    let mut out =
        String::from("Callsign   Name             Home BBS         QTH              Zip\n");
    for known in found {
        let _ = writeln!(
            out,
            "{:<10} {:<16} {:<16} {:<16} {}",
            known.call,
            said(&known.name),
            known.homebbs.as_ref().map_or("-", |home| home.value.as_str()),
            said(&known.qth),
            said(&known.zip),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf_mail::message::testing::{NOW, header, name};

    #[test]
    fn a_missing_message_is_named_as_it_was_asked_for() {
        let at = name("K1ABC/7");
        let said = |refusal: Refusal| refused(&refusal.into(), Command::Read);
        let by_name = said(Refusal::NoneAt(at));
        assert_eq!(by_name, Ok("Message /K1ABC/7 not found.\n".to_owned()));
        let by_serial = said(Refusal::NotFound(message::Id(1234)));
        assert_eq!(by_serial, Ok("Message #1234 not found.\n".to_owned()));
    }

    #[test]
    fn a_message_says_whom_it_is_to_and_at_which_bbs_with_nothing_after() {
        let read = |at: &str| {
            let header = message::Header {
                dst: urf_mail::message::testing::station("KD8QQQ", at),
                ..urf_mail::message::testing::header(
                    1,
                    message::Type::Personal,
                    "KD8XYZ",
                    "KD8QQQ",
                    "Hi",
                    jiff::Timestamp::UNIX_EPOCH,
                )
            };
            let content = messagesd_client::message::MessageContent {
                name: name("KD8QQQ/1"),
                header,
                body: "Hello".into(),
            };
            format_message(&content)
        };
        assert_eq!(
            read(""),
            "Message /KD8QQQ/1 P N\nFrom: KD8XYZ\nTo: KD8QQQ\nSubject: Hi\n\nHello\n"
        );
        assert_eq!(
            read("AB8PB"),
            "Message /KD8QQQ/1 P N\nFrom: KD8XYZ\nTo: KD8QQQ @ AB8PB\nSubject: Hi\n\nHello\n"
        );
    }

    #[test]
    fn a_message_is_named_as_it_was_asked_for() {
        let read = |asked: &str| {
            let content = messagesd_client::message::MessageContent {
                name: name(asked),
                header: header(1, message::Type::Personal, "N7LEM", "K1ABC", "Hi", NOW),
                body: "Hello".into(),
            };
            format_message(&content)
        };
        let rest = "P N\nFrom: N7LEM\nTo: K1ABC\nSubject: Hi\n\nHello\n";
        assert_eq!(read("K1ABC/7"), format!("Message /K1ABC/7 {rest}"));
        assert_eq!(read("N7LEM/SENT/12"), format!("Message /N7LEM/SENT/12 {rest}"));
    }

    #[test]
    fn send_saved() {
        let result = SendResult::Saved(name("N7LEM/SENT/7"));
        assert_eq!(format_send_result(&result), "Message /N7LEM/SENT/7 saved.\n");
    }

    #[test]
    fn send_held() {
        let result = SendResult::Held(name("N7LEM/SENT/7"));
        assert_eq!(format_send_result(&result), "Message /N7LEM/SENT/7 held for review.\n");
    }

    #[test]
    fn send_rejected() {
        assert_eq!(format_send_result(&SendResult::Rejected), "Message rejected by filter.\n");
    }

    #[test]
    fn send_to_the_internet_without_a_gateway() {
        assert_eq!(
            format_send_result(&SendResult::NoGateway),
            "*** Internet mail is not configured on this BBS\n"
        );
    }

    #[test]
    fn a_message_in_the_wrong_state_is_said_to_be_held_or_not_by_the_command_given() {
        let nine = name("N7LEM/9");
        let said = |command| refused(&Refusal::WrongState(message::Id(9)).into(), command);
        let hold = said(Command::Hold(&nine));
        assert_eq!(hold, Ok("Message /N7LEM/9 was already held\n".to_owned()));
        let release = said(Command::Unhold(&nine));
        assert_eq!(release, Ok("Message /N7LEM/9 was not held\n".to_owned()));
    }

    #[test]
    fn a_refusal_that_no_command_explains_is_a_system_error() {
        let why = Refusal::DuplicateBid(message::Bid::new("SAME").unwrap()).into();
        assert_eq!(
            refused(&why, Command::Copy).unwrap_err().to_string(),
            "*** BBS: system error, please try again"
        );
    }
}
