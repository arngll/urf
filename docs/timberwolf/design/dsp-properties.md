# DSP properties

The DSP blocks of twmodem have property tests: theorems over seeded
random input, each checked against a reference that computes in f64
from the textbook definition, never through the code under test. The
framing and FEC codecs have their own round-trip properties
(timberwolf-z1r.5); this document covers the signal processing.

## Configuration

`modem/src/strategy.rs` holds what the properties share: 256 cases a
property (`CASES`), drawn from the fixed seed `0x7477_6473_7031`
(`SEED`, `RngSeed::Fixed`), so every run draws the same cases and a
failure reproduces. Samples are drawn from [-1, 1], as audio arrives
normalized. Each block's properties live in a `properties` module
beside its `tests` module.

## Tolerances

u is the unit roundoff of f32, 2^-24. A sum of n rounded f32 products
is within γ_n·Σ|a_i b_i| of the exact sum in any order of summation,
γ_n = n·u / (1 - n·u) (Higham, *Accuracy and Stability of Numerical
Algorithms*, §3.1). That bound is the stated tolerance of every FIR
property, so the SIMD and scalar paths are held to the same exact
bound rather than to each other: the AVX2 path sums eight lanes and
the scalar path one, and they differ in the last bits.

## Theorems

**Dot product** (`simd::dot_product`, n up to 300). The dispatched
product and pulp's scalar path are each within γ_n·Σ|a_i b_i| of the
exact sum. The empty product is 0.0 and a single nonzero pair is its
product exactly.

**RRC filter** (roll-off 0.1 to 1, 1000 to 16000 baud at 48 kHz, 11 to
129 odd taps). The response to a unit impulse is the taps in order,
exactly, then zeros. The taps are the unit-energy RRC pulse within
1e-5, symmetric within 1e-6, with energy 1 within 1e-5. The output is
the convolution of the input with the taps within γ_N·Σ|h||x| at every
sample. The filter is linear (a·x + b·z within 4γ_{N+2} of the
superposition) and time invariant (a delayed input gives zeros, then
the delayed output within 2γ_N).
Random roll-offs never put a tap at t = ±1/(4α), where the pulse
formula is zero over zero, so a worked example checks the taps at roll-offs
1/4 (9600 baud), 1/3 and 1/2 (12000 baud), where a tap lands there.
