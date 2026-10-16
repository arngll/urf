// SPDX-License-Identifier: ISC

#![no_main]

use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use urf::events::Direction;
use urf::monitor::{Decoder, MonitorFrame};

fuzz_target!(|data: &[u8]| {
    let mut decoder = Decoder::default();
    for (n, raw) in data.split(|&b| b == 0xC0).enumerate() {
        let frame = MonitorFrame {
            port: urf::types::port::Name::parse("1").unwrap(),
            direction: if n % 2 == 0 { Direction::Rx } else { Direction::Tx },
            raw: Bytes::copy_from_slice(raw),
            timestamp: jiff::Timestamp::UNIX_EPOCH,
        };
        let _ = decoder.decode(&frame);
    }
});
