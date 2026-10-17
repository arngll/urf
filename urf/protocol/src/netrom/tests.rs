// SPDX-License-Identifier: ISC

use super::Opcode;

#[test]
fn an_opcode_is_its_low_nibble_and_says_what_it_does() {
    for (byte, opcode, said) in [
        (0x00, Opcode::Datagram, "datagram"),
        (0x01, Opcode::ConnectRequest, "connect request"),
        (0x02, Opcode::ConnectAck, "connect ack"),
        (0x03, Opcode::DisconnectRequest, "disconnect request"),
        (0x04, Opcode::DisconnectAck, "disconnect ack"),
        (0x05, Opcode::Information, "info"),
        (0x06, Opcode::InformationAck, "info ack"),
        (0x07, Opcode::Reset, "reset"),
    ] {
        assert_eq!(Opcode::from_repr(byte), Some(opcode));
        assert_eq!(opcode as u8, byte);
        assert_eq!(opcode.to_string(), said);
    }
    assert_eq!(Opcode::from_repr(0x08), None);
}
