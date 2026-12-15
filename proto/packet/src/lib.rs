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

pub mod v1 {
    tonic::include_proto!("packet.v1");

    pub mod ax25 {
        tonic::include_proto!("packet.v1.ax25");
    }

    pub mod netrom {
        tonic::include_proto!("packet.v1.netrom");
    }

    pub mod rose {
        tonic::include_proto!("packet.v1.rose");
    }

    pub mod arngll {
        tonic::include_proto!("packet.v1.arngll");
    }
}
