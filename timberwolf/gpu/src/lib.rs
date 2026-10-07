//! GPU-accelerated DSP via wgpu compute shaders.
//!
//! - AFSK correlator: parallel sliding window correlation.
//! - Viterbi K=7: 64-state trellis in a single workgroup with shared memory.
//! - LDPC BP: min-sum belief propagation with CSR parity check matrix.

pub mod ldpc;
pub mod viterbi;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

/// Uniform parameters for the compute shader.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    window_len: u32,
    num_samples: u32,
}

/// GPU-accelerated correlator for a single coefficient set.
pub struct GpuCorrelator {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    /// Coefficient buffers (uploaded once).
    mark_cos_buf: wgpu::Buffer,
    mark_sin_buf: wgpu::Buffer,
    space_cos_buf: wgpu::Buffer,
    space_sin_buf: wgpu::Buffer,
    window_len: u32,
}

impl GpuCorrelator {
    /// Create a new GPU correlator with the given coefficients.
    ///
    /// This is async internally but we block on it for simplicity.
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

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("timberwolf-gpu"),
            ..Default::default()
        }))
        .ok()?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("correlator"),
            source: wgpu::ShaderSource::Wgsl(include_str!("correlator.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("correlator_bgl"),
            entries: &[
                // params
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                // samples
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                // mark_cos
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                // mark_sin
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: true }),
                // space_cos
                bgl_entry(4, wgpu::BufferBindingType::Storage { read_only: true }),
                // space_sin
                bgl_entry(5, wgpu::BufferBindingType::Storage { read_only: true }),
                // output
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

    /// Process a chunk of audio samples, returning discriminator output.
    ///
    /// The input must include `window_len - 1` prefix samples from the
    /// previous chunk for the sliding window. Total input length =
    /// `num_output_samples + window_len - 1`.
    pub fn process(&self, samples: &[f32]) -> Vec<f32> {
        let prefix = self.window_len as usize - 1;
        assert!(samples.len() > prefix, "Need at least window_len samples");
        let num_output = (samples.len() - prefix) as u32;

        let params = Params {
            window_len: self.window_len,
            num_samples: num_output,
        };

        let params_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("params"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });

        let samples_buf = create_f32_buffer(&self.device, "samples", samples);

        let output_size = (num_output as u64) * 4;
        let output_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("output"),
            size: output_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let readback_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: output_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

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

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("correlator_enc"),
            });

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("correlator_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            let workgroups = num_output.div_ceil(64);
            pass.dispatch_workgroups(workgroups, 1, 1);
        }

        encoder.copy_buffer_to_buffer(&output_buf, 0, &readback_buf, 0, output_size);
        self.queue.submit(Some(encoder.finish()));

        // Read back results.
        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).unwrap();
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("GPU poll failed");
        rx.recv().unwrap().unwrap();

        let data = slice.get_mapped_range().expect("have data");
        let result: Vec<f32> = bytemuck::cast_slice(&data).to_vec();
        drop(data);
        readback_buf.unmap();

        result
    }
}

fn bgl_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn buf_entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

fn create_f32_buffer(device: &wgpu::Device, label: &str, data: &[f32]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::cast_slice(data),
        usage: wgpu::BufferUsages::STORAGE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore] // Requires a real GPU — llvmpipe crashes on compute shaders.
    fn gpu_correlator_basic() {
        // Simple test: constant input × constant coefficients = known result.
        let window = 4;
        let coeffs = vec![1.0_f32; window];
        let zeros = vec![0.0_f32; window];

        let gpu = match GpuCorrelator::new(&coeffs, &zeros, &zeros, &zeros) {
            Some(g) => g,
            None => {
                eprintln!("No GPU available, skipping test");
                return;
            }
        };

        // Input: window-1 prefix + 4 actual samples, all 1.0.
        let samples = vec![1.0_f32; window + 3]; // 3 prefix + 4 outputs
        let output = gpu.process(&samples);

        assert_eq!(output.len(), 4);
        // mark_i = sum(1.0 * 1.0, 4 times) = 4.0
        // mark_mag = 4.0^2 = 16.0, space_mag = 0
        // output = 16.0
        for &v in &output {
            assert!((v - 16.0).abs() < 0.01, "Expected 16.0, got {v}");
        }
    }
}

#[cfg(test)]
mod shaders {
    use std::path::Path;

    use wgpu::naga::front::wgsl;
    use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};

    /// Every shader in src/ parses and validates as WGSL, so that a
    /// broken one is caught without the GPU its agreement test needs.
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
            [
                "correlator.wgsl",
                "ldpc_bp.wgsl",
                "viterbi_k7.wgsl",
                "viterbi_scrambler.wgsl"
            ]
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
