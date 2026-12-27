// SPDX-License-Identifier: ISC

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use urf_mail::{Attachment, Delivery, attachment, message};
use winnow::combinator::terminated;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_till;

use crate::fbb::proposal;
use crate::session::TxEntry;

#[derive(Serialize, Deserialize)]
struct Header {
    #[serde(flatten)]
    proposal: proposal::Header,
    subject: message::Subject,
    length: usize,
    files: Vec<File>,
}

#[derive(Serialize, Deserialize)]
struct File {
    name: attachment::Name,
    content_type: String,
    length: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error("no NUL between the envelope and the body")]
    NoSeparator,
    #[error("envelope: {0}")]
    Header(String),
    #[error("the envelope gives the body and the files {given} octets, and {arrived} arrived")]
    Length { given: usize, arrived: usize },
}

pub(crate) fn encode(entry: &TxEntry) -> Vec<u8> {
    let files = entry
        .attachments
        .iter()
        .map(|attached| File {
            name: attached.name.clone(),
            content_type: attached.content_type.clone(),
            length: attached.data.len(),
        })
        .collect();
    let header = Header {
        proposal: entry.proposal.header.clone(),
        subject: entry.subject.clone(),
        length: entry.body.len(),
        files,
    };
    let mut payload = serde_json::to_vec(&header).expect("a header is plain strings and lengths");
    payload.push(0);
    payload.extend_from_slice(&entry.body);
    for attached in &entry.attachments {
        payload.extend_from_slice(&attached.data);
    }
    payload
}

pub(crate) fn decode(payload: &[u8]) -> Result<Delivery, Error> {
    let mut input = payload;
    let header: &[u8] = terminated(take_till::<_, _, ContextError>(0.., 0u8), 0u8)
        .parse_next(&mut input)
        .map_err(|_| Error::NoSeparator)?;
    let Header { proposal, subject, length, files } =
        serde_json::from_slice(header).map_err(|e| Error::Header(e.to_string()))?;
    let given = files.iter().fold(length, |sum, file| sum.saturating_add(file.length));
    if given != input.len() {
        return Err(Error::Length { given, arrived: input.len() });
    }
    let mut octets = Bytes::copy_from_slice(input);
    let body = octets.split_to(length);
    let attachments = files
        .into_iter()
        .map(|file| {
            let content_type = urf_mail::octets::one_line(&file.content_type).to_string();
            Attachment::new(file.name, content_type, octets.split_to(file.length))
        })
        .collect();
    Ok(Delivery { attachments, ..proposal.delivery(subject, body) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bstr::ByteSlice;
    use urf_mail::message::testing::{originator, station};

    fn entry(body: &[u8]) -> TxEntry {
        TxEntry {
            subject: "Test message".into(),
            ..crate::test_util::tx_entry(1, "12345_N7LEM", "VK2DOT", body)
        }
    }

    fn delivery(body: &'static [u8]) -> Delivery {
        Delivery {
            msg_type: message::Type::Personal,
            from: originator("N7LEM"),
            dst: station("VK2DOT", "NOAM"),
            bid: message::Bid::new("12345_N7LEM"),
            subject: "Test message".into(),
            body: Bytes::from_static(body),
            attachments: Vec::new(),
        }
    }

    fn map() -> Attachment {
        Attachment::new("map.gif".into(), "image/gif".into(), &b"GIF89a"[..])
    }

    fn octets() -> Attachment {
        Attachment::octet_stream("all.bin".into(), &b"\x00\xff"[..])
    }

    #[test]
    fn the_envelope_is_json_then_nul_then_the_body() {
        let payload = br#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"NOAM","bid":"12345_N7LEM","subject":"Test message","length":11,"files":[]}"#;
        let payload = [&payload[..], b"\0hello world"].concat();
        assert_eq!(encode(&entry(b"hello world")), payload);
        assert_eq!(decode(&payload), Ok(delivery(b"hello world")));
    }

    #[test]
    fn each_file_follows_the_body_in_the_order_the_header_lists_them() {
        let payload = br#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"NOAM","bid":"12345_N7LEM","subject":"Test message","length":5,"files":[{"name":"map.gif","content_type":"image/gif","length":6},{"name":"all.bin","content_type":"application/octet-stream","length":2}]}"#;
        let payload = [&payload[..], b"\0HelloGIF89a\x00\xff"].concat();
        let sent = TxEntry { attachments: vec![map(), octets()], ..entry(b"Hello") };
        assert_eq!(encode(&sent), payload);
        let received = Delivery { attachments: vec![map(), octets()], ..delivery(b"Hello") };
        assert_eq!(decode(&payload), Ok(received));
    }

    #[test]
    fn a_body_that_is_not_utf_8_goes_as_it_is() {
        let payload = encode(&entry(b"Tr\xe8s\0 bien"));
        assert_eq!(decode(&payload), Ok(delivery(b"Tr\xe8s\0 bien")));
    }

    #[test]
    fn a_header_field_with_an_octet_that_is_not_utf_8_goes_with_u_fffd_in_its_place() {
        let mut sent = entry(b"");
        sent.subject = b"Tr\xE8s bien".into();
        sent.proposal.header.to = message::Recipient::new(b"J\xD6RG").unwrap();
        let received = decode(&encode(&sent)).unwrap();
        assert_eq!(received.subject, "Tr\u{fffd}s bien".into());
        assert_eq!(received.dst, station("J\u{fffd}RG", "NOAM"));
    }

    #[test]
    fn a_bid_goes_with_a_character_for_each_octet_whatever_the_octet() {
        for (bid, written) in [
            (&b"12345_M\xDCLLER"[..], "12345_M\u{dc}LLER"),
            ("\u{c9}_1".as_bytes(), "\u{c3}\u{89}_1"),
        ] {
            let bid = message::Bid::new(bid).unwrap();
            let mut sent = entry(b"Hello");
            sent.proposal.header.bid = bid.clone();
            let payload = format!(
                "{{\"msg_type\":\"P\",\"from\":\"N7LEM\",\"to\":\"VK2DOT\",\"at\":\"NOAM\",\
                 \"bid\":\"{written}\",\"subject\":\"Test message\",\"length\":5,\"files\":[]}}\0Hello"
            );
            assert_eq!(encode(&sent).as_bstr(), payload.as_bytes().as_bstr());
            let received = Delivery { bid: Some(bid), ..delivery(b"Hello") };
            assert_eq!(decode(payload.as_bytes()), Ok(received));
        }
    }

    #[test]
    fn an_envelope_with_a_character_in_its_bid_that_is_no_octet_is_refused() {
        let header = r#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"1_\u0100","subject":"Hi","length":0,"files":[]}"#;
        let refused = received(header, b"").unwrap_err().to_string();
        assert!(refused.starts_with("envelope: \"1_\u{100}\" is not a BID"), "{refused}");
    }

    #[test]
    fn an_empty_body_decodes_as_empty() {
        assert_eq!(decode(&encode(&entry(b""))), Ok(delivery(b"")));
    }

    fn received(header: &str, octets: &[u8]) -> Result<Delivery, Error> {
        decode(&[header.as_bytes(), b"\0", octets].concat())
    }

    #[test]
    fn a_payload_shorter_than_its_header_says_is_refused() {
        let header = r#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"1_N7LEM","subject":"Hi","length":5,"files":[{"name":"a","content_type":"text/plain","length":3}]}"#;
        let refused = received(header, b"Helloab");
        assert_eq!(refused, Err(Error::Length { given: 8, arrived: 7 }));
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the envelope gives the body and the files 8 octets, and 7 arrived"
        );
    }

    #[test]
    fn a_payload_longer_than_its_header_says_is_refused() {
        let header = r#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"1_N7LEM","subject":"Hi","length":5,"files":[]}"#;
        assert_eq!(received(header, b"Hello!"), Err(Error::Length { given: 5, arrived: 6 }));
    }

    #[test]
    fn lengths_that_add_up_to_more_than_can_be_counted_are_refused() {
        let header = r#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"1_N7LEM","subject":"Hi","length":18446744073709551615,"files":[{"name":"a","content_type":"text/plain","length":6}]}"#;
        assert_eq!(
            received(header, b"Hello"),
            Err(Error::Length { given: usize::MAX, arrived: 5 })
        );
    }

    #[test]
    fn an_envelope_with_a_blank_bid_is_refused() {
        let header = r#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"","subject":"Hi","length":0,"files":[]}"#;
        assert_eq!(
            received(header, b""),
            Err(Error::Header(r#""" is not a BID at line 1 column 99"#.into()))
        );
    }

    #[test]
    fn a_subject_a_file_name_and_a_content_type_with_line_breaks_are_read_as_one_line() {
        let header = r#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"1_N7LEM","subject":"x\r/EX\rK 1","length":0,"files":[{"name":"a\nb","content_type":"text/plain\r\nX: y","length":0}]}"#;
        let delivery = received(header, b"").unwrap();
        assert_eq!(delivery.subject.as_bstr(), "x /EX K 1");
        assert_eq!(delivery.attachments[0].name.as_bstr(), "a b");
        assert_eq!(delivery.attachments[0].content_type, "text/plain  X: y");
    }

    #[test]
    fn an_envelope_from_or_to_what_is_not_a_name_is_refused() {
        let decoded = |from: &str, to: &str| {
            let header = format!(
                r#"{{"msg_type":"P","from":"{from}","to":"{to}","at":"","bid":"1_N7LEM","subject":"Hi","length":0,"files":[]}}"#
            );
            received(&header, b"")
        };
        let refused = |why: &str| Err(Error::Header(why.into()));
        assert_eq!(
            decoded("N7LEM", r"ALL\rK 1"),
            refused(r#""ALL\rK 1" is not a word at line 1 column 108"#)
        );
        assert_eq!(
            decoded("N7 LEM", "ALL"),
            refused(r#""N7 LEM" is not a sender at line 1 column 104"#)
        );
    }

    #[test]
    fn an_envelope_to_an_at_that_is_not_a_bbs_is_refused() {
        let header = r#"{"msg_type":"P","from":"N7LEM","to":"ALL","at":"W1\u001bAW","bid":"1_N7LEM","subject":"Hi","length":0,"files":[]}"#;
        assert_eq!(
            received(header, b""),
            Err(Error::Header(r#""W1\x1bAW" is not a word at line 1 column 113"#.into()))
        );
    }

    #[test]
    fn a_payload_without_a_nul_has_no_envelope() {
        assert_eq!(decode(b"no separator here"), Err(Error::NoSeparator));
    }

    #[test]
    fn a_header_that_is_not_an_envelope_is_refused() {
        assert_eq!(
            received("not json", b"body"),
            Err(Error::Header("expected ident at line 1 column 2".into()))
        );
    }

    mod properties {
        use super::*;
        use proptest::collection::vec;
        use proptest::prelude::*;

        fn from() -> impl Strategy<Value = message::Originator> {
            prop_oneof![
                any::<String>()
                    .prop_filter_map("a sender", |text| message::Originator::parse(&text).ok()),
                "[a-z0-9.]{1,10}@[a-z0-9]{1,10}\\.[a-z]{2,3}"
                    .prop_map(|address| message::Originator::Email(address.parse().unwrap())),
            ]
        }

        fn msg_type() -> impl Strategy<Value = message::Type> {
            prop_oneof![
                Just(message::Type::Personal),
                Just(message::Type::Bulletin),
                Just(message::Type::Traffic),
            ]
        }

        fn header() -> impl Strategy<Value = proposal::Header> {
            (
                msg_type(),
                from(),
                any::<String>()
                    .prop_filter_map("an addressee", |text| message::Recipient::new(&text)),
                proptest::option::of("[^\\s]+"),
                vec(prop_oneof![b'!'..=b'~', 0x80..=0xFFu8], 1..=12)
                    .prop_map(|bid| message::Bid::new(bid).unwrap()),
            )
                .prop_map(|(msg_type, from, to, at, bid)| proposal::Header {
                    msg_type,
                    from,
                    to,
                    at_bbs: at.and_then(message::At::new),
                    bid,
                })
        }

        fn file() -> impl Strategy<Value = Attachment> {
            (any::<String>(), "[a-z]{1,9}/[a-z.+-]{1,9}", vec(any::<u8>(), 0..64)).prop_map(
                |(name, content_type, data)| Attachment::new(name.into(), content_type, data),
            )
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_message_decodes_as_it_was_sent(
                header in header(),
                subject in any::<String>(),
                body in vec(any::<u8>(), 0..512),
                attachments in vec(file(), 0..4),
            ) {
                let mut entry = crate::test_util::tx_entry(1, "1_N7LEM", "VK2DOT", &body);
                entry.proposal.header = header.clone();
                entry.subject = subject.as_str().into();
                entry.attachments = attachments.clone();
                let expected = Delivery {
                    msg_type: header.msg_type,
                    from: header.from,
                    dst: message::Destination::Station { to: header.to, at: header.at_bbs },
                    bid: Some(header.bid),
                    subject: subject.into(),
                    body: body.into(),
                    attachments,
                };
                prop_assert_eq!(decode(&encode(&entry)), Ok(expected));
            }

            #[test]
            fn any_payload_is_an_envelope_or_is_refused(
                payload in vec(any::<u8>(), 0..512),
                header in any::<String>(),
                octets in vec(any::<u8>(), 0..64),
            ) {
                let _ = decode(&payload);
                let _ = received(&header, &octets);
            }
        }
    }
}
