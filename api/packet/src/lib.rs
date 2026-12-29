// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

#[allow(clippy::struct_excessive_bools)]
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

    pub mod flexnet {
        tonic::include_proto!("packet.v1.flexnet");
    }

    pub mod arngll {
        tonic::include_proto!("packet.v1.arngll");
    }
}
