// SPDX-License-Identifier: ISC

#![no_main]

use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use protocol::ax25::frame::Pid;
use protocol::ax25::segment::SegmentSession;

fuzz_target!(|data: &[u8]| {
    let mut session = SegmentSession::new();
    let mut input = data;
    while let [pid, len, rest @ ..] = input {
        let (info, next) = rest.split_at(usize::from(*len).min(rest.len()));
        let result = session.reassemble_inbound(Pid::from_byte(*pid), Bytes::copy_from_slice(info));
        let _ = format!("{result:?}");
        input = next;
    }
});
