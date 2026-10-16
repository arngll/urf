// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=proto/terminal/v1");
    tonic_prost_build::configure()
        .compile_protos(&["proto/terminal/v1/terminal.proto"], &["proto"])?;
    Ok(())
}
