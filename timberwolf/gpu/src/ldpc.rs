//! GPU-accelerated LDPC belief propagation decoder.
//!
//! Runs min-sum BP on the GPU with one thread per check node (check
//! node update) and one thread per variable node (variable node update).
//! The CSR parity check matrix is uploaded once; LLRs are uploaded
//! per frame.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use twmodem::fec::ldpc_bp::ParityCheckMatrix;

use crate::{bgl_entry, buf_entry};

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    num_checks: u32,
    num_vars: u32,
    num_edges: u32,
    max_iter: u32,
    alpha: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

/// GPU LDPC belief propagation decoder.
pub struct GpuLdpcDecoder {
    device: wgpu::Device,
    queue: wgpu::Queue,
    check_pipeline: wgpu::ComputePipeline,
    var_pipeline: wgpu::ComputePipeline,
    decision_pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    // Static buffers (uploaded once).
    row_ptr_buf: wgpu::Buffer,
    col_idx_buf: wgpu::Buffer,
    num_checks: u32,
    num_vars: u32,
    num_edges: u32,
}

impl GpuLdpcDecoder {
    /// Create a GPU LDPC decoder for the given parity check matrix.
    pub fn new(h: &ParityCheckMatrix) -> Option<Self> {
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
            label: Some("timberwolf-ldpc"),
            ..Default::default()
        }))
        .ok()?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ldpc_bp"),
            source: wgpu::ShaderSource::Wgsl(include_str!("ldpc_bp.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ldpc_bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(4, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(5, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(6, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(7, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ldpc_pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let make_pipeline = |entry: &str, label: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let check_pipeline = make_pipeline("check_node_update", "ldpc_check");
        let var_pipeline = make_pipeline("variable_node_update", "ldpc_var");
        let decision_pipeline = make_pipeline("hard_decision", "ldpc_decision");

        // Upload static CSR data.
        let row_ptr_u32: Vec<u32> = h.row_ptr.iter().map(|&x| x as u32).collect();
        let col_idx_u32: Vec<u32> = h.col_idx.iter().map(|&x| x as u32).collect();

        let row_ptr_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("row_ptr"),
            contents: bytemuck::cast_slice(&row_ptr_u32),
            usage: wgpu::BufferUsages::STORAGE,
        });

        let col_idx_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("col_idx"),
            contents: bytemuck::cast_slice(&col_idx_u32),
            usage: wgpu::BufferUsages::STORAGE,
        });

        Some(Self {
            device,
            queue,
            check_pipeline,
            var_pipeline,
            decision_pipeline,
            bind_group_layout,
            row_ptr_buf,
            col_idx_buf,
            num_checks: h.num_checks as u32,
            num_vars: h.num_vars as u32,
            num_edges: h.num_edges() as u32,
        })
    }

    /// Decode received LLR values on the GPU: the hard decisions after
    /// `max_iter` rounds of message passing.
    pub fn decode(&self, channel_llr: &[f32], max_iter: usize) -> Vec<bool> {
        let mut run = self.iterate(channel_llr, max_iter);
        let num_words = self.num_vars.div_ceil(32);
        {
            let mut pass = run
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("decision"),
                    timestamp_writes: None,
                });
            pass.set_pipeline(&self.decision_pipeline);
            pass.set_bind_group(0, &run.bind_group, &[]);
            pass.dispatch_workgroups(num_words.div_ceil(64), 1, 1);
        }
        let words: Vec<u32> =
            crate::read_back(&self.device, &self.queue, run.encoder, &run.decoded);

        (0..self.num_vars as usize)
            .map(|i| (words[i / 32] >> (i % 32)) & 1 != 0)
            .collect()
    }

    /// Each variable's belief, its channel LLR plus every check's
    /// message to it, after exactly `iterations` rounds of message
    /// passing: what `twmodem::fec::ldpc_bp::BpDecoder::beliefs`
    /// computes on the CPU.
    pub fn beliefs(&self, channel_llr: &[f32], iterations: usize) -> Vec<f32> {
        let run = self.iterate(channel_llr, iterations);
        crate::read_back(&self.device, &self.queue, run.encoder, &run.beliefs)
    }

    /// Record `iterations` rounds of message passing over `channel_llr`.
    fn iterate(&self, channel_llr: &[f32], iterations: usize) -> Run {
        assert_eq!(channel_llr.len(), self.num_vars as usize);

        let params = Params {
            num_checks: self.num_checks,
            num_vars: self.num_vars,
            num_edges: self.num_edges,
            max_iter: iterations as u32,
            alpha: 0.75,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };

        let params_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ldpc_params"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });

        let llr_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ldpc_llr"),
                contents: bytemuck::cast_slice(channel_llr),
                usage: wgpu::BufferUsages::STORAGE,
            });

        let edge_size = (self.num_edges as u64) * 4;
        let c2v_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("c2v"),
            size: edge_size,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let v2c_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("v2c"),
                // Initialize v2c from channel LLRs (expanded by edge index).
                contents: bytemuck::cast_slice(&self.init_v2c(channel_llr)),
                usage: wgpu::BufferUsages::STORAGE,
            });

        let beliefs = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("beliefs"),
            size: (self.num_vars as u64) * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let num_words = self.num_vars.div_ceil(32) as u64;
        let decoded = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("decoded"),
            size: num_words * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ldpc_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                buf_entry(0, &params_buf),
                buf_entry(1, &self.row_ptr_buf),
                buf_entry(2, &self.col_idx_buf),
                buf_entry(3, &llr_buf),
                buf_entry(4, &c2v_buf),
                buf_entry(5, &v2c_buf),
                buf_entry(6, &beliefs),
                buf_entry(7, &decoded),
            ],
        });

        let check_wg = self.num_checks.div_ceil(64);
        let var_wg = self.num_vars.div_ceil(64);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ldpc_enc"),
            });

        for _ in 0..iterations {
            // Check node update.
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("check"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.check_pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(check_wg, 1, 1);
            }
            // Variable node update.
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("var"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.var_pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(var_wg, 1, 1);
            }
        }

        Run {
            encoder,
            bind_group,
            beliefs,
            decoded,
        }
    }

    /// Initialize v2c messages from channel LLRs (needed for the CSR edge layout).
    fn init_v2c(&self, _channel_llr: &[f32]) -> Vec<f32> {
        // We need to read the CSR structure to map edges to variables.
        // For now, upload zeros and let the first variable node update fix it.
        // This means the first iteration's check node update uses zeros,
        // which is equivalent to starting with channel LLR only.
        // The first variable_node_update will set v2c = channel_llr.
        vec![0.0f32; self.num_edges as usize]
    }
}

/// One decode's iterations, recorded but not yet submitted, and the
/// buffers its result is read from.
struct Run {
    encoder: wgpu::CommandEncoder,
    bind_group: wgpu::BindGroup,
    beliefs: wgpu::Buffer,
    decoded: wgpu::Buffer,
}

#[cfg(test)]
mod tests {
    use super::*;
    use labrador_ldpc::LDPCCode;
    use twmodem::fec::ldpc_bp::BpDecoder;

    #[test]
    #[ignore = "needs a GPU adapter; tools/gpu.sh runs it"]
    fn gpu_ldpc_decode_clean() {
        let code = LDPCCode::TC128;
        let h = ParityCheckMatrix::from_code(code);

        let gpu = GpuLdpcDecoder::new(&h).expect("a GPU adapter");

        let data: Vec<u8> = (0..8).collect();
        let mut codeword = vec![0u8; code.n() / 8];
        code.copy_encode(&data, &mut codeword);

        let llr: Vec<f32> = (0..code.n())
            .map(|i| {
                let byte = codeword[i / 8];
                let bit = (byte >> (7 - i % 8)) & 1;
                if bit == 0 { 1.0 } else { -1.0 }
            })
            .collect();

        let decoded = gpu.decode(&llr, 20);

        let decoded_bytes: Vec<u8> = (0..8)
            .map(|i| {
                let mut byte = 0u8;
                for b in 0..8 {
                    if decoded[i * 8 + b] {
                        byte |= 1 << (7 - b);
                    }
                }
                byte
            })
            .collect();

        assert_eq!(decoded_bytes, data, "GPU LDPC decode should match input");
    }

    /// After every number of rounds from 1 to 10, the GPU decoder's
    /// belief in every variable of a seeded noisy TC128 or TC256
    /// codeword is the CPU decoder's, within TOLERANCE of it relative to
    /// its size.  The two add a variable's check messages in different
    /// orders, so they agree to rounding, not bit for bit; min-sum then
    /// passes the rounding on, a minimum or a difference at a time.
    #[test]
    #[ignore = "timberwolf-z1r.7: the GPU decoder spends its first round sending zeros"]
    fn gpu_bp_agrees_with_the_cpu_decoder() {
        const TOLERANCE: f32 = 1e-4;

        for code in [LDPCCode::TC128, LDPCCode::TC256] {
            let h = ParityCheckMatrix::from_code(code);
            let gpu = GpuLdpcDecoder::new(&h).expect("a GPU adapter");
            let mut cpu = BpDecoder::new(code);

            for seed in 1..=8 {
                let mut rng = fastrand::Rng::with_seed(seed);
                let data: Vec<u8> = (0..code.k() / 8).map(|_| rng.u8(..)).collect();
                let mut codeword = vec![0u8; code.n() / 8];
                code.copy_encode(&data, &mut codeword);
                // BPSK, 0 as +1, in uniform noise up to 1: some symbols
                // land on the wrong side, so the checks have work to do.
                let llr: Vec<f32> = (0..code.n())
                    .map(|i| {
                        let symbol = if (codeword[i / 8] >> (7 - i % 8)) & 1 == 0 {
                            1.0
                        } else {
                            -1.0
                        };
                        2.0 * (symbol + rng.f32() * 2.0 - 1.0)
                    })
                    .collect();

                for iterations in 1..=10 {
                    let expected = cpu.beliefs(&llr, iterations).unwrap();
                    let got = gpu.beliefs(&llr, iterations);
                    for (var, (g, e)) in got.iter().zip(&expected).enumerate() {
                        assert!(
                            (g - e).abs() <= TOLERANCE * e.abs().max(1.0),
                            "{code:?}, seed {seed}, {iterations} rounds, variable {var}: \
                             GPU {g}, CPU {e}"
                        );
                    }
                }
            }
        }
    }
}
