// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/identity.proto");
    tonic_build::configure()
        .build_transport(false)
        .compile_protos(&["proto/identity.proto"], &["proto"])?;
    Ok(())
}
