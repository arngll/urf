// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

tonic::include_proto!("packet");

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
