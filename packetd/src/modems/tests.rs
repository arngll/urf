// SPDX-License-Identifier: MIT

use super::*;

#[test]
fn a_named_argument_is_a_name_and_a_value_or_says_what_is_wrong() {
    assert_eq!(
        named::<u64>("2m=40", "channel=ms", "a number of milliseconds"),
        Ok(("2m".to_owned(), 40))
    );
    assert_eq!(
        named::<u64>("2m", "channel=ms", "a number of milliseconds"),
        Err("'2m' is not channel=ms".to_owned())
    );
    assert_eq!(
        named::<u64>("=40", "channel=ms", "a number of milliseconds"),
        Err("'=40' has no name before the =".to_owned())
    );
    assert_eq!(
        named::<u64>("2m=soon", "channel=ms", "a number of milliseconds"),
        Err("'soon' is not a number of milliseconds: invalid digit found in string".to_owned())
    );
}
