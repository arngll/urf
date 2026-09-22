//! The modem service's gRPC bindings, generated from `proto/modem.proto`
//! into `OUT_DIR` at build time, with byte fields carried as `Bytes`.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tonic_build::configure()
        .bytes(["."])
        .compile_protos(&["proto/modem.proto"], &["proto"])?;
    Ok(())
}
