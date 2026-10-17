// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_modem_name_and_a_channel_name_are_the_operators_words_and_not_each_other() {
    let modem = ModemName::from("tw0");
    let channel = ChannelName::from("2m".to_string());
    assert_eq!(modem, "tw0");
    assert_eq!(channel.to_string(), "2m");
    assert_eq!(&*channel, "2m");
    assert_eq!(channel.shared(), std::sync::Arc::from("2m"));
}
