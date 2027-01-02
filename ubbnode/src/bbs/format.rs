// SPDX-License-Identifier: ISC

//! Text formatting for BBS output.
//!
//! These functions render structured data from messagesd and userd
//! into text suitable for an interactive terminal session.

use bstr::{BString, ByteSlice};
use messagesd_client::message::{MessageContent, Sequence};
use messagesd_client::{Error, Refusal};
use urf::station;
use urf_mail::{message, octets};
use userd_client::profile;

use super::SendResult;
use super::commands::store_error;
use super::session::ServiceError;
use crate::definitions::Diagnostic;
use messagesd_client::delivery::Unsent;

pub(super) fn said_of(name: &message::Name, said: &str) -> BString {
    octets::between("Message ", name.to_bstring(), &format!(" {said}\n"))
}

pub(super) fn said_of_area(area: &message::Area, said: &str) -> BString {
    octets::between("Area ", area.path(), &format!(" {said}\n"))
}

/// Format a read message (header + body) as text.
pub(crate) fn format_message(content: &MessageContent) -> BString {
    let MessageContent { name, header, body } = content;
    let columns = header.dst.columns();
    let at = if columns.at.is_empty() {
        BString::default()
    } else {
        octets::between(" @ ", &columns.at, "")
    };
    let files = header.attachments.iter().zip(1..).map(|(file, n)| {
        let kind = format!(" ({}, {} bytes)\n", file.content_type, file.size);
        octets::between(&format!("  {n}. "), &*file.name, &kind)
    });
    let mut out = bstr::concat([
        said_of(name, &format!("{} {}", header.msg_type, header.status())),
        octets::between("From: ", header.from.to_bstring(), "\n"),
        octets::between("To: ", &columns.to, ""),
        octets::between("", at, "\n"),
        octets::between("Subject: ", &*header.subject, "\n\n"),
        octets::between("", body, "\n"),
    ]);
    if !header.attachments.is_empty() {
        out.extend_from_slice(b"\nAttachments:\n");
        out.extend(files.flat_map(Vec::from));
    }
    out.into()
}

pub(crate) fn format_sequences(sequences: &[Sequence]) -> BString {
    if sequences.is_empty() {
        return "No sequences.\n".into();
    }
    let line = |Sequence { area, name, members }: &Sequence| {
        let area = octets::padded(area.path().as_bstr(), 12);
        octets::between("", area, &format!(" {name:<10} {members:>5}\n"))
    };
    bstr::concat(sequences.iter().map(line)).into()
}

/// Format the result of a send operation.
pub(crate) fn format_send_result(result: &SendResult) -> BString {
    match result {
        SendResult::Saved(Some(name)) => said_of(name, "saved."),
        SendResult::Saved(None) => "Message saved.\n".into(),
        SendResult::Held(Some(name)) => said_of(name, "held for review."),
        SendResult::Held(None) => "Message held for review.\n".into(),
        SendResult::Rejected => "Message rejected by filter.\n".into(),
        SendResult::Unsent(why) => unsent(why),
    }
}

fn unsent(why: &Unsent) -> BString {
    format!("*** {why}\n").into()
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Command<'a> {
    Read,
    Send,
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

pub(super) fn not_found(message: impl AsRef<[u8]>) -> BString {
    octets::between("Message ", message, " not found.\n")
}

pub(super) fn unread(why: &ServiceError, command: Command<'_>) -> Result<BString, Diagnostic> {
    match why {
        ServiceError::Killed(name) => Ok(said_of(name, "has been killed.")),
        ServiceError::Unsent(why) => Ok(unsent(why)),
        ServiceError::Messagesd(why) => refused(why, command),
    }
}

pub(super) fn refused(why: &Error, command: Command<'_>) -> Result<BString, Diagnostic> {
    let Error::Refused(refusal) = why else { return Err(store_error(why)) };
    Ok(match (refusal, command) {
        (Refusal::NotFound(id), _) => not_found(format!("#{id}")),
        (Refusal::NoneAt(name), _) => not_found(name.to_bstring()),
        (Refusal::NotYours(_), Command::Read | Command::Traffic(_)) => {
            "Not authorized to read this message.\n".into()
        }
        (Refusal::NotYours(_), Command::Reply | Command::Copy | Command::Download) => {
            "That message is not yours.\n".into()
        }
        (Refusal::NotYours(_), Command::Kill) => "Not authorized to kill this message.\n".into(),
        (Refusal::NotYours(_), Command::Unkill) => {
            "Not authorized to restore this message.\n".into()
        }
        (Refusal::NotYours(_), Command::Hold(_) | Command::Unhold(_)) => {
            "Not authorized to hold or release this message.\n".into()
        }
        (Refusal::NotYours(_), Command::File) => "Not authorized to file this message.\n".into(),
        (Refusal::WrongState(_), Command::Hold(name)) => said_of(name, "was already held"),
        (Refusal::WrongState(_), Command::Unhold(name)) => said_of(name, "was not held"),
        (Refusal::Radiogram { why, .. }, Command::Traffic(name)) => {
            said_of(name, &format!("{why}."))
        }
        (Refusal::NotAHandler, _) => "Only a traffic handler can do that.\n".into(),
        (Refusal::LastPlace(name), _) => {
            said_of(name, "is in no other area of its user's.  Move it or kill it.")
        }
        (Refusal::AreaNotYours(area), _) => said_of_area(area, "is not yours."),
        (Refusal::AreaExists(area), _) => {
            octets::between("There is already an area ", area.path(), ".\n")
        }
        (Refusal::NoSuchArea(area), _) => octets::between("No area ", area.path(), ".\n"),
        (Refusal::AreaNotEmpty(area), _) => said_of_area(area, "is not empty."),
        (Refusal::NotFiledIn(area), _) => {
            said_of_area(area, "takes only the messages that belong in it.")
        }
        (Refusal::NotMakeable(area), Command::MakeArea(user)) => {
            let instead = format!(".  A name is like /{user}/SAVED.\n");
            octets::between("No area can be made with the name ", area.path(), &instead)
        }
        (Refusal::NotMakeable(area), Command::RemoveArea) => {
            said_of_area(area, "cannot be removed.")
        }
        _ => return Err(store_error(why)),
    })
}

/// Format a user profile for display.
pub(crate) fn format_profile(p: &profile::Profile) -> BString {
    let line = |label: &str, text: &[u8]| {
        let text = if text.is_empty() { b"(not set)" } else { text };
        octets::between(&format!("{label}: "), text, "\n")
    };
    bstr::concat([
        line("Call", p.call.as_str().as_bytes()),
        line("Name", &p.name),
        line("HomeBBS", p.homebbs.as_deref().unwrap_or_default()),
        line("Hier", p.hier.as_deref().unwrap_or_default()),
        line("QTH", &p.qth),
        line("ZIP", &p.zip),
    ])
    .into()
}

pub(crate) fn format_known(found: &[profile::Known]) -> BString {
    use userd_client::profile::Said;

    fn said<T>(field: Option<&Said<T>>) -> &[u8]
    where
        T: AsRef<[u8]>,
    {
        field.map_or(b"-", |said| said.value.as_ref())
    }
    let line = |known: &profile::Known| {
        let columns = [
            (known.call.as_str().as_bytes(), 10),
            (said(known.name.as_ref()), 16),
            (known.homebbs.as_ref().map_or(b"-", |home| &home.value[..]), 16),
            (said(known.qth.as_ref()), 16),
        ];
        let columns = columns.map(|(text, width)| octets::padded(text.as_bstr(), width));
        let columns = bstr::join(" ", columns.iter().chain([&said(known.zip.as_ref()).into()]));
        let hier = known
            .hier
            .as_deref()
            .map(|hier| octets::between("           Hier: ", hier, "\n"))
            .unwrap_or_default();
        bstr::concat([octets::between("", columns, "\n"), hier])
    };
    let headings = "Callsign   Name             Home BBS         QTH              Zip\n";
    bstr::concat(std::iter::once(headings.into()).chain(found.iter().map(line))).into()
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
        assert_eq!(by_name, Ok("Message /K1ABC/7 not found.\n".into()));
        let by_serial = said(Refusal::NotFound(message::Id(1234)));
        assert_eq!(by_serial, Ok("Message #1234 not found.\n".into()));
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
            format_send_result(&SendResult::Unsent(Unsent::NoGateway)),
            "*** Internet mail is not configured on this BBS\n"
        );
    }

    #[test]
    fn a_message_in_the_wrong_state_is_said_to_be_held_or_not_by_the_command_given() {
        let nine = name("N7LEM/9");
        let said = |command| refused(&Refusal::WrongState(message::Id(9)).into(), command);
        let hold = said(Command::Hold(&nine));
        assert_eq!(hold, Ok("Message /N7LEM/9 was already held\n".into()));
        let release = said(Command::Unhold(&nine));
        assert_eq!(release, Ok("Message /N7LEM/9 was not held\n".into()));
    }

    #[test]
    fn a_refusal_that_no_command_explains_is_a_system_error() {
        let why = Refusal::DuplicateBid(message::Bid::new("SAME").unwrap()).into();
        assert_eq!(
            refused(&why, Command::Copy).unwrap_err().to_bstring(),
            "*** BBS: system error, please try again"
        );
    }
}
