//! Decoders and a correlator that run on the GPU, as wgpu compute shaders.
//!
//! - AFSK correlator: every window of a chunk of samples is correlated in
//!   parallel.
//! - Viterbi K=7: the 64-state trellis runs in a single workgroup, with the
//!   path metrics in shared memory.
//! - LDPC BP: min-sum belief propagation, with the parity check matrix in
//!   CSR form.
//! - G3RUH scrambler Viterbi: the 131,072-state scrambler trellis, with one
//!   dispatch per bit.
//!
//! Each shader has a CPU implementation that its output must agree with.
//! The tests that compare the two need a GPU, and tools/gpu.sh runs them.

pub mod ldpc;
pub mod scrambler;
pub mod viterbi;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

/// Uniform parameters for the correlator shader.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    window_len: u32,
    num_samples: u32,
}

/// A correlator that runs on the GPU, for one set of coefficients.
pub struct GpuCorrelator {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    /// Coefficient buffers, uploaded when the correlator is created.
    mark_cos_buf: wgpu::Buffer,
    mark_sin_buf: wgpu::Buffer,
    space_cos_buf: wgpu::Buffer,
    space_sin_buf: wgpu::Buffer,
    window_len: u32,
}

impl GpuCorrelator {
    /// Create a correlator with the given coefficients.  Returns `None` if
    /// no GPU is available.
    ///
    /// Requesting a GPU device is asynchronous, and this function blocks
    /// until it completes.
    pub fn new(
        mark_cos: &[f32],
        mark_sin: &[f32],
        space_cos: &[f32],
        space_sin: &[f32],
    ) -> Option<Self> {
        let window_len = mark_cos.len();
        assert_eq!(mark_sin.len(), window_len);
        assert_eq!(space_cos.len(), window_len);
        assert_eq!(space_sin.len(), window_len);

        let (device, queue) = device("timberwolf-correlator")?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("correlator"),
            source: wgpu::ShaderSource::Wgsl(include_str!("correlator.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("correlator_bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(4, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(5, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(6, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("correlator_pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("correlator_pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("correlate"),
            compilation_options: Default::default(),
            cache: None,
        });

        let mark_cos_buf = create_f32_buffer(&device, "mark_cos", mark_cos);
        let mark_sin_buf = create_f32_buffer(&device, "mark_sin", mark_sin);
        let space_cos_buf = create_f32_buffer(&device, "space_cos", space_cos);
        let space_sin_buf = create_f32_buffer(&device, "space_sin", space_sin);

        Some(Self {
            device,
            queue,
            pipeline,
            bind_group_layout,
            mark_cos_buf,
            mark_sin_buf,
            space_cos_buf,
            space_sin_buf,
            window_len: window_len as u32,
        })
    }

    /// Process a chunk of audio samples, returning the discriminator
    /// output.
    ///
    /// `samples` must begin with the last `window_len - 1` samples of the
    /// previous chunk, because the first output needs a full window.  The
    /// result has `samples.len() - (window_len - 1)` values.
    pub fn process(&self, samples: &[f32]) -> Vec<f32> {
        let prefix = self.window_len as usize - 1;
        assert!(samples.len() > prefix, "Need at least window_len samples");
        let num_output = (samples.len() - prefix) as u32;

        let params = Params { window_len: self.window_len, num_samples: num_output };

        let params_buf = init_buffer(
            &self.device,
            "params",
            bytemuck::bytes_of(&params),
            wgpu::BufferUsages::UNIFORM,
        );

        let samples_buf = create_f32_buffer(&self.device, "samples", samples);

        let output_size = u64::from(num_output) * 4;
        let output_buf = zeroed_buffer(
            &self.device,
            "output",
            output_size,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("correlator_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                buf_entry(0, &params_buf),
                buf_entry(1, &samples_buf),
                buf_entry(2, &self.mark_cos_buf),
                buf_entry(3, &self.mark_sin_buf),
                buf_entry(4, &self.space_cos_buf),
                buf_entry(5, &self.space_sin_buf),
                buf_entry(6, &output_buf),
            ],
        });

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("correlator_enc"),
        });

        let workgroups = num_output.div_ceil(64);
        dispatch(&mut encoder, "correlator_pass", &self.pipeline, &bind_group, workgroups);

        read_back(&self.device, &self.queue, encoder, &output_buf)
    }
}

fn bgl_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn buf_entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: buffer.as_entire_binding() }
}

fn dispatch(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::ComputePipeline,
    bind_group: &wgpu::BindGroup,
    workgroups: u32,
) {
    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some(label),
        timestamp_writes: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[]);
    pass.dispatch_workgroups(workgroups, 1, 1);
}

fn create_f32_buffer(device: &wgpu::Device, label: &str, data: &[f32]) -> wgpu::Buffer {
    init_buffer(device, label, bytemuck::cast_slice(data), wgpu::BufferUsages::STORAGE)
}

fn init_buffer(
    device: &wgpu::Device,
    label: &str,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage,
    })
}

fn zeroed_buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

/// The graphics APIs that the decoders may run on.  Both have compute
/// shaders.
const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN.union(wgpu::Backends::METAL);

/// Returns the adapter that the decoders run on, if there is one.
fn adapter() -> Option<wgpu::Adapter> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: BACKENDS,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()
}

/// Returns a description of the adapter that the decoders run on, if there
/// is one.
pub fn adapter_info() -> Option<wgpu::AdapterInfo> {
    adapter().map(|adapter| adapter.get_info())
}

/// Returns whether an adapter of this type is a GPU.  A CPU rasterizer
/// (llvmpipe, lavapipe) is not one, and the GPU tests are skipped on it.
pub fn is_gpu(device_type: wgpu::DeviceType) -> bool {
    device_type != wgpu::DeviceType::Cpu
}

/// Opens the decoders' adapter, if there is one, and returns the device and
/// its queue.
fn device(label: &str) -> Option<(wgpu::Device, wgpu::Queue)> {
    pollster::block_on(
        adapter()?
            .request_device(&wgpu::DeviceDescriptor { label: Some(label), ..Default::default() }),
    )
    .ok()
}

/// Submits the work recorded in `encoder`, waits for it to finish, and
/// returns the contents of `buffer`.
fn read_back<T: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    buffer: &wgpu::Buffer,
) -> Vec<T> {
    let readback = zeroed_buffer(
        device,
        "readback",
        buffer.size(),
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
    encoder.copy_buffer_to_buffer(buffer, 0, &readback, 0, buffer.size());
    queue.submit(Some(encoder.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        // `rx.recv()` below is still waiting for the result, so the send
        // cannot fail.
        let _ = tx.send(result);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).expect("GPU poll failed");
    rx.recv().expect("the map callback ran").expect("the readback buffer mapped");

    let data = slice.get_mapped_range().expect("have data");
    let values = bytemuck::cast_slice(&data).to_vec();
    drop(data);
    readback.unmap();
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    use twmodem::afsk::correlator::Correlator;

    const SAMPLE_RATE: f32 = 48_000.0;

    #[test]
    fn every_adapter_but_a_cpu_rasterizer_is_a_gpu() {
        use wgpu::DeviceType::*;

        assert_eq!(
            [Other, IntegratedGpu, DiscreteGpu, VirtualGpu, Cpu].map(is_gpu),
            [true, true, true, true, false]
        );
    }

    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_correlator_basic() {
        // A constant input and constant coefficients give a known result.
        let window = 4;
        let coeffs = vec![1.0_f32; window];
        let zeros = vec![0.0_f32; window];

        let gpu = GpuCorrelator::new(&coeffs, &zeros, &zeros, &zeros).expect("a GPU adapter");

        // The first `window - 1` samples are the prefix.  The other 4 each
        // produce an output.
        let samples = vec![1.0_f32; window + 3]; // 3 prefix + 4 outputs
        let output = gpu.process(&samples);

        assert_eq!(output.len(), 4);
        for &v in &output {
            assert!((v - 16.0).abs() < 0.01, "Expected 16.0, got {v}");
        }
    }

    /// The GPU correlator and the CPU correlator give the same
    /// discriminator output, within a tolerance, for every window of seeded
    /// noise in [-1, 1).
    ///
    /// They cannot agree bit for bit because they sum the window's products
    /// in different orders: the CPU uses pulp's SIMD lanes with fused
    /// multiply-adds, and the shader uses a sequential loop.  Each
    /// correlation is a sum of W products of magnitude under 1, so its
    /// value is under W and the two orders of summation differ by about
    /// W·ε.  A squared magnitude then differs by about 2W·Wε.  The
    /// tolerance is 2W²ε, which is about eight times the worst difference
    /// measured on a GTX 1650.
    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_correlator_agrees_with_the_cpu_correlator() {
        let reference = Correlator::new(SAMPLE_RATE);
        let tones = reference.tones();
        let window = tones.mark_cos.len();
        let gpu =
            GpuCorrelator::new(tones.mark_cos, tones.mark_sin, tones.space_cos, tones.space_sin)
                .expect("a GPU adapter");
        let tolerance = 2.0 * (window * window) as f32 * f32::EPSILON;

        for seed in 1..=16 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let samples: Vec<f32> = (0..4096).map(|_| rng.f32() * 2.0 - 1.0).collect();

            let mut cpu = Correlator::new(SAMPLE_RATE);
            let expected: Vec<f32> =
                samples.iter().map(|&s| cpu.process(s)).skip(window - 1).collect();
            let got = gpu.process(&samples);

            assert_eq!(got.len(), expected.len(), "seed {seed}");
            for (i, (g, e)) in got.iter().zip(&expected).enumerate() {
                assert!(
                    (g - e).abs() <= tolerance,
                    "seed {seed}, output {i}: GPU {g}, CPU {e}, tolerance {tolerance}"
                );
            }
        }
    }
}

#[cfg(test)]
mod shaders {
    use std::path::Path;

    use wgpu::naga::front::wgsl;
    use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};

    /// Every shader in src/ parses and validates as WGSL.  This catches a
    /// broken shader on a machine that has no GPU to run the agreement
    /// tests.
    #[test]
    fn every_shader_validates() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut shaders: Vec<_> = std::fs::read_dir(&src)
            .expect("the crate's src directory")
            .map(|entry| entry.expect("a directory entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "wgsl"))
            .collect();
        shaders.sort();

        let names: Vec<_> = shaders.iter().filter_map(|path| path.file_name()).collect();
        assert_eq!(
            names,
            ["correlator.wgsl", "ldpc_bp.wgsl", "viterbi_k7.wgsl", "viterbi_scrambler.wgsl"]
        );
        for path in &shaders {
            let source = std::fs::read_to_string(path).expect("a readable shader");
            let module = wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{}: {}", path.display(), e.emit_to_string(&source)));
            Validator::new(ValidationFlags::all(), Capabilities::default())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
        }
    }
}
