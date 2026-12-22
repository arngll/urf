# Shared modem composition

timberwolf's daemon and the deterministic channel measurements use the
same modem composition, `twmodem::channel`. Device access, audio/IQ
conversion, PTT, clocks, telemetry, deduplication and gRPC delivery are
the daemon's responsibilities. The daemon modules stay private.

The transmitter owns framing, lead/tail serialization,
modulation-specific line encoding, FEC, pulse shaping and DSSS
spreading. Its output distinguishes real samples from complex IQ. The
caller either adapts IQ to its audio device or applies channel
impairments directly in the corresponding sample domain. Encoding a
packet or an explicit burst of bits drains the PSK pulse-shaping and
stagger state before it returns. Raw modulation keeps that state, and so
streams across calls.

Receivers accept real samples for AFSK and G3RUH and complex IQ for PSK.
They own persistent demodulator, line decoder, FEC and frame decoder
state.

The AFSK receiver uses the same pipeline path specifications as the
decode check and the daemon. Each conditioning group bandpasses its
input from 900 to 2500 Hz (a Hamming-windowed FIR spanning 3.7 symbols)
and keeps every factor-th sample. The factor is the largest that leaves
at least 9600 samples a second, so the correlators, low-pass filters and
DPLLs run at 9600 to 19200 samples a second, or at the input rate when
that is below 9600 Hz. Each correlator group correlates against its own
pair of reference tones and passes the mark and space powers to its
discriminators. Each discriminator scales the space tone by its space
gain and subtracts it from the mark tone, either as powers or as
magnitudes (the square roots of the powers, as pymodem's detector does).
It may then low-pass the result (a Hamming-windowed FIR at 1400 Hz
spanning 2.5 symbols) before its DPLLs. A DPLL either decides on the
discriminator sample at which its phase wraps, or interpolates both the
instant of a transition and the decision between samples. Paths that
differ only after the correlator share it, and the pipeline returns each
path's symbols in the order of its specifications.

The input bandpass and the discriminator low-pass are pymodem's
(`afsk_1200_ax25_super_opt`), whose eight chains recover frames that
paths with neither filter miss. Six paths with those filters, their DPLL
phase corrections searched jointly within 0.05 to 0.35, where the DPLL's
timing property holds, decoded 2937 frames on the decode check's AFSK
tracks. The frames that pymodem decoded and those six paths missed, the
listed frames below, depended on three things that pymodem's chains do
and the paths did not. At 4 dB its 1600/1800 chain decodes frames 40 and
62 only with the magnitude detector. Its slicer at 7200 Hz decides half
a sample from where the DPLL did, and a DPLL that interpolates raises a
path from 18 to 30 frames at 5 dB. Its space gains of 1.25 to 2.75
recover the de-emphasized wa8lmf02.

The ten production paths were therefore chosen from 2754 candidates over
detector, space gain (1, 1.4, 2), interpolation, correction (0.03 to
0.3), window (1, 1.25, 1.5 symbols), tone pair (1200/2200, 1300/2100,
1600/1800), low-pass and pre-emphasis. Only corrections of at least 0.05
were allowed, and only candidates that decode every frame of the
noiseless modem-test-snr track. The first six each decode at least the
count of the path they replaced on every one of the check's tracks, and
their union decodes no fewer on any track. The other four recover the
most of the listed frames, then the most frames. The ten decode 2966
frames on the check's AFSK tracks, including all but two of the 108
listed. Those two, on wa8lmf02, decode only on candidates that
pre-emphasize and also gain the space tone by 2. No candidate that
decodes the first decodes more than 98 of the noiseless frames, and the
second would take an eleventh path. The ten run on seven correlators. On
120 s of wa8lmf04 at 48 kHz the receiver, with HDLC, FX.25 and IL2P,
takes 7.44e9 user instructions, reading the WAV included. Six paths took
8.26e9 before the correlator was made one pass.

The PSK receiver evaluates four fixed quadrant hypotheses with
independent persistent FEC and frame state, and for O-QPSK the same four
with their rails re-paired one rail back. It includes DSSS chip
acquisition and the byte decoder when that framing is enabled.

Processing a slice of samples returns decoded or rejected frame events,
without reading clocks or updating daemon telemetry. Each decoded event
carries the framing, the validated payload and the RS correction count.
A rejected event identifies the framing that failed, which the daemon
needs for its failure metrics. The daemon attaches reception metadata
and suppresses duplicates when it delivers successful events.

The framing codecs are in twl2, and twmodem depends on that crate to
compose them with signal processing. twmodem does not depend on twaudio,
which avoids a dependency cycle and keeps device-specific behavior out
of the measurements.

Tests of the configured waveforms and of exact payloads cover the
composition. The deterministic channel tests additionally require clean
recovery for every listed modulation, coding and framing profile before
a baseline can be initialized.

## Deterministic channel measurements

testutil's `channel` binary generates four 48-byte AX.25 payloads with
ChaCha8 seed 42. Each profile transmits those payloads through the
shared modem composition. Complete bursts are concatenated before the
channel conditions are applied. The receiver keeps its state across all
four frames and processes 1024-sample slices. Clean controls bypass the
channel transformations.

The fixed matrix contains 43 profiles and 1140 cases. The six legacy
profiles combine AFSK/G3RUH with HDLC/FX.25/IL2P. The 36 PSK profiles
combine QPSK/O-QPSK, 1600/16000 symbols per second,
uncoded/Viterbi/LDPC, and those three framings. The DSSS profile is
O-QPSK at 16000 symbols per second with IEEE 802.15.4 framing.

Every profile has one clean control, and cases at SNR values -6, 0, 6,
12 and 18 dB at zero offset, +25 Hz, +100 ppm, and combined -25 Hz/-100
ppm. AFSK also has a de-emphasis case at each SNR. The 37 profiles that
transmit I/Q also have a phase condition: a second clean control and a
case at each SNR in which each of the four keyings is turned by its own
carrier phase. The phases are uniform in [0, 2 pi), drawn from stream 1
of a ChaCha8 generator seeded with the run's noise seed. The noise is
stream 0, so a seed's noise is the same with and without them.

The other cases start every keying at phase 0, where the receiver's
carrier loop starts, so they never test carrier acquisition when the
signal is on carrier. The false lock of the 0x1b fill under O-QPSK, for
example, shows only under the phase condition. The phase clean control
requires the receiver to recover every frame from the phases each seed
draws.

Channel transformations operate at 48000 samples per second in this
order:

1. AFSK de-emphasis uses a unity-DC-gain single pole at 300 Hz,
   initially zero: y[n] = (1-a)x[n] + a y[n-1], a = exp(-2 pi
   300 / 48000).
2. Frequency offset multiplies complex samples by exp(j 2 pi f
   n / 48000). Real waveforms first become analytic signals using
   RustFFT: preserve DC and the even-length Nyquist bin, double
   positive-frequency bins, zero negative-frequency bins, inverse
   transform and divide by the length. This finite-capture DFT uses
   periodic boundaries without padding. Take the real part after
   translation for real-sample modems.
3. Clock drift linearly interpolates at input position
   n(1 + ppm / 1000000). Positive drift shortens the received capture.
   Emit positions through the last input sample; do not extrapolate.
4. AWGN uses measured mean sample power after the preceding
   transformations. Noise variance is power / 10^(SNR/10); complex noise
   splits that variance equally between independently sampled I and Q
   components. rand_distr StandardNormal uses a fresh ChaCha8 stream for
   each case, seeded with the run's noise seed (42, or the N of `--seed
   N`), separate from payload generation, which stays at seed 42. Within
   one run the paired noise realizations stay fixed across SNR points.
   This is sample SNR, not Eb/N0.

Numerical tests specify signed rotations, even/odd analytic tones,
DC/Nyquist handling, signed interpolation and the de-emphasis impulse.
Seeded noise tests specify repeatability, and tolerances for the zero
mean and the component power over 65536 samples. Full-sweep tests
require the exact matrix and payload identities, byte-identical repeated
reports, no unknown decoded payloads, and all four payloads at every
clean control.

The analytic-signal convention follows the [SciPy Hilbert
definition](https://docs.scipy.org/doc/scipy/reference/generated/scipy.signal.hilbert.html);
transform normalization follows
[RustFFT](https://docs.rs/rustfft/6.4.1/rustfft/).

## Channel gate

`tools/channel.sh` measures the matrix once for each noise seed 1
through 20, running at most `CHANNEL_JOBS` measurements at once (8 when
it is unset), and `tools/channel.jq` compares the result with
`tools/channel-baseline.json`. The baseline records the seed set and,
for each case, its parameters, transmitted identities, the total number
of unique decodes over the 20 seeds (the minimum) and the sample
standard deviation sigma of the per-seed counts. With N = 20 seeds and
z = 3:

- A case's total may not fall below minimum - ceil(z sigma sqrt(2N)). A
  case with sigma 0 is given sigma^2 = 1/N, so its total may not fall
  below minimum - ceil(z sqrt(2)) = minimum - 5.
- Over the cases with sigma > 0, the sum of totals may not fall below
  the sum of minima - ceil(z sqrt(sum of 2N sigma^2)). A real regression
  moves many cases the same way, and fails this bound even when each
  case stays within its own. A change that only moves noise alignment
  moves cases both ways, and those moves cancel in the sum.
- Every clean control recovers each transmitted frame at every seed.
- The IL2P header-only frames that were decoded but never sent, totalled
  over every case, may not exceed the total of the baseline cases'
  `wrong`, as [il2p-wire.md](il2p-wire.md) explains.
- No decode is a frame that was not transmitted, and the seed set, case
  set, parameters and transmitted identities match the baseline.

sqrt(2N) sigma is the standard deviation of the difference between two
sums of N independent per-seed counts, so each bound is a z-sigma bound
on the difference between the baseline and a measurement whose noise has
been redrawn.

The bound comes from a sweep of a 918-case matrix over seeds 1 through
20 and 42 on commit 9727b345. 292 cases vary with the seed, and 60 cases
counted more than half a frame above their 20-seed mean at seed 42
alone, so a minimum taken from a single seed records luck. To model a
change that only moves noise alignment, the sum over seeds 1..N was
compared with the sum over the next N seeds, under several bounds:

- An exact bound per case: 212 cases differ at N = 4 (largest difference
  11), 260 at N = 8 (14), 264 at N = 10 (14). Summing over curves or
  profiles does not help: at N = 8, 139 of 218 curves and 40 of 43
  profiles differ, and the matrix total differs by 73.
- A fixed per-case tolerance k: at N = 8, 53 cases still exceed k = 4
  and 10 exceed k = 8.
- z sqrt(2N) sigma, with sigma taken over all 20 seeds: z = 2 fails 9, 7
  and 5 cases at N = 4, 8 and 10; z = 3 fails none.
- The same bound with sigma taken from only the N seeds being compared
  fails 31, 21 and 15 cases at z = 3, mostly cases with no spread over
  those N seeds that vary over the others. The check therefore measures
  sigma over the same 20 seeds it checks.
- The aggregate bound, halves 1..10 against 11..20 and odd against even
  seeds, both directions: the noisy sums move by 10 and 28 frames
  against a bound of 202, and no case fails its own bound.

A sigma of 0 does not mean that a case has no noise, only that its noise
was too rare to show in N seeds. N integer counts that are not all equal
have a sample variance of at least 1/N, reached when one seed counts one
frame fewer than the rest. 1/N is therefore the resolution of the
estimate, and a case with sigma 0 is given the bound of a case whose
seeds lost one frame once. The baselines show this. Their smallest sigma
above 0 is 1/sqrt(20) = 0.2236. Of the 6 dB Viterbi K=7 HDLC cases of
qpsk16000, combined and drift are at 119 frames of 120 with that sigma,
and noise and phase are at 120 with sigma 0, while about 0.5% of those
frames are lost over 40 seeds. An exact bound would make a case with
sigma 0 block on the one frame that its neighbors lose by chance.

Suppose a case's lost frames are Poisson. A case whose expected loss
over the N seeds is 1, which is the variance used as the floor, loses 6
or more in a measurement with probability 5.9e-4, under the one-sided
z = 3 tail of 1.35e-3. The probability stays under that tail up to an
expected loss of 1.17, where the baseline's chance of losing none is
0.31. The floor changes no case with sigma above 0, because no such case
has a variance below 1/N, and it does not change the sum over the noisy
cases. Three other bounds were considered:

- A binomial floor from a stated per-frame loss rate. The rate would be
  chosen, not measured, and one rate does not fit profiles whose frames
  differ in length and coding.
- A sigma pooled over the noisy cases of the same profile. Those cases
  are lower down on the waterfall. Pooled over them, sigma is 0.28 to
  0.83 frames for the Viterbi K=7 HDLC profiles, a spread of 6 to 16
  frames that depends on how many waterfall cases a profile has.
- Fisher's exact test of the measurement's losses against the baseline's
  none. Given m lost frames in the two together, the probability that
  all m are in the measurement is 2^-m, so the test admits 9 lost
  frames, almost twice the floor's 5.

A baseline changes only through an explicit `tools/channel.sh
--rebaseline`, in a separate commit. `--rebaseline` prints the
comparison with the old baseline and writes the measured baseline
whether or not that comparison blocks, so that an approved change to a
count that blocks goes through the tool. It never lowers a minimum: each
case's minimum is the larger of the old baseline's minimum and the
measured total, and a case new to the baseline gets its measured total.
Sigma and the wrong count are written as measured.

## Every-phase run

`tools/channel.sh --every-phase` (`tools/channel-every-phase.sh`) runs
the whole matrix with every keying of every I/Q case turned by its own
seeded phase, as the phase condition turns its own cases. It compares
the result with `tools/channel-every-phase-baseline.json` under the
channel check's rules. It has its own list of allowed frames,
`tools/channel-every-phase-allowed.json`, because an allowed frame
belongs to one realization of noise and phase, and the turned keyings
are another. It is not a commit-time check: `tools/daily.sh` runs it
after the channel check, and it can be run on demand.

It runs in two steps, each at most `CHANNEL_JOBS` seeds at once. First,
`channel --every-phase --seed N --record DIR` writes each case's
received samples, after every impairment, to `DIR/CASE.iq` (I/Q,
interleaved little-endian f32) or `DIR/CASE.f32` (real samples), and
reports what was sent. Then `channel --every-phase --seed N --replay
DIR` measures the receivers on those recordings, and gives the same
report as a direct `--every-phase` measurement. The recordings, about
one set a seed under `target/channel-every-phase/`, stay until the next
run replaces them. A case that fails can therefore be replayed alone
(`--case NAME`, repeatable), or its samples given to another decoder.
