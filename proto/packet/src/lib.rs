// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

pub mod v0 {
    include!(concat!(env!("OUT_DIR"), "/v0/packet.v1.rs"));

    pub mod ax25 {
        include!(concat!(env!("OUT_DIR"), "/v0/packet.v1.ax25.rs"));
    }

    pub mod netrom {
        include!(concat!(env!("OUT_DIR"), "/v0/packet.v1.netrom.rs"));
    }

    pub mod rose {
        include!(concat!(env!("OUT_DIR"), "/v0/packet.v1.rose.rs"));
    }

    pub mod arngll {
        include!(concat!(env!("OUT_DIR"), "/v0/packet.v1.arngll.rs"));
    }
}
