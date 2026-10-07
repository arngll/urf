//! GPU-accelerated Viterbi decoder for rate-1/2 K=7.
//!
//! Runs the entire 64-state trellis in a single dispatch using
//! workgroup-shared memory and barriers between steps.  The ACS
//! inner loop is 64 threads wide (one per state), and the traceback
//! runs single-threaded on the GPU.
//!
//! This is most efficient for frame-sized inputs (hundreds to thousands
//! of trellis steps) where the compute-to-transfer ratio justifies
//! the GPU dispatch overhead.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

const NUM_STATES: u32 = 64;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    num_steps: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

/// GPU Viterbi decoder.
pub struct GpuViterbi {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
}

impl GpuViterbi {
    /// Create a GPU Viterbi decoder.  Returns `None` if no GPU is available.
    pub fn new() -> Option<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::METAL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("timberwolf-viterbi"),
            ..Default::default()
        }))
        .ok()?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viterbi_k7"),
            source: wgpu::ShaderSource::Wgsl(include_str!("viterbi_k7.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viterbi_bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viterbi_pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("viterbi_pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("viterbi_decode"),
            compilation_options: Default::default(),
            cache: None,
        });

        Some(Self {
            device,
            queue,
            pipeline,
            bind_group_layout,
        })
    }

    /// Decode a batch of LLR pairs on the GPU.
    ///
    /// Each `(llr0, llr1)` pair corresponds to one trellis step.
    /// Returns decoded data bits.
    pub fn decode(&self, channel_llrs: &[(f32, f32)]) -> Vec<bool> {
        let num_steps = channel_llrs.len() as u32;
        if num_steps == 0 {
            return Vec::new();
        }

        let params = Params {
            num_steps,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };

        // Flatten LLR pairs into a contiguous f32 array.
        let llr_flat: Vec<f32> = channel_llrs.iter().flat_map(|&(a, b)| [a, b]).collect();

        // Create buffers.
        let params_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("viterbi_params"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });

        let llr_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("viterbi_llrs"),
                contents: bytemuck::cast_slice(&llr_flat),
                usage: wgpu::BufferUsages::STORAGE,
            });

        let survivor_size = (num_steps as u64) * (NUM_STATES as u64) * 4;
        let survivor_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viterbi_survivors"),
            size: survivor_size,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let num_words = num_steps.div_ceil(32) as u64;
        let decoded_size = num_words * 4;
        let decoded_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viterbi_decoded"),
            size: decoded_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let readback_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viterbi_readback"),
            size: decoded_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viterbi_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                buf_entry(0, &params_buf),
                buf_entry(1, &llr_buf),
                buf_entry(2, &survivor_buf),
                buf_entry(3, &decoded_buf),
            ],
        });

        // Dispatch: single workgroup of 64 threads.
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viterbi_enc"),
            });

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("viterbi_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(1, 1, 1); // single workgroup = 64 threads
        }

        encoder.copy_buffer_to_buffer(&decoded_buf, 0, &readback_buf, 0, decoded_size);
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
        let words: &[u32] = bytemuck::cast_slice(&data);

        // Unpack bits from u32 words.
        let mut bits = Vec::with_capacity(num_steps as usize);
        for t in 0..num_steps as usize {
            let word = words[t / 32];
            let bit = (word >> (t % 32)) & 1;
            bits.push(bit != 0);
        }

        drop(data);
        readback_buf.unmap();

        bits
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

#[cfg(test)]
mod tests {
    use super::*;

    use twmodem::psk::viterbi::{ConvEncoder, ViterbiDecoder};

    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_viterbi_clean_decode() {
        let gpu = GpuViterbi::new().expect("a GPU adapter");

        // Use the CPU encoder to generate test data.
        // Encode a known sequence, then decode on GPU.
        let data: Vec<bool> = (0..64).map(|i| (i * 7 + 3) % 5 < 2).collect();

        // We need the CPU encoder from twmodem. For this test, manually
        // construct LLR pairs matching the encoded output.
        // For simplicity, encode with hard decisions (+/- 1.0).
        let g1: u8 = 0o171;
        let g2: u8 = 0o133;
        let mut state: u8 = 0;
        let mut llrs = Vec::new();

        for &bit in &data {
            let reg = (state << 1) | (bit as u8);
            let out1 = (reg & g1).count_ones() & 1 != 0;
            let out2 = (reg & g2).count_ones() & 1 != 0;
            state = (state >> 1) | ((bit as u8) << 5);

            let l0 = if out1 { -1.0f32 } else { 1.0 };
            let l1 = if out2 { -1.0f32 } else { 1.0 };
            llrs.push((l0, l1));
        }

        // Flush with tail bits.
        for _ in 0..6 {
            let reg = state << 1;
            let out1 = (reg & g1).count_ones() & 1 != 0;
            let out2 = (reg & g2).count_ones() & 1 != 0;
            state >>= 1;

            let l0 = if out1 { -1.0f32 } else { 1.0 };
            let l1 = if out2 { -1.0f32 } else { 1.0 };
            llrs.push((l0, l1));
        }

        let decoded = gpu.decode(&llrs);

        assert!(
            decoded.len() >= data.len(),
            "decoded {} bits, expected at least {}",
            decoded.len(),
            data.len()
        );
        assert_eq!(
            &decoded[..data.len()],
            &data[..],
            "GPU Viterbi decode should match input"
        );
    }

    /// The GPU decoder decodes every seeded block exactly as the CPU
    /// decoder does, bit for bit: both add the same branch metrics in
    /// the same order and break ties toward the predecessor whose low
    /// bit is 0.  Half the blocks are a coded frame in noise strong
    /// enough to need correcting, half are noise alone, so that the
    /// surviving paths are the decoder's choice, not the encoder's.
    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_viterbi_agrees_with_the_cpu_decoder() {
        let gpu = GpuViterbi::new().expect("a GPU adapter");
        let mut cpu = ViterbiDecoder::new();

        for seed in 1..=64 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let len = rng.usize(1..=600);
            let llrs: Vec<(f32, f32)> = if seed % 2 == 0 {
                let data: Vec<bool> = (0..len).map(|_| rng.bool()).collect();
                let mut encoder = ConvEncoder::new();
                let mut coded = encoder.encode(&data);
                coded.extend(encoder.flush());
                let mut soft = |bit: bool| if bit { -1.0 } else { 1.0 } + (rng.f32() - 0.5) * 3.0;
                coded.into_iter().map(|(a, b)| (soft(a), soft(b))).collect()
            } else {
                (0..len)
                    .map(|_| (rng.f32() * 4.0 - 2.0, rng.f32() * 4.0 - 2.0))
                    .collect()
            };

            assert_eq!(gpu.decode(&llrs), cpu.decode(&llrs), "seed {seed}");
        }
    }
}
