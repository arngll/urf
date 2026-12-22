//! GPU soft-decision Viterbi decoder over the G3RUH scrambler trellis.
//!
//! The trellis has one state for each value of the scrambler's 17-bit
//! register, 131,072 in all.  One dispatch of 512 workgroups advances every
//! state by one bit, and a single thread traces the best path back at the
//! end.
//!
//! The scrambler is rate 1, so every sequence of scrambled bits is a valid
//! path.  The most likely path therefore takes each bit according to its
//! sign, and after the register's first 17 bits the output is exactly what
//! `twmodem::g3ruh::descrambler::G3ruhDescrambler` produces from the hard
//! decisions.  This decoder corrects no errors.  It serves as the reference
//! trellis for a soft decoder of a code that has redundancy.

use bytemuck::{Pod, Zeroable};

/// Bits in the scrambler's shift register.
const REGISTER_LEN: u32 = 17;
/// The number of trellis states, one per register value.
const NUM_STATES: u32 = 1 << REGISTER_LEN;
/// The number of threads in one of the shader's workgroups.
const WORKGROUP: u32 = 256;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    num_states: u32,
    num_bits: u32,
    tap_17_pos: u32,
    tap_12_pos: u32,
    state_mask: u32,
    _pad: [u32; 3],
}

/// The time step that one dispatch advances the trellis by, as the shader
/// reads it.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Step {
    t: u32,
    _pad: [u32; 3],
}

/// The reason a block could not be decoded.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    /// The block is too long for its survivors to fit in one storage buffer
    /// on this device.
    #[error("{bits} bits need more survivor memory than the device binds; at most {max}")]
    TooLong { bits: usize, max: usize },
}

/// GPU Viterbi decoder for the G3RUH scrambler.
pub struct GpuScramblerViterbi {
    device: wgpu::Device,
    queue: wgpu::Queue,
    step_pipeline: wgpu::ComputePipeline,
    traceback_pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
}

impl GpuScramblerViterbi {
    /// Create a decoder.  Returns `None` if no GPU is available.
    pub fn new() -> Option<Self> {
        let (device, queue) = crate::device("timberwolf-scrambler-viterbi")?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viterbi_scrambler"),
            source: wgpu::ShaderSource::Wgsl(include_str!("viterbi_scrambler.wgsl").into()),
        });

        let storage = |binding, read_only| {
            crate::bgl_entry(binding, wgpu::BufferBindingType::Storage { read_only })
        };
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scrambler_viterbi_bgl"),
            entries: &[
                crate::bgl_entry(0, wgpu::BufferBindingType::Uniform),
                storage(1, true),
                storage(2, false),
                storage(3, false),
                storage(4, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Step>() as u64),
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scrambler_viterbi_pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let step_pipeline = pipeline("viterbi_step");
        let traceback_pipeline = pipeline("traceback");

        Some(Self { device, queue, step_pipeline, traceback_pipeline, bind_group_layout })
    }

    /// Returns the length of the longest block that this device can decode
    /// at once.
    pub fn max_bits(&self) -> usize {
        let limits = self.device.limits();
        let bytes = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        (bytes / (u64::from(NUM_STATES) * 4)) as usize
    }

    /// Decode a block of soft scrambled bits, where a positive value means
    /// that a 1 is more likely.  Returns the most likely descrambled bits,
    /// one per input bit.  The first 17 depend on the register's starting
    /// value, which is unknown.
    pub fn decode(&self, soft_bits: &[f32]) -> Result<Vec<bool>, Error> {
        let num_bits = soft_bits.len();
        if num_bits == 0 {
            return Ok(Vec::new());
        }
        let max = self.max_bits();
        if num_bits > max {
            return Err(Error::TooLong { bits: num_bits, max });
        }
        let num_bits = num_bits as u32;

        let device = &self.device;
        let params_buf = self.params_buffer(num_bits);
        let soft_buf = crate::init_buffer(
            device,
            "scrambler_soft",
            bytemuck::cast_slice(soft_bits),
            wgpu::BufferUsages::STORAGE,
        );
        let (metrics_buf, survivors_buf) = self.trellis_buffers(num_bits);
        let words = u64::from(num_bits.div_ceil(32));
        let output_buf = crate::zeroed_buffer(
            device,
            "scrambler_output",
            words * 4,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );

        let (steps_buf, stride) = self.steps(num_bits);

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scrambler_viterbi_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                crate::buf_entry(0, &params_buf),
                crate::buf_entry(1, &soft_buf),
                crate::buf_entry(2, &metrics_buf),
                crate::buf_entry(3, &survivors_buf),
                crate::buf_entry(4, &output_buf),
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &steps_buf,
                        offset: 0,
                        size: wgpu::BufferSize::new(size_of::<Step>() as u64),
                    }),
                },
            ],
        });

        let encoder = self.record(&bind_group, stride, num_bits);
        let words: Vec<u32> = crate::read_back(&self.device, &self.queue, encoder, &output_buf);

        Ok((0..num_bits as usize).map(|t| (words[t / 32] >> (t % 32)) & 1 != 0).collect())
    }

    fn params_buffer(&self, num_bits: u32) -> wgpu::Buffer {
        let params = Params {
            num_states: NUM_STATES,
            num_bits,
            tap_17_pos: 16,
            tap_12_pos: 11,
            state_mask: NUM_STATES - 1,
            _pad: [0; 3],
        };
        crate::init_buffer(
            &self.device,
            "scrambler_params",
            bytemuck::bytes_of(&params),
            wgpu::BufferUsages::UNIFORM,
        )
    }

    fn trellis_buffers(&self, num_bits: u32) -> (wgpu::Buffer, wgpu::Buffer) {
        let device = &self.device;
        // wgpu fills a new buffer with zeros.  Equal metrics are what the
        // decoder should start from, because every register value is
        // equally likely.
        let metrics_buf = crate::zeroed_buffer(
            device,
            "scrambler_metrics",
            2 * u64::from(NUM_STATES) * 4,
            wgpu::BufferUsages::STORAGE,
        );
        let survivors_buf = crate::zeroed_buffer(
            device,
            "scrambler_survivors",
            u64::from(num_bits) * u64::from(NUM_STATES) * 4,
            wgpu::BufferUsages::STORAGE,
        );
        (metrics_buf, survivors_buf)
    }

    fn steps(&self, num_bits: u32) -> (wgpu::Buffer, u32) {
        // The buffer holds one `Step` for each time step, at an offset
        // aligned as the device requires.
        let stride =
            self.device.limits().min_uniform_buffer_offset_alignment.max(size_of::<Step>() as u32)
                as usize;
        let mut steps = vec![0u8; stride * num_bits as usize];
        for t in 0..num_bits {
            let at = stride * t as usize;
            steps[at..at + size_of::<Step>()]
                .copy_from_slice(bytemuck::bytes_of(&Step { t, _pad: [0; 3] }));
        }
        let steps_buf = crate::init_buffer(
            &self.device,
            "scrambler_steps",
            &steps,
            wgpu::BufferUsages::UNIFORM,
        );
        (steps_buf, stride as u32)
    }

    fn record(
        &self,
        bind_group: &wgpu::BindGroup,
        stride: u32,
        num_bits: u32,
    ) -> wgpu::CommandEncoder {
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("scrambler_viterbi_enc"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("scrambler_viterbi_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.step_pipeline);
            for t in 0..num_bits {
                pass.set_bind_group(0, bind_group, &[t * stride]);
                pass.dispatch_workgroups(NUM_STATES / WORKGROUP, 1, 1);
            }
            pass.set_pipeline(&self.traceback_pipeline);
            pass.set_bind_group(0, bind_group, &[0]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use twmodem::g3ruh::descrambler::G3ruhDescrambler;

    /// From the 18th bit on, the decoder descrambles every seeded block of
    /// soft bits exactly as the CPU descrambler does the hard decisions.
    /// Before that, the register still holds bits that were never received.
    ///
    /// The soft bits have a magnitude of at least 0.1.  Without that limit,
    /// a sign could be a tie, or a path that disagrees with a sign could
    /// round to the best metric.
    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_scrambler_viterbi_agrees_with_the_cpu_descrambler() {
        let gpu = GpuScramblerViterbi::new().expect("a GPU adapter");
        let synced = REGISTER_LEN as usize;

        for seed in 1..=16 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let len = rng.usize(synced + 1..=gpu.max_bits().min(200));
            let soft: Vec<f32> = (0..len)
                .map(|_| {
                    let magnitude = 0.1 + rng.f32() * 0.9;
                    if rng.bool() { magnitude } else { -magnitude }
                })
                .collect();

            let mut cpu = G3ruhDescrambler::new();
            let expected: Vec<bool> = soft.iter().map(|&s| cpu.descramble_bit(s > 0.0)).collect();
            let got = gpu.decode(&soft).expect("a block within the device's limit");

            assert_eq!(got.len(), len, "seed {seed}");
            assert_eq!(got[synced..], expected[synced..], "seed {seed}");
        }
    }

    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn a_block_longer_than_the_device_binds_is_refused() {
        let gpu = GpuScramblerViterbi::new().expect("a GPU adapter");
        let max = gpu.max_bits();

        assert_eq!(gpu.decode(&vec![1.0; max + 1]), Err(Error::TooLong { bits: max + 1, max }));
    }
}
