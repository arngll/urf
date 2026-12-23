//! GPU Viterbi decoder for the rate-1/2 K=7 code.
//!
//! The entire 64-state trellis runs in a single dispatch, using
//! workgroup-shared memory with barriers between steps.  The
//! add-compare-select loop has 64 threads, one per state, and a single GPU
//! thread does the traceback.
//!
//! This is most efficient for frame-sized inputs (hundreds to thousands
//! of trellis steps), where there is enough computation to justify the
//! cost of transferring the data and dispatching the shader.

use bytemuck::{Pod, Zeroable};

use crate::{bgl_entry, buf_entry};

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
        let (device, queue) = crate::device("timberwolf-viterbi")?;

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

        Some(Self { device, queue, pipeline, bind_group_layout })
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

        let params = Params { num_steps, _pad0: 0, _pad1: 0, _pad2: 0 };

        let llr_flat: Vec<f32> = channel_llrs.iter().flat_map(|&(a, b)| [a, b]).collect();

        let params_buf = crate::init_buffer(
            &self.device,
            "viterbi_params",
            bytemuck::bytes_of(&params),
            wgpu::BufferUsages::UNIFORM,
        );

        let llr_buf = crate::init_buffer(
            &self.device,
            "viterbi_llrs",
            bytemuck::cast_slice(&llr_flat),
            wgpu::BufferUsages::STORAGE,
        );

        let survivor_size = u64::from(num_steps) * u64::from(NUM_STATES) * 4;
        let survivor_buf = crate::zeroed_buffer(
            &self.device,
            "viterbi_survivors",
            survivor_size,
            wgpu::BufferUsages::STORAGE,
        );

        let num_words = u64::from(num_steps.div_ceil(32));
        let decoded_size = num_words * 4;
        let decoded_buf = crate::zeroed_buffer(
            &self.device,
            "viterbi_decoded",
            decoded_size,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );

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

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("viterbi_enc") });

        // One workgroup is 64 threads, one per state.
        crate::dispatch(&mut encoder, "viterbi_pass", &self.pipeline, &bind_group, 1);

        let words: Vec<u32> = crate::read_back(&self.device, &self.queue, encoder, &decoded_buf);

        (0..num_steps as usize).map(|t| (words[t / 32] >> (t % 32)) & 1 != 0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use twmodem::psk::viterbi::{ViterbiDecoder, encode};

    fn llr(bit: bool) -> f32 {
        if bit { -1.0 } else { 1.0 }
    }

    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_viterbi_clean_decode() {
        let gpu = GpuViterbi::new().expect("a GPU adapter");

        let data: Vec<bool> = (0..64).map(|i| (i * 7 + 3) % 5 < 2).collect();

        let llrs: Vec<(f32, f32)> =
            encode(&data).into_iter().map(|(a, b)| (llr(a), llr(b))).collect();

        let decoded = gpu.decode(&llrs);

        assert!(
            decoded.len() >= data.len(),
            "decoded {} bits, expected at least {}",
            decoded.len(),
            data.len()
        );
        assert_eq!(&decoded[..data.len()], &data[..], "GPU Viterbi decode should match input");
    }

    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn table_g_8_of_ieee_802_11a_decodes_to_its_signal_field() {
        let g1 = "110100010000011011000000";
        let g2 = "100011000001011101000000";
        let llrs: Vec<(f32, f32)> =
            g1.bytes().zip(g2.bytes()).map(|(a, b)| (llr(a == b'1'), llr(b == b'1'))).collect();
        let field: Vec<bool> = "101100010011000000000000".bytes().map(|bit| bit == b'1').collect();
        let gpu = GpuViterbi::new().expect("a GPU adapter");
        assert_eq!(gpu.decode(&llrs), field);
    }

    fn coded_llrs(len: usize, rng: &mut fastrand::Rng) -> Vec<(f32, f32)> {
        let data: Vec<bool> = (0..len).map(|_| rng.bool()).collect();
        let mut soft = |bit: bool| llr(bit) + (rng.f32() - 0.5) * 3.0;
        encode(&data).into_iter().map(|(a, b)| (soft(a), soft(b))).collect()
    }

    fn random_llrs(len: usize, rng: &mut fastrand::Rng) -> Vec<(f32, f32)> {
        (0..len).map(|_| (rng.f32() * 4.0 - 2.0, rng.f32() * 4.0 - 2.0)).collect()
    }

    /// The GPU decoder decodes every seeded block bit for bit as the CPU
    /// decoder does.  Both add the same branch metrics in the same order,
    /// and both break ties toward the predecessor whose low bit is 0.
    ///
    /// Half of the blocks are a coded frame with enough noise that errors
    /// need correcting.  The other half are noise alone, where the
    /// surviving paths depend on the decoder and not on any encoder.
    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_viterbi_agrees_with_the_cpu_decoder() {
        let gpu = GpuViterbi::new().expect("a GPU adapter");
        let mut cpu = ViterbiDecoder::new();

        for seed in 1..=64 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let len = rng.usize(1..=600);
            let llrs =
                if seed % 2 == 0 { coded_llrs(len, &mut rng) } else { random_llrs(len, &mut rng) };

            assert_eq!(gpu.decode(&llrs), cpu.decode(&llrs), "seed {seed}");
        }
    }
}
