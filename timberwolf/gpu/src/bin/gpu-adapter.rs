//! Prints the adapter that twgpu's decoders run on, for tools/gpu.sh.
//!
//! The output is a JSON object, `{name, device_type, backend, gpu}`, or
//! `null` if there is no adapter.  `gpu` is false for a CPU rasterizer
//! (llvmpipe, lavapipe), on which tools/gpu.sh skips the GPU tests.

fn main() {
    let adapter = twgpu::adapter_info().map(|info| {
        serde_json::json!({
            "name": info.name,
            "device_type": format!("{:?}", info.device_type),
            "backend": format!("{:?}", info.backend),
            "gpu": twgpu::is_gpu(info.device_type),
        })
    });
    println!("{}", serde_json::Value::from(adapter));
}
