// SPDX-License-Identifier: ISC

//! Text formatting for BBS output.
//!
//! These functions render structured data from messagesd and userd
//! into text suitable for an interactive terminal session.

use messagesd_client::message::{MessageContent, Sequence};
use messagesd_client::{Error, Refusal};
use std::fmt::{Display, Write as _};
use urf::station;
use urf_mail::{message, octets};
use userd_client::profile;

use super::SendResult;
use super::commands::store_error;
use crate::definitions::Diagnostic;

/// Format a read message (header + body) as text.
pub(crate) fn format_message(content: &MessageContent) -> String {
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
        octets::lossy(&header.from.to_bstring()),
        octets::lossy(&columns.to),
        if columns.at.is_empty() {
            String::new()
        } else {
            format!(" @ {}", octets::lossy(&columns.at))
        },
        octets::lossy(&header.subject),
        content.text(),
    );

    if !header.attachments.is_empty() {
        out.push_str("\nAttachments:\n");
        for (i, att) in header.attachments.iter().enumerate() {
            let _ = writeln!(
                out,
                "  {}. {} ({}, {} bytes)",
                i + 1,
                octets::lossy(&att.name),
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
        SendResult::Saved(Some(name)) => format!("Message {name} saved.\n"),
        SendResult::Saved(None) => "Message saved.\n".into(),
        SendResult::Held(Some(name)) => format!("Message {name} held for review.\n"),
        SendResult::Held(None) => "Message held for review.\n".into(),
        SendResult::Rejected => "Message rejected by filter.\n".into(),
        SendResult::NoGateway => "*** Internet mail is not configured on this BBS\n".into(),
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Command<'a> {
    Read,
    Reply,
    Copy,
    Download,
    Kill,
    Unkill,
    Hold(&'a message::Name),
    Unhold(&'a message::Name),
    File,
    Traffic(&'a message::Name),
    MakeArea(&'a station::Callsign),
    RemoveArea,
}

pub(super) fn not_found(message: &impl Display) -> String {
    format!("Message {message} not found.\n")
}

pub(super) fn refused(why: &Error, command: Command<'_>) -> Result<String, Diagnostic> {
    let Error::Refused(refusal) = why else { return Err(store_error(why)) };
    Ok(match (refusal, command) {
        (Refusal::NotFound(id), _) => not_found(&format_args!("#{id}")),
        (Refusal::NoneAt(name), _) => not_found(name),
        (Refusal::NotYours(_), Command::Read | Command::Traffic(_)) => {
            "Not authorized to read this message.\n".to_owned()
        }
        (Refusal::NotYours(_), Command::Reply | Command::Copy | Command::Download) => {
            "That message is not yours.\n".to_owned()
        }
        (Refusal::NotYours(_), Command::Kill) => {
            "Not authorized to kill this message.\n".to_owned()
        }
        (Refusal::NotYours(_), Command::Unkill) => {
            "Not authorized to restore this message.\n".to_owned()
        }
        (Refusal::NotYours(_), Command::Hold(_) | Command::Unhold(_)) => {
            "Not authorized to hold or release this message.\n".to_owned()
        }
        (Refusal::NotYours(_), Command::File) => {
            "Not authorized to file this message.\n".to_owned()
        }
        (Refusal::WrongState(_), Command::Hold(name)) => {
            format!("Message {name} was already held\n")
        }
        (Refusal::WrongState(_), Command::Unhold(name)) => format!("Message {name} was not held\n"),
        (Refusal::Radiogram { why, .. }, Command::Traffic(name)) => {
            format!("Message {name} {why}.\n")
        }
        (Refusal::NotAHandler, _) => "Only a traffic handler can do that.\n".to_owned(),
        (Refusal::LastPlace(name), _) => {
            format!("Message {name} is in no other area of its user's.  Move it or kill it.\n")
        }
        (Refusal::AreaNotYours(area), _) => format!("Area {area} is not yours.\n"),
        (Refusal::AreaExists(area), _) => format!("There is already an area {area}.\n"),
        (Refusal::NoSuchArea(area), _) => format!("No area {area}.\n"),
        (Refusal::AreaNotEmpty(area), _) => format!("Area {area} is not empty.\n"),
        (Refusal::NotFiledIn(area), _) => {
            format!("Area {area} takes only the messages that belong in it.\n")
        }
        (Refusal::NotMakeable(area), Command::MakeArea(user)) => {
            format!("No area can be made with the name {area}.  A name is like /{user}/SAVED.\n")
        }
        (Refusal::NotMakeable(area), Command::RemoveArea) => {
            format!("Area {area} cannot be removed.\n")
        }
        _ => return Err(store_error(why)),
    })
}

/// Format a user profile for display.
pub(crate) fn format_profile(p: &profile::Profile) -> String {
    format!(
        "Call: {}\nName: {}\nHomeBBS: {}\nQTH: {}\nZIP: {}\n",
        p.call,
        if p.name.is_empty() { "(not set)" } else { &p.name },
        p.homebbs.as_ref().map_or_else(|| "(not set)".to_owned(), |bbs| octets::lossy(bbs)),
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
            known
                .homebbs
                .as_ref()
                .map_or_else(|| "-".to_owned(), |home| octets::lossy(&home.value)),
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
        let result = SendResult::Saved(Some(name("N7LEM/SENT/7")));
        assert_eq!(format_send_result(&result), "Message /N7LEM/SENT/7 saved.\n");
    }

    #[test]
    fn send_held() {
        let result = SendResult::Held(Some(name("N7LEM/SENT/7")));
        assert_eq!(format_send_result(&result), "Message /N7LEM/SENT/7 held for review.\n");
    }

    #[test]
    fn a_message_whose_name_is_not_known_is_still_said_to_be_stored() {
        assert_eq!(format_send_result(&SendResult::Saved(None)), "Message saved.\n");
        assert_eq!(format_send_result(&SendResult::Held(None)), "Message held for review.\n");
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
