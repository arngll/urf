# DSP properties

The DSP blocks of twmodem, the modem crate, have property tests.  Each
property is a theorem tested over seeded random input, by comparing the
block with a reference that is computed in f64 from the textbook
definition, and never with the code under test.  This document covers
the signal processing.  The framing and FEC codecs have their own
round-trip properties.

## Configuration

What the properties share is in `timberwolf/modem/src/strategy.rs`.
Each property runs 256 cases (`CASES`), drawn from the fixed seed
`0x7477_6473_7031` (`SEED`, `RngSeed::Fixed`).  Every run therefore
draws the same cases, and because a failure can be reproduced without a
regression file, none is written.  Samples are drawn from [-1, 1], since
audio arrives normalized.  The properties of each block are in a
`properties` module beside its `tests` module.

## Tolerances

Let u be the unit roundoff of f32, 2^-24.  A sum of n rounded f32
products is within γ_n·Σ|a_i b_i| of the exact sum, whatever the order
of summation, where γ_n = n·u / (1 - n·u) (Higham, *Accuracy and
Stability of Numerical Algorithms*, §3.1).  Every FIR property uses that
bound as its tolerance.  The SIMD and scalar paths are each compared
with the exact sum, and not with each other.  They differ in the last
bits, because the AVX2 path keeps eight partial sums and the scalar path
one.

## Theorems

**Dot product** (`simd::dot_product`, n up to 300).  The product
computed by the dispatched implementation and the one computed by pulp's
scalar path are each within γ_n·Σ|a_i b_i| of the exact sum.  The empty
product is 0.0, and that of a single nonzero pair is exactly the product
of the two.

**RRC filter** (roll-off 0.1 to 1, 1000 to 16000 baud at 48 kHz, 11 to
129 odd taps).  The response to a unit impulse is exactly the taps in
order, followed by zeros.  The taps are the unit-energy RRC pulse within
1e-5, are symmetric within 1e-6, and have energy 1 within 1e-5.  At
every sample, the output is the convolution of the input with the taps
within γ_N·Σ|h||x|.  The filter is linear (the response to a·x + b·z is
within 4γ_{N+2} of the superposition) and time invariant (a delayed
input gives zeros, then the delayed output within 2γ_N).

The pulse formula is zero over zero at t = ±1/(4α), but random roll-offs
never put a tap there.  A tap does land there at roll-offs 1/4 (9600
baud), 1/3 and 1/2 (12000 baud), so a worked example checks the taps at
those.

The recursive filters below start from rest, and a run of leading zeros
leaves their state exactly zero.  Each is therefore exactly time
invariant: the response to a delayed input is the delayed response, bit
for bit.

**Biquad bandpass** (centers from 300 Hz to 0.4 of the sample rate, Q
0.5 to 5, at 9600, 22050, 44100 and 48000 Hz).  The coefficients are
those of the RBJ cookbook bandpass with 0 dB peak gain, within 1e-6.
Their response is exactly zero at DC and at Nyquist, and is 1 within
1e-5 at the center.  Over 1024 samples the output matches the f64 direct
form I filter within 1e-5, and superposition holds within 1e-5.

**Pre-emphasis** (8 to 96 kHz). The impulse response is 1, then -α,
then zeros, with α = e^(-2π·300/fs) within 1e-7. Each output is
x[n] - α·x[n-1] within 1e-7 + 2u·(|x[n]| + |x[n-1]|), and
superposition holds within 2e-6.

**DC blocker** (pole 0.9 to 0.999).  Over 4096 samples the output
matches the f64 recurrence y[n] = x[n] - x[n-1] + α·y[n-1] within 1e-5.
A constant input c gives c·α^n within 1e-5, which decays to zero and
shows that the filter removes DC.  Superposition holds within 1e-5.  The
G3RUH demodulator uses this filter with pole 0.998.

**AGC** (target 0.1 to 1, attack 1 to 1000 samples, release 1 to 10000).
The envelope stays between the smallest and the largest of the target
and the input magnitudes so far, and every output has the sign of its
input.  When the input has a constant magnitude A, the envelope settles
geometrically: after n samples it is A + (target - A)·(1 - c)^n, where c
is the attack or release rate.  Each output is x·target/envelope within
a relative 1e-4.

**Envelope detector and discriminator.**  The envelope stays between
zero and the largest input magnitude so far.  If the magnitude is a
constant A, the envelope approaches it as A·(1 - (1 - attack)^n), within
a relative 1e-4.  The envelope is monotone in its input.  As a result,
if the mark is at least as strong as the space at every sample, the
discriminator never decides space.

**Polyphase interpolator** (factor 2 to 5, 12 to 96 taps).  The output
is the input with factor - 1 zeros inserted after each sample, filtered
by the prototype.  The prototype is a Blackman-windowed sinc computed in
f64, with a gain of factor and its cutoff at the original Nyquist
frequency, which is 1/(2·factor) of the upsampled rate.  Each output is
within γ_S·Σ|h||x| + 1e-7·Σ|x| of that, where S is the number of taps in
a sub-filter.  A constant input, once settled, comes out at its own
level, within 1e-4 at factor 3.

**Correlator** (windows of 8 to 80 samples at 7200, 9600, 11025, 22050,
44100 and 48000 Hz).  Each output is the mark tone's power minus the
space tone's over the last window of samples, as computed in f64, within
1e-5·(Σ|x|)² over that window.  The same holds for a correlator that is
given any other pair of reference tones from 900 to 2500 Hz, at windows
of 6 to 80 samples.  At the default window of one bit, once the window
has filled, a mark tone of any phase and with an amplitude from 0.01 to
1 decides mark at every sample, and a space tone decides space.

The mark and space powers that a correlator passes to its discriminators
are each tone's power over the window, as computed in f64, within the
same bound.  The power detector multiplies the space power by the square
of the space gain and subtracts it from the mark power.  The magnitude
detector multiplies the square root of the space power by the space gain
and subtracts it from the square root of the mark power.

**Windowed-sinc FIR** (`filter`, 1 to 200 taps, at 7200, 9600, 11025,
22050, 44100 and 48000 Hz).  A lowpass is the Hamming-windowed ideal
lowpass, scaled to unit gain at DC.  A bandpass is the Hamming-windowed
difference of two ideal lowpasses, scaled to unit gain at the middle of
its band.  scipy's `firwin` designs both in the same way.  Each tap
matches the f64 design within 1e-6·(1 + |h|), and worked examples
compare a 7-tap lowpass and a 9-tap bandpass with the taps from
`firwin`.  The filter's response to an impulse is its taps, and each
output is the convolution of the input with the taps within γ_N·Σ|h||x|.

**Input decimator** (`afsk::decimate`, at 7200, 22050, 44100 and 48000
Hz).  The AFSK pipeline bandpasses its input from 900 to 2500 Hz over
3.7 symbols and keeps every factor-th sample.  The factor is the largest
that leaves at least 9600 samples a second, or one when the input is
below 9600 Hz.  The outputs are samples factor - 1, 2·factor - 1, ... of
the f64 convolution of the input with the f64 design, within (γ_N +
2e-6)·Σ|h||x|.

**Fractional delay** (`psk::delay`, 0 to 40 samples).  With a whole
delay, the output is the input that many samples late, bit for bit.
With a fractional delay d, it is (1 - f)·x[n - ⌊d⌋] + f·x[n - ⌊d⌋ - 1],
where f = d - ⌊d⌋, within 2u·(|x[n - ⌊d⌋]| + |x[n - ⌊d⌋ - 1]|).

**Constellation.**  For BPSK and QPSK, every symbol maps to a point of
unit energy (within 1e-6) that demaps to the same symbol.  If noise
leaves the point inside the symbol's decision region (under 1/√2 on each
axis for QPSK, under 1 on the real axis for BPSK), it still demaps to
that symbol, and each LLR has the sign of its bit.  A quarter turn of a
QPSK point changes exactly one bit, because the map is Gray coded.  BPSK
has two points of one bit each, and QPSK four of two bits.

**Costas loop** (loop bandwidth 0.04, noiseless, 1 to 30 samples a
symbol).  As in the demodulator, the loop corrects every sample and
tracks once a symbol.  The property holds for BPSK and QPSK, from any
starting carrier phase and at any carrier offset up to 0.1 radians a
symbol.  From symbol 16 on, the decisions are the sent symbols under one
fixed rotation, which is the loop's phase ambiguity (a quarter turn for
QPSK, a half turn for BPSK).  After 600 symbols the loop's frequency
estimate is the offset within 1e-5 radians a symbol, and its phase
estimate is the carrier's within 0.01 radians, up to that ambiguity.

**Timing recovery.**  Each production loop is given a clean stream of
raised-cosine pulses, which is the shape that its matched filter
delivers.  The stream is a 64-symbol 1010 preamble followed by data with
no run longer than six symbols, which is what NRZI HDLC sends.  It
starts at any fraction of a symbol, and its rate is off by a bounded
error.  From the symbol given in the table on, the recovered symbols are
the sent ones under one alignment, with none dropped or repeated.  The
last eight symbols are not compared, because the demodulator's delay
means that they have not yet come out.

| Loop | Pulse roll-off | Rate error | Correct from |
|------|----------------|------------|--------------|
| AFSK DPLL (`clock_recovery`), correction 0.05 to 0.1 at 22050, 44100 and 48000 Hz | 1 | ±1% | symbol 64 |
| AFSK DPLL at the pipeline's decimated rates, correction 0.05 to 0.35 at 7200, 9600, 11025, 12000 and 16000 Hz | 1 | ±0.75% | symbol 64 |
| Interpolating AFSK DPLL, correction 0.05 to 0.35 at 7200, 9600, 11025, 12000, 16000, 22050, 44100 and 48000 Hz | 1 | ±1% | symbol 64 |
| G3RUH zero-crossing loop (`G3ruh9600Demod`) at 48 kHz | 0.5 | ±0.2% | symbol 64 |
| PSK decision-directed loop (`psk::timing`), 3 to 30 samples a symbol, both rails | 0.25 | ±0.5% | symbol 96 |

At a transition, the AFSK DPLL and the G3RUH zero-crossing loop pull the
phase toward mid-bit by their correction times the distance, as Dire
Wolf's DPLL does.  A transition at the sampling instant is the furthest
from where it should be, so it moves the phase the most.  The
interpolating AFSK DPLL uses linear interpolation to place a transition
between the two samples whose signs differ, and pulls the phase at that
instant.  Its decision is the discriminator's value interpolated to the
instant at which its phase wraps.

Worked examples pin down both of these.  With no correction at 3200 Hz,
it decides mark in a case where the sample at the wrap is negative, and
space where it is positive.  With a correction of 1 at 4800 Hz, a
transition halfway between samples 2 and 3 puts the next decision
halfway between samples 4 and 5.

Two more worked examples each test a loop on a case that once failed.
One is the AFSK DPLL at 48 kHz, correction 0.05, with a stream that
starts 0.006 of a bit from the sampling instant and runs 36 ppm fast.
The other is the G3RUH loop with a stream that starts 0.926 of a bit
late and runs 0.2% slow.
