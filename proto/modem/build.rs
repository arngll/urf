// SPDX-License-Identifier: ISC
// Copyright (C) 2026 Dan Cross (KZ2X)

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/modem.proto");
    tonic_prost_build::configure()
        .bytes(".")
        .compile_protos(&["proto/modem.proto"], &["proto"])?;
    Ok(())
}
