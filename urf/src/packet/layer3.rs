// SPDX-License-Identifier: ISC

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layer3 {
    Netrom(netrom::Packet),
    Rose(rose::Packet),
    Ip(crate::types::ip::Header),
    Arp(crate::types::arp::Packet),
}

pub mod netrom {
    use bytes::Bytes;
    use urf_protocol::netrom::Opcode;

    use crate::types::netrom::Alias;
    use crate::types::netrom::routing::Quality;
    use crate::types::station;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Packet {
        pub origin: station::Id,
        pub destination: station::Id,
        pub ttl: u8,
        pub body: Body,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Body {
        Transport(Transport),
        Nodes(Nodes),
        Other(Bytes),
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Transport {
        pub index: u8,
        pub id: u8,
        pub tx: u8,
        pub rx: u8,
        pub opcode: Opcode,
        pub choke: bool,
        pub nak: bool,
        pub more: bool,
        pub detail: Option<Detail>,
        pub info: Bytes,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Detail {
        ConnectRequest { window: u8, user: station::Id, node: station::Id },
        ConnectAck { window: u8 },
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Nodes {
        pub sender: Alias,
        pub entries: Vec<Entry>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Entry {
        pub node: station::Id,
        pub alias: Alias,
        pub neighbor: station::Id,
        pub quality: Option<Quality>,
    }
}

pub mod rose {
    use std::fmt;

    use bytes::Bytes;

    use crate::types::rose::Address;
    use crate::types::station;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Packet {
        pub lci: u16,
        pub kind: Kind,
        pub calling: Option<Station>,
        pub called: Option<Station>,
        pub cleared: Option<Cleared>,
        pub data: Bytes,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        CallRequest,
        CallAccepted,
        ClearRequest,
        ClearConfirmation,
        Data,
        Rr,
        Rnr,
        ResetRequest,
        ResetConfirmation,
        RestartRequest,
        RestartConfirmation,
        Diagnostic,
    }

    impl fmt::Display for Kind {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(match self {
                Self::CallRequest => "call request",
                Self::CallAccepted => "call accepted",
                Self::ClearRequest => "clear request",
                Self::ClearConfirmation => "clear confirmation",
                Self::Data => "data",
                Self::Rr => "RR",
                Self::Rnr => "RNR",
                Self::ResetRequest => "reset request",
                Self::ResetConfirmation => "reset confirmation",
                Self::RestartRequest => "restart request",
                Self::RestartConfirmation => "restart confirmation",
                Self::Diagnostic => "diagnostic",
            })
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Station {
        pub address: Address,
        pub callsign: Option<station::Id>,
    }

    impl fmt::Display for Station {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.callsign {
                Some(callsign) => write!(f, "{} {callsign}", self.address),
                None => write!(f, "{}", self.address),
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Cleared {
        pub cause: u8,
        pub diagnostic: u8,
    }
}
