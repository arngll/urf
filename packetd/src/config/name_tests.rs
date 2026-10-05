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

#[test]
fn a_bounded_value_out_of_its_range_names_the_field_and_the_range() {
    let out = |field, value, range| {
        ConfigError::OutOfRange {
            node: "port".to_owned(),
            field,
            value,
            range,
        }
        .to_string()
    };
    fn said<T>(result: Result<T, ConfigError>) -> Result<T, String> {
        result.map_err(|e| e.to_string())
    }
    assert_eq!(
        said(to_quality(0, "port", "quality")),
        Err(out("quality", 0, "1..=255"))
    );
    assert_eq!(said(to_quality(255, "port", "quality")), Ok(Quality::MAX));
    assert_eq!(
        said(to_u8(256, "port", "n2")),
        Err(out("n2", 256, "0..=255"))
    );
    assert_eq!(
        said(to_nonzero_u16(0, "port", "paclen")),
        Err(out("paclen", 0, "1..=65535"))
    );
    assert_eq!(
        said(to_u16(-1, "port", "t1")),
        Err(out("t1", -1, "0..=65535"))
    );
    assert_eq!(
        said(to_usize(-1, "port", "depth")),
        Err(out("depth", -1, "0..=usize::MAX"))
    );
    assert_eq!(said(to_usize(7, "port", "depth")), Ok(7));
}
