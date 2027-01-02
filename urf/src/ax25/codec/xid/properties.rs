// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_window_names_only_the_receive_window(window in any::<u8>()) {
        let group = [0x82, 0x80, 0, 3, 8, 1, window];
        prop_assert_eq!(Named::parse(&group).ok(), Some(Named {
            window_size_rx: Some(window), ..Named::default()
        }));
    }

    #[test]
    fn any_group_names_parameters_or_is_refused(bytes in any::<Vec<u8>>()) {
        let _ = Named::parse(&bytes);
    }
}
