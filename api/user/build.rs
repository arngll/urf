// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=proto/user/v1");
    tonic_prost_build::configure()
        .build_transport(false)
        .compile_protos(&["proto/user/v1/user.proto"], &["proto"])?;
    Ok(())
}
