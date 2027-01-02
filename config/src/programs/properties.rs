// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_absolute_helper_directory_parses_back(suffix in "(?s:.*)") {
        let directory = format!("/{suffix}");
        let helpers = Helpers(directory.as_str().into());
        prop_assert_eq!(helpers.directory(), directory.as_str());
        prop_assert_eq!(Helpers::parse(helpers.directory()), Ok(helpers));
    }

    #[test]
    fn only_absolute_helper_directories_are_accepted(text in "(?s:.*)") {
        prop_assert_eq!(Helpers::parse(&text).is_ok(), Path::new(&text).is_absolute());
    }
}
