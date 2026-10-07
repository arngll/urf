//! tools/gpu.sh's probe: prints the adapter twgpu's decoders run on,
//! as JSON, `{name, device_type, backend, gpu}`, or `null` when there
//! is none.  `gpu` is false for a CPU rasterizer (llvmpipe, lavapipe),
//! on which the gate skips the GPU tests.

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
