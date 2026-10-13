# Shared modem composition

The daemon and deterministic channel measurements use the same composition
in twmodem::channel. Device access, audio/IQ conversion, PTT, clocks,
telemetry, deduplication and gRPC delivery remain daemon responsibilities.
The daemon modules stay private.

The transmitter owns framing, lead/tail serialization, modulation-specific
line encoding, FEC, pulse shaping and DSSS spreading. Its output distinguishes
real samples from complex IQ. The caller adapts IQ to its audio device or
applies channel impairments directly in the corresponding sample domain.
Packet encoding and explicit bit bursts drain PSK pulse-shaping and stagger
state before returning. Raw modulation remains streaming across calls.

Receivers accept real samples for AFSK and G3RUH and complex IQ for PSK.
They own persistent demodulator, line decoder, FEC and frame decoder state.
AFSK uses the same pipeline path specifications as the decode gate and daemon.
Each AFSK conditioning group bandpasses its input from 900 to 2500 Hz
(a Hamming-windowed FIR spanning 3.7 symbols) and keeps every factor-th
sample, the factor the largest that leaves at least 9600 samples a
second, so the correlators, low-pass filters and DPLLs run at 9600 to
19200 samples a second, or at the input rate below 9600 Hz. Each
correlator group correlates against its own pair of reference tones and
hands the mark and space powers to the discriminators after it. Each
discriminator takes the space tone, scaled by its space gain, from the
mark tone, as powers or as magnitudes (the square roots of the powers,
pymodem's detector), and may low-pass the result (a Hamming-windowed FIR
at 1400 Hz spanning 2.5 symbols) before its DPLLs. A DPLL either decides
on the discriminator sample at which its phase wraps, or interpolates
both the instant of a transition and the decision between samples. Paths
that differ only after the correlator share it, and the pipeline returns
each path's symbols in the order of its specifications. The input
bandpass and the discriminator low-pass are pymodem's
(`afsk_1200_ax25_super_opt`), whose eight chains recovered frames the
earlier paths, which had neither, missed (timberwolf-z1r.96). Six paths
over those knobs, their DPLL phase corrections searched jointly within
0.05 to 0.35, where the DPLL's timing property holds, decoded 2937
frames on the decode-gate AFSK tracks (timberwolf-z1r.57).

Frames pymodem decoded and those six paths missed (timberwolf-z1r.73,
.74, .85, .86, .87) depended on three things pymodem's chains do and
they did not: at 4 dB its 1600/1800 chain decodes frames 40 and 62 only
with the magnitude detector; its slicer at 7200 Hz decides half a
sample from where the DPLL did, and a DPLL that interpolates raises a
path from 18 to 30 frames at 5 dB; and its space gains of 1.25 to 2.75
recover the de-emphasized wa8lmf02. The ten production paths were
chosen from 2754 candidates over detector, space gain (1, 1.4, 2),
interpolation, correction (0.03 to 0.3), window (1, 1.25, 1.5 symbols),
tone pair (1200/2200, 1300/2100, 1600/1800), low-pass and
pre-emphasis, with corrections of at least 0.05 and only candidates that
decode every frame of the noiseless modem-test-snr track. The first six
each decode at least the count of the path they replace on every
decode-gate track, the union no fewer on any track, and the four added
recover the most of the listed frames, then the most frames: 2966 on
the decode-gate AFSK tracks, all but two of the 108 listed. Those two,
on wa8lmf02, decode only on candidates that pre-emphasize and also gain
the space tone by 2; none that decodes the first decodes more than 98 of
the noiseless frames, and the second would take an eleventh path. The
ten run on seven correlators; on 120 s of wa8lmf04 at 48 kHz the
receiver, with HDLC, FX.25 and IL2P, takes 7.44e9 user instructions,
reading the WAV included, against 8.26e9 for the six paths before the
correlator was made one pass (timberwolf-z1r.111, .112).
PSK evaluates four fixed quadrant hypotheses with independent persistent
FEC and frame state, and for O-QPSK the same four with their rails re-paired
one rail back. It includes DSSS chip acquisition and the byte decoder
when that framing is enabled. Processing a sample slice returns decoded or rejected frame events,
without reading clocks or updating daemon telemetry.

Each decoded event includes framing, validated payload and RS correction
count. Rejected events identify the failing framing so daemon failure metrics
retain their prior behavior. The daemon attaches reception metadata and
applies its existing duplicate suppression when delivering successful events.

Framing codecs remain in twl2. twmodem depends on that crate to compose them
with signal processing. It does not depend on twaudio, avoiding a dependency
cycle and preventing device-specific behavior from entering measurements.

Existing configured waveform and exact-payload regressions govern the
extraction. Deterministic channel tests additionally require clean recovery
for every listed modulation, coding and framing profile before a baseline
can be initialized.

## Deterministic channel measurements

The testutil channel binary generates four 48-byte AX.25 payloads with
ChaCha8 seed 42. Each profile transmits those payloads through the shared
modem composition. Complete bursts are concatenated before applying channel
conditions; the receiver retains state across all four frames and processes
1024-sample slices. Clean controls bypass channel transformations.

The fixed matrix contains 43 profiles and 1140 cases: one clean control per
profile; SNR values -6, 0, 6, 12 and 18 dB at zero offset, +25 Hz, +100 ppm,
and combined -25 Hz/-100 ppm; a de-emphasis case at each SNR for AFSK; and,
for the 37 profiles that transmit I/Q, a phase condition: a second clean
control and a case at each SNR in which each of the four keyings is turned
by its own carrier phase (timberwolf-z1r.106). The phases are uniform in
[0, 2 pi), drawn from stream 1 of a ChaCha8 generator seeded with the run's
noise seed, apart from the noise's stream 0, so a seed's noise is the same
with and without them. The other cases start every keying at phase 0,
where the receiver's carrier loop starts, and so never test carrier
acquisition on carrier; without the phase condition the 0x1b fill's false
lock under O-QPSK went unseen (timberwolf-z1r.100). The phase clean control
holds the receiver to every frame from the phases each seed draws.
The six legacy profiles combine AFSK/G3RUH with HDLC/FX.25/IL2P. The 36 PSK
profiles combine QPSK/O-QPSK, 1600/16000 symbols per second,
uncoded/Viterbi/LDPC, and those three framings. DSSS uses O-QPSK at 16000
symbols per second with IEEE 802.15.4 framing.

Channel transformations operate at 48000 samples per second in this order:

1. AFSK de-emphasis uses a unity-DC-gain single pole at 300 Hz, initially
   zero: y[n] = (1-a)x[n] + a y[n-1], a = exp(-2 pi 300 / 48000).
2. Frequency offset multiplies complex samples by exp(j 2 pi f n / 48000).
   Real waveforms first become analytic signals using RustFFT: preserve DC
   and the even-length Nyquist bin, double positive-frequency bins, zero
   negative-frequency bins, inverse transform and divide by the length.
   This finite-capture DFT uses periodic boundaries without padding. Take
   the real part after translation for real-sample modems.
3. Clock drift linearly interpolates at input position
   n(1 + ppm / 1000000). Positive drift shortens the received capture.
   Emit positions through the last input sample; do not extrapolate.
4. AWGN uses measured mean sample power after the preceding transformations.
   Noise variance is power / 10^(SNR/10); complex noise splits that variance
   equally between independently sampled I and Q components. rand_distr
   StandardNormal uses a fresh ChaCha8 stream for each case, seeded with the
   run's noise seed (42, or the N of `--seed N`), separate from payload
   generation, which stays at seed 42. Within one run the paired noise
   realizations remain fixed across SNR points. This is sample SNR, not
   Eb/N0.

Numerical specifications fix signed rotations, even/odd analytic tones,
DC/Nyquist handling, signed interpolation and the de-emphasis impulse.
Seeded noise checks fix repeatability, zero-mean tolerances and component
power tolerances over 65536 samples. Full-sweep tests require the exact
matrix and payload identities, byte-identical repeated reports, no unknown
decoded payloads, and all four payloads at every clean control.

The analytic-signal convention follows the
[SciPy Hilbert definition](https://docs.scipy.org/doc/scipy/reference/generated/scipy.signal.hilbert.html);
transform normalization follows [RustFFT](https://docs.rs/rustfft/6.4.1/rustfft/).

## Channel gate

tools/channel.sh measures the matrix once for each noise seed 1 through 20,
running at most `CHANNEL_JOBS` measurements at once (8 when it is unset),
and tools/channel.jq compares the
result with tools/channel-baseline.json. The baseline records the seed set
and, for each case, its parameters, transmitted identities, the total number
of unique decodes over the 20 seeds (the minimum) and the sample standard
deviation sigma of the per-seed counts. With N = 20 seeds and z = 3:

- A case's total may not fall below minimum - ceil(z sigma sqrt(2N)). A case
  with sigma 0 takes sigma^2 = 1/N, so its total may not fall below
  minimum - ceil(z sqrt(2)) = minimum - 5.
- Over the cases with sigma > 0, the sum of totals may not fall below the
  sum of minima - ceil(z sqrt(sum of 2N sigma^2)). A real regression moves
  many cases the same way and fails this bound even when each case stays
  within its own; a change that only moves noise alignment moves cases both
  ways, and those moves cancel in the sum.
- Every clean control recovers each transmitted frame at every seed.
- The IL2P header-only frames decoded that were never sent, totalled over
  every case, may not rise above the baseline's total of its cases'
  `wrong`, as `il2p-wire.md` says.
- No decode is a frame that was not transmitted, and the seed set, case
  set, parameters and transmitted identities match the baseline.

sqrt(2N) sigma is the standard deviation of the difference between two
sums of N independent per-seed counts, so each bound is a z-sigma bound on
the difference between the baseline and a measurement whose noise has been
redrawn.

The bound comes from a sweep of the full 918-case matrix over seeds 1
through 20 and 42 on 9727b345. 292 cases vary with the seed, and 60 cases
counted more than half a frame above their 20-seed mean at seed 42 alone,
so a single-seed minimum records luck. The sweep models a change that only
moves noise alignment by comparing the sum over seeds 1..N with the sum
over the next N seeds:

- Held exactly, per case: 212 cases differ at N = 4 (largest difference
  11), 260 at N = 8 (14), 264 at N = 10 (14). Summing over curves or
  profiles does not help: at N = 8, 139 of 218 curves and 40 of 43 profiles
  differ, and the matrix total differs by 73.
- A fixed per-case tolerance k: at N = 8, 53 cases still exceed k = 4 and 10
  exceed k = 8.
- z sqrt(2N) sigma, with sigma taken over all 20 seeds: z = 2 fails 9, 7
  and 5 cases at N = 4, 8 and 10; z = 3 fails none.
- The same bound with sigma taken from only the N seeds being compared
  fails 31, 21 and 15 cases at z = 3, mostly cases with no spread over those
  N seeds that vary over the others. The gate therefore measures sigma over
  the same 20 seeds it checks.
- The aggregate bound, halves 1..10 against 11..20 and odd against even
  seeds, both directions: the noisy sums move by 10 and 28 frames against
  a bound of 202, and no case fails its own bound.

A sigma of 0 does not say a case has no noise, only that its noise was
too rare to show in N seeds. N integer counts that are not all equal have
a sample variance of at least 1/N, reached when one seed counts one frame
fewer than the rest, so 1/N is the resolution of the estimate, and a case
with sigma 0 is bounded as a case whose seeds lost one frame once. The
baselines show it: their smallest sigma above 0 is 1/sqrt(20) = 0.2236,
and of the 6 dB Viterbi K=7 HDLC cases of qpsk16000, combined and drift
sit at 119 frames of 120 with that sigma, noise and phase at 120 with
sigma 0; main loses about 0.5% of those frames over 40 seeds
(timberwolf-z1r.134). Held exactly, a case with sigma 0 blocked on the one
frame its neighbours lose by chance.

Modelling a case's lost frames as Poisson, a case whose expected loss over
the N seeds is 1, the variance the floor takes, loses 6 or more in a
measurement with probability 5.9e-4, under the one-sided z = 3 tail of
1.35e-3; the tail stays under it up to an expected loss of 1.17, where the
baseline's chance of losing none is 0.31. The floor moves no case with
sigma above 0, since no such case has a variance below 1/N, and leaves the
sum over the noisy cases as it was. Three other bounds were considered:

- A binomial floor from a stated per-frame loss rate: the rate is a number
  chosen, not measured, and one rate does not fit profiles whose frames
  differ in length and coding.
- A sigma pooled over the noisy cases of the same profile: those cases sit
  on the waterfall below, and pooled over them sigma is 0.28 to 0.83 frames
  for the Viterbi K=7 HDLC profiles, a spread of 6 to 16 frames that
  depends on how many waterfall cases a profile has.
- Fisher's exact test of the measurement's losses against the baseline's
  none: given m lost frames in the two together, all m in the measurement
  has probability 2^-m, so it admits 9 lost frames, almost twice the
  floor's 5.

Baseline updates require an explicit tools/channel.sh --rebaseline in a
separate commit. `--rebaseline` prints the comparison with the old baseline
and writes the measured baseline whether or not that comparison blocks, so
an approved change to a count that blocks goes through the tool
(timberwolf-z1r.138). It never lowers a minimum: each case's minimum is
the larger of the old baseline's minimum and the measured total, and a case
new to the baseline takes its measured total. Sigma and the wrong count are
written as measured (timberwolf-z1r.141).

## Every-phase run

`tools/channel.sh --every-phase` (`tools/channel-every-phase.sh`) runs the
whole matrix with every keying of every I/Q case turned by its own seeded
phase, as the phase condition turns its own cases, and compares it with
`tools/channel-every-phase-baseline.json` under the channel gate's rules,
with its own list of allowed frames, `tools/channel-every-phase-allowed.json`:
an allowed frame belongs to one realization of noise and phase, and the
turned keyings are another.
It is not a commit-time check: `tools/daily.sh` runs it after the channel
gate, and it runs on demand (timberwolf-z1r.109).

It runs in two steps, each at most `CHANNEL_JOBS` seeds at once. `channel --every-phase --seed N --record DIR` writes
each case's received samples, after every impairment, to
`DIR/CASE.iq` (I/Q, interleaved little-endian f32) or `DIR/CASE.f32`
(real samples), and reports what was sent; `channel --every-phase --seed
N --replay DIR` then measures the receivers on those recordings, giving the
report a direct `--every-phase` measurement gives. The recordings, about
one set a seed under `target/channel-every-phase/`, stay until the next
run replaces them, so a case that fails can be replayed alone (`--case
NAME`, repeatable) or its samples handed to another decoder.
