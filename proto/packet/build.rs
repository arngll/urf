// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=proto/packet/v1");
    println!("cargo:rerun-if-changed=v0/packet/v1");
    // Prohibit building a transport, which generates a `connect` method
    // that conflicts with the `Connect` RPC.  Each client must build its
    // own channel and call `SessionsClient::new(channel)`.
    let v0 = std::path::Path::new(&std::env::var("OUT_DIR")?).join("v0");
    std::fs::create_dir_all(&v0)?;
    tonic_prost_build::configure()
        .build_transport(false)
        .boxed(".packet.v1.MonitorEvent.event.observed")
        .out_dir(v0)
        .compile_protos(&["v0/packet/v1/packet.proto"], &["v0"])?;
    let mut named = tonic_prost_build::Config::new();
    named.enable_type_names();
    tonic_prost_build::configure()
        .boxed(".packet.v1.MonitorEvent.event.observed")
        .boxed(".packet.v1.ax25.Answered.outcome.connected")
        .boxed(".packet.v1.netrom.Answered.outcome.connected")
        .boxed(".packet.v1.rose.Answered.outcome.connected")
        .bytes(".packet.v1")
        .compile_with_config(named, &["proto/packet/v1/packet.proto"], &["proto"])?;
    Ok(())
}
