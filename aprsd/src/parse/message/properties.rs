// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn any_octets_are_a_message_or_are_refused(data in any::<Vec<u8>>()) {
        let _ = parse_message(&data);
    }

    #[test]
    fn a_message_keeps_its_number_and_reply(
        addressee in "[A-Z0-9-]{1,9}", text in crate::strategy::text_without(b'{'), number in "[a-zA-Z0-9]{1,5}",
        reply in prop::option::of("[a-zA-Z0-9]{0,5}"),
    ) {
        let identifier = match &reply {
            Some(answer) => format!("{number}}}{answer}"),
            None => number,
        };
        let wire = [format!("{addressee:<9}:").as_bytes(), &text[..], b"{", identifier.as_bytes()].concat();
        let expected = Message { addressee, text, identifier: Some(identifier), reply_ack: reply.filter(|s| !s.is_empty()) };
        prop_assert_eq!(parse_message(&wire).ok(), Some(Payload::Message(expected)));
    }

    #[test]
    fn answers_identify_the_message(addressee in "[A-Z0-9-]{1,9}", number in "[a-zA-Z0-9]{1,5}", ack in any::<bool>()) {
        let answer = if ack { "ack" } else { "rej" };
        let wire = format!("{addressee:<9}:{answer}{number}");
        let expected = if ack {
            Payload::MessageAck { addressee, msg_no: number }
        } else {
            Payload::MessageRej { addressee, msg_no: number }
        };
        prop_assert_eq!(parse_message(wire.as_bytes()).ok(), Some(expected));
    }
}
