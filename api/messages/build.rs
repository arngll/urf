// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=proto/messages/v1");
    tonic_prost_build::configure().build_transport(false).compile_protos(
        &["proto/messages/v1/messages.proto", "proto/messages/v1/traffic.proto"],
        &["proto"],
    )?;
    Ok(())
}
