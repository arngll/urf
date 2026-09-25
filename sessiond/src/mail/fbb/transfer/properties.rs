// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

#[test]
#[ignore]
fn seven_digit_restart_is_rejected() {
    let body = vec![0; 1_000_000];
    assert_eq!(
        encode("", &body, 1_000_000).map_err(|error| error.to_string()),
        Err("restart offset 1000000 exceeds six decimal digits".to_owned())
    );
}

#[test]
#[ignore]
fn nul_title_is_rejected() {
    assert_eq!(
        encode("a\0b", b"", 0).map_err(|error| error.to_string()),
        Err("transfer title contains NUL".to_owned())
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn transfer_round_trip(
        title in "[ -~]{0,247}",
        body in prop::collection::vec(any::<u8>(), 0..4096),
        position in any::<usize>(),
    ) {
        let offset = position % (body.len() + 1);
        let encoded = encode(&title, &body, offset).unwrap();
        let expected = Body { title, body: body[offset..].to_vec(), restart: offset };
        prop_assert_eq!(decode(&encoded), Ok((expected, encoded.len())));
    }

    #[test]
    #[ignore]
    fn transfer_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode(&input);
    }
}
