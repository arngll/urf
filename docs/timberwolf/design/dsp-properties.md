# DSP properties

The DSP blocks of twmodem, the modem crate, have property tests:
theorems over seeded random input, each checked against a reference that
computes in f64 from the textbook definition, never through the code
under test. This document covers the signal processing; the framing and
FEC codecs have their own round-trip properties.

## Configuration

`timberwolf/modem/src/strategy.rs` holds what the properties share. Each
property runs 256 cases (`CASES`), drawn from the fixed seed
`0x7477_6473_7031` (`SEED`, `RngSeed::Fixed`). Every run therefore draws
the same cases, and a failure reproduces without a regression file, so
none is written. Samples are drawn from [-1, 1], as audio arrives
normalized. Each block's properties live in a `properties` module beside
its `tests` module.

## Tolerances

u is the unit roundoff of f32, 2^-24. A sum of n rounded f32 products is
within γ_n·Σ|a_i b_i| of the exact sum in any order of summation,
γ_n = n·u / (1 - n·u) (Higham, *Accuracy and Stability of Numerical
Algorithms*, §3.1). That bound is the stated tolerance of every FIR
property. The SIMD and scalar paths are each held to it rather than to
each other, because the AVX2 path sums eight lanes and the scalar path
one, and they differ in the last bits.

## Theorems

**Dot product** (`simd::dot_product`, n up to 300). The dispatched
product and pulp's scalar path are each within γ_n·Σ|a_i b_i| of the
exact sum. The empty product is 0.0 and a single nonzero pair is its
product exactly.

**RRC filter** (roll-off 0.1 to 1, 1000 to 16000 baud at 48 kHz, 11 to
129 odd taps). The response to a unit impulse is the taps in order,
exactly, then zeros. The taps are the unit-energy RRC pulse within 1e-5,
symmetric within 1e-6, with energy 1 within 1e-5. The output is the
convolution of the input with the taps within γ_N·Σ|h||x| at every
sample. The filter is linear (a·x + b·z within 4γ_{N+2} of the
superposition) and time invariant (a delayed input gives zeros, then the
delayed output within 2γ_N). Random roll-offs never put a tap at
t = ±1/(4α), where the pulse formula is zero over zero. A tap does land
there at roll-offs 1/4 (9600 baud), 1/3 and 1/2 (12000 baud), so a
worked example checks the taps at those.

The recursive filters start from rest, and a run of leading zeros leaves
their state exactly zero. Each is therefore time invariant exactly: the
response to a delayed input is the delayed response, bit for bit.

**Biquad bandpass** (centers from 300 Hz to 0.4 of the sample rate, Q
0.5 to 5, at 9600, 22050, 44100 and 48000 Hz). The coefficients are
the RBJ cookbook bandpass with 0 dB peak gain within 1e-6. Their
response is exactly zero at DC and at Nyquist, and 1 within 1e-5 at
the center. Over 1024 samples the output is the f64 direct form I
filter within 1e-5, and superposition holds within 1e-5.

**Pre-emphasis** (8 to 96 kHz). The impulse response is 1, then -α,
then zeros, with α = e^(-2π·300/fs) within 1e-7. Each output is
x[n] - α·x[n-1] within 1e-7 + 2u·(|x[n]| + |x[n-1]|), and
superposition holds within 2e-6.

**DC blocker** (pole 0.9 to 0.999). Over 4096 samples the output is the
f64 recurrence y[n] = x[n] - x[n-1] + α·y[n-1] within 1e-5. A constant c
gives c·α^n within 1e-5, which is how the filter removes DC.
Superposition holds within 1e-5. The G3RUH demodulator uses this filter
with pole 0.998.

**AGC** (target 0.1 to 1, attack 1 to 1000 samples, release 1 to 10000).
The envelope stays between the smallest and largest of the target and
the input magnitudes so far, and every output has its input's sign. A
constant magnitude A settles geometrically: the envelope after n
samples is A + (target - A)·(1 - c)^n, c the attack or release rate,
and each output is x·target/envelope within a relative 1e-4.

**Envelope detector and discriminator.** The envelope stays between
zero and the largest input magnitude so far, and approaches a constant
magnitude A as A·(1 - (1 - attack)^n) within a relative 1e-4. The
envelope is monotone in its input, so a mark never weaker than the
space, sample by sample, never decides space.

**Polyphase interpolator** (factor 2 to 5, 12 to 96 taps). The output is
the input with factor - 1 zeros after each sample, filtered by the
prototype: a Blackman-windowed sinc computed in f64 with its cutoff at
the original Nyquist frequency, 1/(2·factor) of the upsampled rate, and
a gain of factor. Each output is within γ_S·Σ|h||x| + 1e-7·Σ|x| of that,
where a sub-filter has S taps. A settled constant comes out at its own
level, within 1e-4 at factor 3.

**Correlator** (windows of 8 to 80 samples at 7200, 9600, 11025, 22050,
44100 and 48000 Hz). Each output is the mark tone's power minus the
space tone's over the last window of samples, computed in f64, within
1e-5·(Σ|x|)² over that window. The same holds for a correlator given any
other pair of reference tones from 900 to 2500 Hz, at windows of 6 to 80
samples. At the default one-bit window, once the window has filled, a
mark tone of any phase and amplitude from 0.01 to 1 decides mark at
every sample, and a space tone decides space. The mark and space powers
a correlator hands its discriminators are each tone's power over the
window, computed in f64, within the same bound. The power detector
subtracts the space power times the square of the space gain from the
mark power. The magnitude detector subtracts the square root of the
space power times the space gain from the square root of the mark power.

**Windowed-sinc FIR** (`filter`, 1 to 200 taps, at 7200, 9600, 11025,
22050, 44100 and 48000 Hz). A lowpass is the Hamming-windowed ideal
lowpass, scaled to unit gain at DC. A bandpass is the Hamming-windowed
difference of two ideal lowpasses, scaled to unit gain at the middle of
its band. scipy's `firwin` designs both the same way. Each tap is the
f64 design within 1e-6·(1 + |h|), and worked examples hold a 7-tap
lowpass and a 9-tap bandpass to `firwin`'s taps. The filter's response
to an impulse is its taps, and each output is the convolution of the
input with the taps within γ_N·Σ|h||x|.

**Input decimator** (`afsk::decimate`, at 7200, 22050, 44100 and 48000
Hz). The AFSK pipeline bandpasses its input from 900 to 2500 Hz over 3.7
symbols and keeps every factor-th sample. The factor is the largest that
leaves at least 9600 samples a second, or one when the input is below
9600 Hz. Its outputs are samples factor - 1, 2·factor - 1, ... of the
f64 convolution of the input with the f64 design, within
(γ_N + 2e-6)·Σ|h||x|.

**Fractional delay** (`psk::delay`, 0 to 40 samples). A whole delay
is the input that many samples late, bit for bit. A fractional delay d
is (1 - f)·x[n - ⌊d⌋] + f·x[n - ⌊d⌋ - 1], f = d - ⌊d⌋, within
2u·(|x[n - ⌊d⌋]| + |x[n - ⌊d⌋ - 1]|).

**Constellation.** For BPSK and QPSK every symbol maps to a point of
unit energy (within 1e-6) that demaps to itself. Noise that stays inside
the symbol's decision region (under 1/√2 on each axis for QPSK, under 1
on the real axis for BPSK) still demaps to it, and each LLR has the sign
of its bit. A quarter turn of a QPSK point changes exactly one bit,
because the map is Gray coded. BPSK has two points of one bit each, and
QPSK four of two bits.

**Costas loop** (loop bandwidth 0.04, noiseless, 1 to 30 samples a
symbol, correcting every sample and tracking once a symbol as the
demodulator runs it). For BPSK and QPSK, any starting carrier phase and
any carrier offset up to 0.1 radians a symbol, the decisions from symbol
16 on are the sent symbols under one fixed rotation, which is the loop's
phase ambiguity (a quarter turn for QPSK, a half turn for BPSK). After
600 symbols the loop's frequency estimate is the offset within 1e-5
radians a symbol, and its phase estimate is the carrier's within 0.01
radians, up to that ambiguity.

**Timing recovery.** Each production loop receives a clean stream of
raised-cosine pulses, the shape its matched filter delivers. The stream
is a 64-symbol 1010 preamble, then data with no run longer than six
symbols, as NRZI HDLC sends. It starts at any fraction of a symbol and
runs at a bounded rate error. From a stated symbol on, the recovered
symbols are the sent ones under one alignment, with none dropped or
repeated. The last eight symbols are not compared, because a
demodulator's delay holds them back.

| Loop | Pulse roll-off | Rate error | Correct from |
|------|----------------|------------|--------------|
| AFSK DPLL (`clock_recovery`), correction 0.05 to 0.1 at 22050, 44100 and 48000 Hz | 1 | ±1% | symbol 64 |
| AFSK DPLL at the pipeline's decimated rates, correction 0.05 to 0.35 at 7200, 9600, 11025, 12000 and 16000 Hz | 1 | ±0.75% | symbol 64 |
| Interpolating AFSK DPLL, correction 0.05 to 0.35 at 7200, 9600, 11025, 12000, 16000, 22050, 44100 and 48000 Hz | 1 | ±1% | symbol 64 |
| G3RUH zero-crossing loop (`G3ruh9600Demod`) at 48 kHz | 0.5 | ±0.2% | symbol 64 |
| PSK decision-directed loop (`psk::timing`), 3 to 30 samples a symbol, both rails | 0.25 | ±0.5% | symbol 96 |

At a transition, the AFSK DPLL and the G3RUH zero-crossing loop pull the
phase toward mid-bit by their correction times the distance, as Dire
Wolf's DPLL does. A transition at the sampling instant is the furthest
off, so it moves the phase the most. The interpolating AFSK DPLL uses
linear interpolation to place a transition between the two samples whose
signs differ, and pulls the phase at that instant. It decides on the
discriminator interpolated to the instant its phase wraps. Worked
examples fix both. With no correction at 3200 Hz it decides mark where
the sample at the wrap is negative and space where it is positive. With
a correction of 1 at 4800 Hz, a transition halfway between samples 2 and
3 puts the next decision halfway between samples 4 and 5.

Two more worked examples each hold a loop at a case that once failed.
One is the AFSK DPLL at 48 kHz, correction 0.05, with a stream starting
0.006 of a bit from the sampling instant and running 36 ppm fast. The
other is the G3RUH loop with a stream starting 0.926 of a bit late and
running 0.2% slow.
