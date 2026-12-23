// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=proto/packet/v1");
    let mut named = tonic_prost_build::Config::new();
    named.enable_type_names();
    tonic_prost_build::configure()
        .build_transport(false)
        .boxed(".packet.v1.MonitorEvent.event.observed")
        .boxed(".packet.v1.ax25.Answered.outcome.connected")
        .boxed(".packet.v1.netrom.Answered.outcome.connected")
        .boxed(".packet.v1.rose.Answered.outcome.connected")
        .bytes(".packet.v1")
        .compile_with_config(named, &["proto/packet/v1/packet.proto"], &["proto"])?;
    Ok(())
}
