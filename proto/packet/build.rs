// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=proto/packet.proto");
    println!("cargo:rerun-if-changed=proto/packet/v1");
    // Prohibit building a transport, which generates a `connect` method
    // that conflicts with the `Connect` RPC.  Each client must build its
    // own channel and call `SessionsClient::new(channel)`.
    tonic_prost_build::configure()
        .build_transport(false)
        .boxed(".packet.v1.MonitorEvent.event.observed")
        .compile_protos(&["proto/packet.proto", "proto/packet/v1/packet.proto"], &["proto"])?;
    Ok(())
}
