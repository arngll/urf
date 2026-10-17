// SPDX-License-Identifier: ISC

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

#[test]
fn the_channels_listed_are_named_with_the_device_they_are_on() {
    let listed = channel_list(["2m".to_owned(), "70cm".to_owned()], "udp").into_inner();
    let channel = |name: &str| modem::ChannelInfo {
        channel: name.to_owned(),
        audio_device: "udp".to_owned(),
        sample_rate: 0,
        modulations: vec![],
        framing: vec![],
    };
    assert_eq!(
        listed,
        modem::ListChannelsResponse { channels: vec![channel("2m"), channel("70cm")] }
    );
}

#[test]
fn a_channel_nobody_serves_is_not_found_by_name() {
    let status = no_channel("6m");
    assert_eq!(status.code(), tonic::Code::NotFound);
    assert_eq!(status.message(), "unknown channel: '6m'");
}

#[test]
fn a_modem_with_no_statistics_says_so() {
    let status = no_statistics().unwrap_err();
    assert_eq!(status.code(), tonic::Code::Unimplemented);
    assert_eq!(status.message(), "this modem keeps no statistics");
}
