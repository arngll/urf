// SPDX-License-Identifier: ISC

use std::fmt;

/// NET/ROM transport opcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::FromRepr)]
#[repr(u8)]
pub enum Opcode {
    /// Datagram (0x00).  It belongs to no circuit; the index and id bytes
    /// name a protocol family and id.
    Datagram = 0x00,
    /// Connect request (0x01).
    ConnectRequest = 0x01,
    /// Connect acknowledge (0x02).
    ConnectAck = 0x02,
    /// Disconnect request (0x03).
    DisconnectRequest = 0x03,
    /// Disconnect acknowledge (0x04).
    DisconnectAck = 0x04,
    /// Information (0x05).
    Information = 0x05,
    /// Information acknowledge (0x06).
    InformationAck = 0x06,
    /// Reset (0x07): the sender has no circuit with the index and id this
    /// names.  Not in the NET/ROM specification: it is Paula's extension,
    /// in G8PZT's Xrouter.  LinBPQ sends it for a frame naming a circuit it
    /// does not have (L4RESET, asmstrucs.h), and so does Linux if
    /// netrom_reset_circuit is set.
    Reset = 0x07,
}

impl fmt::Display for Opcode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Datagram => "datagram",
            Self::ConnectRequest => "connect request",
            Self::ConnectAck => "connect ack",
            Self::DisconnectRequest => "disconnect request",
            Self::DisconnectAck => "disconnect ack",
            Self::Information => "info",
            Self::InformationAck => "info ack",
            Self::Reset => "reset",
        })
    }
}

#[cfg(test)]
mod tests;
