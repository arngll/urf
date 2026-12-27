// SPDX-License-Identifier: ISC

use bstr::BString;
use urf::station::testing::{id, who};
use urf_mail::message::testing::{NOW, header};

use super::*;

fn personal(from: &str, to: &str, subject: &str) -> Header {
    header(1, Type::Personal, from, to, subject, NOW)
}

fn text(from: &str, subject: &str) -> BString {
    Notice::of(&personal(from, "KZ2X", subject), &id("N7LEM")).unwrap().text
}

#[test]
fn a_notice_is_for_the_addressee_and_names_the_sender_and_the_subject() {
    let notice = Notice::of(&personal("VK2DOT", "KZ2X", "Lunch"), &id("N7LEM-10")).unwrap();
    assert_eq!(notice.user, who("KZ2X"));
    assert_eq!(notice.text, "\n*** N7LEM-10: new message from VK2DOT: Lunch\n");
}

#[test]
fn a_line_of_80_columns_is_whole_and_a_longer_one_is_cut_to_80() {
    let fits = "a".repeat(44);
    assert_eq!(
        text("VK2DOT", &fits),
        "\n*** N7LEM: new message from VK2DOT: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n"
    );
    assert_eq!(
        text("VK2DOT", &format!("{fits}a")),
        "\n*** N7LEM: new message from VK2DOT: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa...\n"
    );
}

#[test]
fn a_subject_with_control_characters_stays_on_one_line_and_sends_none_of_them() {
    assert_eq!(
        text("VK2DOT", "Lunch\r\n\u{1b}[2Jcaf\u{e9}\u{7}"),
        "\n*** N7LEM: new message from VK2DOT: Lunch   [2Jcaf\u{e9} \n"
    );
}

#[test]
fn a_notice_has_the_octets_of_the_subject_and_is_cut_between_them() {
    let of = |subject: &[u8]| {
        let header = Header { subject: subject.into(), ..personal("VK2DOT", "KZ2X", "") };
        Notice::of(&header, &id("N7LEM")).unwrap().text
    };
    assert_eq!(of(b"Tr\xE8s bien"), b"\n*** N7LEM: new message from VK2DOT: Tr\xE8s bien\n");
    let begun = b"\n*** N7LEM: new message from VK2DOT: ";
    assert_eq!(of(&[0xE8; 44]), [&begun[..], &[0xE8; 44], b"\n"].concat());
    assert_eq!(of(&[0xE8; 45]), [&begun[..], &[0xE8; 41], b"...\n"].concat());
}

#[test]
fn a_message_that_has_been_read_or_killed_or_is_to_no_callsign_has_no_notice() {
    let lunch = personal("VK2DOT", "KZ2X", "Lunch");
    let read = Header { read_at: Some(NOW), ..lunch.clone() };
    let killed = Header { killed: true, ..lunch };
    let nobody = personal("VK2DOT", "KZ2X-3", "Lunch");
    for header in [read, killed, nobody] {
        assert!(Notice::of(&header, &id("N7LEM")).is_none(), "{header:?}");
    }
}
