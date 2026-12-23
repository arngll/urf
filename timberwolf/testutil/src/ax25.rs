// SPDX-License-Identifier: ISC

use urf::codec::ax25::Frame;
use urf::types::station;
use urf_protocol::ax25::Pid;

pub fn ui(src: &str, dst: &str, payload: &[u8]) -> Vec<u8> {
    let id = |text: &str| station::Id::parse(text).expect("a callsign");
    Frame::ui(id(dst), id(src), &[], Pid::NoLayer3, payload).encode().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ui_frame_is_the_addresses_shifted_the_control_03_the_pid_f0_and_the_text() {
        assert_eq!(
            ui("N0CALL", "APRS", b"hi"),
            [
                0x82, 0xA0, 0xA4, 0xA6, 0x40, 0x40, 0xE0, 0x9C, 0x60, 0x86, 0x82, 0x98, 0x98, 0x61,
                0x03, 0xF0, b'h', b'i'
            ]
        );
    }

    #[test]
    fn an_ssid_goes_into_the_address_byte() {
        let frame = ui("N0CALL-7", "APRS-1", b"");
        assert_eq!(frame[6], 0xE2);
        assert_eq!(frame[13], 0x6F);
    }
}
