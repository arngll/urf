// SPDX-License-Identifier: ISC

use bytes::Bytes;
use messagesd_client::delivery::{Accepted, Taking};
use messagesd_client::forward::Rejection;
use messagesd_client::message::Handle;
use urf::config::MailFilterConfig;
use urf::mail::Delivery;
use urf::mail::sysop;
use urf::types::message;

fn store() -> Handle {
    messagesd::test_util::served().client.messages
}

fn note(body: &'static [u8]) -> Delivery {
    Delivery {
        msg_type: message::Type::Personal,
        from: "N7LEM".into(),
        dst: urf::test_util::station("VK2DOT", ""),
        bid: message::Bid::new("12_N7LEM"),
        subject: "Offer".into(),
        body: Bytes::from_static(body),
        attachments: Vec::new(),
    }
}

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

#[test]
fn a_message_the_filters_refuse_is_not_stored() {
    let (store, filters) =
        (store(), MailFilterConfig { rej_to: vec!["VK2DOT".into()], ..Default::default() });
    let taking = Taking { store: &store, filters: &filters, sysop: &sysop::Address::Mailbox };
    assert!(matches!(taking.accept(note(b"hi"), None, NOW), Err(Rejection::Filtered)));
    assert_eq!(store.get_header(message::Id(1)).unwrap(), None);
}

#[test]
fn a_message_is_stored_as_text_however_its_bytes_read() {
    let (store, filters) = (store(), MailFilterConfig::default());
    let taking = Taking { store: &store, filters: &filters, sysop: &sysop::Address::Mailbox };
    assert_eq!(
        taking.accept(note(b"caf\xe9"), None, NOW).unwrap(),
        Accepted::Stored(message::Id(1))
    );
    assert_eq!(store.read_body(message::Id(1)).unwrap(), "caf\u{fffd}");
}

#[test]
fn a_hold_the_filters_or_the_caller_name_holds_it_and_tells_the_sysop_why() {
    let words = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    for (filters, also, body, why) in [
        (&words, Some(sysop::Hold::Looping), &b"spam"[..], "a hold filter matched"),
        (&MailFilterConfig::default(), Some(sysop::Hold::Looping), &b"hi"[..], "it may be looping"),
    ] {
        let store = store();
        let taking = Taking { store: &store, filters, sysop: &sysop::Address::Mailbox };
        let body = Bytes::copy_from_slice(body);
        let held = taking.accept(Delivery { body, ..note(b"") }, also, NOW).unwrap();
        assert_eq!(held, Accepted::Held(message::Id(1)));
        assert!(store.get_header(message::Id(1)).unwrap().unwrap().held);
        assert_eq!(
            store.read_body(message::Id(2)).unwrap(),
            format!("Held message 1: {why}\nFrom N7LEM to VK2DOT: Offer\n")
        );
    }
}
