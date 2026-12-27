// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

#[test]
fn seven_digit_restart_is_rejected() {
    let body = vec![0; 1_000_000];
    assert_eq!(
        encode(&"".into(), &body, 1_000_000).map_err(|error| error.to_string()),
        Err("restart offset 1000000 exceeds six decimal digits".to_owned())
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn transfer_round_trip(
        title in prop::collection::vec(prop_oneof![0x20u8..0x7f, 0x80u8..], 0..=247),
        body in prop::collection::vec(any::<u8>(), 0..4096),
        position in any::<usize>(),
    ) {
        let (offset, sent) = match position % (body.len() + 1) {
            0..6 => (0, body.clone()),
            offset => (offset, [&body[..6], &body[offset..]].concat()),
        };
        let title = message::Subject::from(title);
        let encoded = encode(&title, &body, offset).unwrap();
        let expected = Body { title, body: sent, restart: offset };
        prop_assert_eq!(decode(&encoded), Ok((expected, encoded.len())));
    }

    #[test]
    fn transfer_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode(&input);
    }
}
