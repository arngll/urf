# Shared modem composition

timberwolf's daemon and its deterministic channel measurements use the
same modem composition, `twmodem::channel`.  Device access, audio/IQ
conversion, PTT, clocks, telemetry and gRPC delivery are left to the
daemon, whose modules stay private.

The transmitter does the framing, the serialization of lead and tail,
the line encoding of each modulation, FEC, pulse shaping and DSSS
spreading.  Its output type distinguishes real samples from complex IQ,
and the caller either adapts IQ to its audio device or applies channel
impairments directly to the samples in the form it gets.  When the
transmitter encodes a packet or an explicit burst of bits, it drains the
PSK pulse-shaping and stagger state before it returns.  Raw modulation
keeps that state, so that a stream can be continued from one call to the
next.

A channel may list a modulation more than once.  It then receives with
every entry and transmits with the first.  A transmit request names only
the modulation, so it cannot choose between the entries.  The daemon
therefore builds one encoder for each modulation, from its first entry.
The encoder holds the parameters it was built from, and the preamble, the
tail and the airtime limit of a burst are taken from them, so a burst is
measured with the parameters it is modulated with.

Receivers accept real samples for AFSK and G3RUH, and complex IQ for
PSK.  Their demodulator, line decoder, FEC and frame decoder state
persists between calls.

The AFSK receiver uses the same pipeline path specifications as the
decode check and the daemon.  A path goes through four stages, and paths
that differ only after a stage share the work up to it.

In the first stage, a conditioning group bandpasses its input from 900
to 2500 Hz (a Hamming-windowed FIR spanning 3.7 symbols) and keeps every
factor-th sample.  The factor is the largest that leaves at least 9600
samples a second.  The correlators, low-pass filters and DPLLs therefore
run at 9600 to 19200 samples a second, or at the input rate when that is
below 9600 Hz.  In the second, a correlator group correlates against its
own pair of reference tones and passes the mark and space powers to its
discriminators.

A channel's `sample_rate` must be at least 7200 samples a second, the
lowest rate at which the properties of the AFSK receiver's parts are
stated and tested ([dsp-properties.md](dsp-properties.md)).  A path's
`window`, the length of its correlators in symbols, must be from 0.5 to 2.
Half a symbol is the shortest window that is tested to tell the two tones
apart, and over more than two symbols most of what is correlated belongs
to the neighboring ones.  At the lowest rate and the shortest window the
correlators still have three samples to work with.  A path's
`phase_correction` must be from 0 to 1.  timberwolf refuses to start with a
value outside these ranges.

A channel with `g3ruh9600` needs a `sample_rate` of at least 44100, the
lowest at which the G3RUH modem is tested.  The bounds on a PSK
modulation's settings are given in
[qpsk-iq-modem.md](qpsk-iq-modem.md#limits-on-the-settings).

In the third, a discriminator scales the space tone by its space gain
and subtracts it from the mark tone, either as powers or as magnitudes
(the square roots of the powers, which is what pymodem's detector uses).
It may then low-pass the result (a Hamming-windowed FIR at 1400 Hz
spanning 2.5 symbols).  In the fourth, a DPLL recovers the symbols.  It
either decides on the discriminator sample at which its phase wraps, or
interpolates between samples to find both the instant of a transition
and the value it decides on.  The pipeline returns each path's symbols
in the order of its specifications.

The input bandpass and the discriminator low-pass are those of pymodem
(`afsk_1200_ax25_super_opt`), whose eight chains recover frames that are
missed by paths with neither filter.  Six paths with those filters
decoded 2937 frames on the decode check's AFSK tracks, when the phase
corrections of their DPLLs were searched jointly within 0.05 to 0.35,
the range in which the DPLL's timing property holds.

pymodem still decoded some frames that those six paths missed, which are
called the listed frames below.  They depended on three things that
pymodem's chains do and the paths did not.  At 4 dB, its 1600/1800 chain
decodes frames 40 and 62 only with the magnitude detector.  Its slicer
at 7200 Hz decides half a sample away from where the DPLL did, and a
DPLL that interpolates raises a path from 18 to 30 frames at 5 dB.  Its
space gains of 1.25 to 2.75 recover the de-emphasized wa8lmf02.

The ten production paths were therefore chosen from 2754 candidates,
which varied in detector, space gain (1, 1.4, 2), interpolation,
correction (0.03 to 0.3), window (1, 1.25, 1.5 symbols), tone pair
(1200/2200, 1300/2100, 1600/1800), low-pass and pre-emphasis.  Only
candidates with a correction of at least 0.05 that decode every frame of
the noiseless modem-test-snr track were allowed.

On every one of the check's tracks, each of the first six decodes at
least as many frames as the path it replaced, and together they decode
no fewer.  The other four were chosen to recover the most listed frames,
and after that the most frames overall.  The ten decode 2966 frames on
the check's AFSK tracks, including all but two of the 108 listed.  Those
two are on wa8lmf02, and decode only on candidates that pre-emphasize
and also gain the space tone by 2.  No candidate that decodes the first
of them decodes more than 98 of the noiseless frames, and the second
would need an eleventh path.

The ten paths run on seven correlators.  On 120 s of wa8lmf04 at 48 kHz,
the receiver with HDLC, FX.25 and IL2P takes 7.44e9 user instructions,
including reading the WAV.  This is less than the 8.26e9 that six paths
took when the correlator needed more than one pass.

The PSK receiver evaluates four fixed quadrant hypotheses, each with its
own persistent FEC and frame state.  For O-QPSK it also evaluates the
same four with their rails re-paired one rail back
([qpsk-iq-modem.md](qpsk-iq-modem.md)).  When DSSS framing is enabled,
it includes chip acquisition and the byte decoder.

IL2P v0.6's differential BPSK and QPSK have a receiver of their own,
`receive::Differential`.  Their bits are in the change from one symbol
to the next, so the carrier loop may lock at any rotation of the
constellation, and no hypotheses are needed.  The receiver runs two
paths over the same samples, each with its own demodulator and frame
state.  They differ only in the bandwidth of the timing loop, which is
wider in the second.  Both may decode the same transmission, which
`Receiver` then reports once (see below).  The decode check uses this
receiver for its IL2P recordings.  The daemon's configuration does not
offer these modulations, and the channel matrix below has no profile for
them.

Processing a slice of samples returns events for the frames that were
decoded or rejected, without reading clocks or updating the daemon's
telemetry.  A decoded event carries the framing, the validated payload,
the RS correction count and the stretch of samples that the frame was
decoded from.  A rejected event carries the framing that failed, which
the daemon needs for its failure metrics.  When the daemon delivers a
decoded frame, it adds the reception metadata.

### One report for each reception

A receiver often decodes one transmission several times.  Each path of
the AFSK receiver, each hypothesis of the PSK receiver and each timing
loop of the differential receiver may decode it, and so may more than
one framing, because an FX.25 block contains a whole HDLC frame that the
HDLC decoder also finds.  The receiver's clients should be given the
frame once.

The octets alone do not show which decodes are copies, because AX.25
sends the same octets again as a matter of course.  The UA that answers
a DISC is the UA that answered the SABM, a second call begins with the
same SABM, and an I frame or RR is sent again when T1 expires.  If these
were taken for copies, a station would miss the answer to its disconnect
and could not be called twice, and a lost frame could not be recovered.

The time between two decodes does not show it either.  The FX.25 decode
of a frame ends after the padding and check symbols of its block, which
at 1200 bits a second can be most of a second after the HDLC decode of
the same transmission.  In an exchange of SABM, UA, DISC and UA at that
rate, the two UAs can also be less than a second apart.  No single limit
on the time separates the two cases.

What does tell them apart is where in the audio each decode lies.  Two
decodes of the same octets are one reception if the stretches of samples
they came from overlap, and two receptions if they do not.  `Receiver`
keeps the receptions it reported most recently and drops a decode that
is a copy of one of them.  It then widens that reception's stretch to
include the copy's, so that a third copy is compared with everything
already heard.

The first decode to arrive is the one reported, except that a frame
found inside an FX.25 block is reported as FX.25.  The HDLC decode of
such a frame arrives first, so `Receiver` holds each HDLC frame that
began after the start of a block that one of its paths is still
collecting.  When no path is collecting such a block any longer, the
held frames are reported with whatever else was decoded, and an FX.25
decode is preferred to its copies.  [fx25-framing.md](fx25-framing.md)
says how long a frame may be held and why.  Each path's FX.25 decoder
knows whether it is collecting a block, but a path cannot decide alone,
because another path may have missed the correlation tag and still have
decoded the frame inside the block.  The frames are therefore held where
the decodes of all the paths meet.

`Afsk`, `G3ruh`, `Psk` and `Differential`, which `Receiver` is built on,
return every decode.  The decode check depends on this to count the
frames of each AFSK path.

Each receiver counts the samples it has processed.  The symbols that a
path recovers from a slice of samples are taken to end one symbol period
apart, the last of them at the end of the slice.  `Receiver` divides its
input into slices of at most 1024 samples, so that this stays accurate
however long a recording it is given at once.  With FEC, a path finds
the end of each data bit from the symbol that completed it.  An LDPC
block's 256 data bits all appear with the block's last symbol, and are
spread back over the time that the block took to send.

The stretch is the length of the frame in bits, counted back from the
bit that completed it.  For HDLC it is the bits between the two flags,
for FX.25 the block after the correlation tag, for IL2P everything after
the sync word, and for 802.15.4 everything after the start-of-frame
delimiter.  The marks that delimit a frame are left out because the
paths do not all decide a bit at the same sample.  Their filters differ
in delay by up to about a bit and a half on AFSK.  If one flag separates
two identical HDLC frames, the end of the first on one path and the
start of the second on another are still several bits apart.

An old reception cannot match a new transmission, so nothing has to
expire.  The number kept is limited to 512, only to bound the memory.
The longest frame that the HDLC decoder assembles is 4096 octets, which
bit stuffing can lengthen by a fifth, and the shortest that it accepts
takes 16 octets with one flag, so just over 300 frames at most fit
beside the longest.

A channel has a receiver for each entry of its modulation block, and may
list a modulation more than once with different parameters, because one
set of AFSK paths decodes what another misses.  Several receivers may
then decode the same transmission.  All receivers of a channel therefore
share one record of the receptions already reported (`Receptions`, which
`Receiver::sharing` gives to a receiver), and a transmission is reported
once, by the receiver that decodes it first.  Which one that is depends
on how the threads are scheduled, and so do the reported modulation and
correction count when the receivers differ in them.  A receiver holds
HDLC frames only for the blocks that it is collecting itself, so if one
receiver finds a correlation tag that another misses, the frame may be
reported as HDLC.

Positions in the samples can be compared between receivers because the
channel's reader sends every chunk of audio to every demodulator thread,
so all of them count the same samples.  They are not at the same place
at the same moment, since each has a queue of a few chunks, but the
comparison does not use the time of a decode.  Nor does it need a limit
on how far apart two decodes may lie.  The receivers' filters delay a
frame by different amounts, but these differ by a few bits at most, as
they do between the paths of one receiver, and the shortest frame has 120
bits, so two decodes of one transmission always overlap.  Two
transmissions of the same frame never do.  The queues let one receiver be
some 6000 samples ahead of another, in which only a few dozen frames fit,
so the record of 512 is long enough for a channel as well.

The framing codecs are in the twl2 crate, and twmodem depends on twl2 to
combine them with the signal processing.  twmodem does not depend on
twaudio.  This avoids a dependency cycle, and keeps device-specific
behavior out of the measurements.

The composition is tested with the configured waveforms and with exact
payloads.  In addition, a baseline for the deterministic channel tests
can be initialized only if every listed profile of modulation, coding
and framing is recovered without loss on a clean channel.

## Deterministic channel measurements

testutil's `channel` binary sends six AX.25 frames.  Four are UI frames
of 48 bytes whose contents are generated with ChaCha8 seed 42, and two
are RR frames of 15 bytes, which IL2P sends as header-only packets.
Each profile transmits those frames through the shared modem
composition.  The complete bursts are concatenated before the channel
conditions are applied.  The receiver processes the result in slices of
1024 samples and keeps its state across all six frames.  Clean controls
bypass the channel transformations.

The fixed matrix contains 43 profiles and 1140 cases. The six legacy
profiles combine AFSK/G3RUH with HDLC/FX.25/IL2P. The 36 PSK profiles
combine QPSK/O-QPSK, 1600/16000 symbols per second,
uncoded/Viterbi/LDPC, and those three framings. The DSSS profile is
O-QPSK at 16000 symbols per second with IEEE 802.15.4 framing.

Every profile has one clean control.  It also has cases at SNR values of
-6, 0, 6, 12 and 18 dB at zero offset, +25 Hz, +100 ppm, and combined
-25 Hz/-100 ppm.  AFSK also has a de-emphasis case at each SNR.

The 37 profiles that transmit I/Q also have a phase condition, which
consists of a second clean control and a case at each SNR.  In these,
each of the six keyings is turned by its own carrier phase.  The phases
are uniform in [0, 2 pi), drawn from stream 1 of a ChaCha8 generator
seeded with the run's noise seed.  The noise is drawn from stream 0, so
the noise for a given seed is the same with and without the phases.

The other cases start every keying at phase 0, which is also where the
receiver's carrier loop starts, so when the signal is on carrier they do
not test carrier acquisition at all.  The false lock of the 0x1b fill
under O-QPSK, for example, shows only under the phase condition.  The
clean control of the phase condition requires the receiver to recover
every frame from the phases drawn for each seed.

Channel transformations operate at 48000 samples per second in this
order:

1. AFSK de-emphasis uses a unity-DC-gain single pole at 300 Hz,
   initially zero: y[n] = (1-a)x[n] + a y[n-1], a = exp(-2 pi 300 /
   48000).
2. Frequency offset multiplies complex samples by exp(j 2 pi f n /
   48000).  Real waveforms are first turned into analytic signals using
   RustFFT: DC and the even-length Nyquist bin are preserved,
   positive-frequency bins are doubled, negative-frequency bins are set
   to zero, and the inverse transform is divided by the length.  This
   DFT of a finite capture has periodic boundaries and no padding.  For
   modems that use real samples, the real part is taken after the
   translation.
3. Clock drift linearly interpolates at input position n(1 + ppm /
   1000000).  Positive drift shortens the received capture.  Output
   stops at the position of the last input sample, and nothing is
   extrapolated.
4. AWGN is scaled to the mean sample power measured after the preceding
   transformations.  The noise variance is power / 10^(SNR/10), and for
   complex noise it is split equally between independently sampled I and
   Q components.  rand_distr StandardNormal draws from a fresh ChaCha8
   stream for each case, seeded with the run's noise seed (42, or the N
   of `--seed N`).  This is separate from the generation of the
   payloads, which always uses seed 42.  Within one run, the noise drawn
   is the same at every SNR.  The SNR here is per sample, and is not
   Eb/N0.

Numerical tests specify signed rotations, even/odd analytic tones,
DC/Nyquist handling, signed interpolation and the de-emphasis impulse.
Tests of the seeded noise specify that it is repeatable, and set
tolerances for its zero mean and its component power over 65536 samples.
Full-sweep tests require the exact matrix and payload identities,
repeated reports that are byte-identical, no unknown decoded payloads,
and all six frames at every clean control.

The analytic-signal convention follows the [SciPy Hilbert
definition](https://docs.scipy.org/doc/scipy/reference/generated/scipy.signal.hilbert.html);
transform normalization follows
[RustFFT](https://docs.rs/rustfft/6.4.1/rustfft/).

## Channel check

`tools/channel.sh` measures the matrix once for each noise seed 1
through 20, running at most `CHANNEL_JOBS` measurements at once (8 when
it is unset).  `tools/channel.jq` then compares the result with
`tools/channel-baseline.json`.  The baseline records the seed set, and
for each case its parameters, the identities of the transmitted frames,
the total number of unique decodes over the 20 seeds (called the
minimum) and the sample standard deviation sigma of the per-seed counts.
With N = 20 seeds and z = 3, the check requires that:

- A case's total may not fall below minimum - ceil(z sigma sqrt(2N)).  A
  case with sigma 0 is given sigma^2 = 1/N, so its total may not fall
  below minimum - ceil(z sqrt(2)) = minimum - 5.
- Over the cases with sigma > 0, the sum of totals may not fall below
  the sum of minima - ceil(z sqrt(sum of 2N sigma^2)).  A real
  regression moves many cases in the same direction, and fails this
  bound even when each case stays within its own.  A change that only
  alters how the noise lines up with the signal moves cases in both
  directions, and those movements cancel in the sum.
- Every clean control recovers each transmitted frame at every seed.
- The number of IL2P header-only frames that were decoded but never
  sent, summed over every case, may not exceed the sum of `wrong` over
  the baseline's cases, as [il2p-wire.md](il2p-wire.md) explains.
- No decode is a frame that was not transmitted, and the seed set, case
  set, parameters and transmitted identities match the baseline.

sqrt(2N) sigma is the standard deviation of the difference between two
sums of N independent per-seed counts.  Each bound is therefore a
z-sigma bound on the difference between the baseline and a measurement
whose noise has been redrawn.

The form of the bound was chosen from a sweep of a 918-case matrix over
seeds 1 through 20 and 42 on commit 9727b345.  In that sweep, 292 cases
vary with the seed.  At seed 42 alone, 60 cases counted more than half a
frame above their 20-seed mean, so a minimum taken from a single seed
would partly record luck.  To model a change that only alters how the
noise lines up with the signal, the sum over seeds 1..N was compared
with the sum over the next N seeds, under several bounds:

- An exact bound per case: 212 cases differ at N = 4 (largest difference
  11), 260 at N = 8 (14), 264 at N = 10 (14).  Summing over curves or
  profiles does not help: at N = 8, 139 of 218 curves and 40 of 43
  profiles differ, and the matrix total differs by 73.
- A fixed per-case tolerance k: at N = 8, 53 cases still exceed k = 4
  and 10 exceed k = 8.
- z sqrt(2N) sigma, with sigma taken over all 20 seeds: z = 2 fails 9, 7
  and 5 cases at N = 4, 8 and 10, and z = 3 fails none.
- The same bound with sigma taken from only the N seeds being compared:
  at z = 3 this fails 31, 21 and 15 cases, mostly cases that have no
  spread over those N seeds but vary over the others.  For this reason
  the check measures sigma over the same 20 seeds that it checks.
- The aggregate bound, comparing halves 1..10 with 11..20 and odd with
  even seeds, in both directions: the noisy sums move by 10 and 28
  frames against a bound of 202, and no case fails its own bound.

A sigma of 0 does not mean that a case has no noise, only that the noise
was too seldom harmful to show in N seeds.  If N integer counts are not
all equal, their sample variance is at least 1/N, which is reached when
one seed counts one frame fewer than the rest.  1/N is therefore the
resolution of the estimate, and a case with sigma 0 is given the bound
of a case whose seeds lost one frame once.

The baselines show that this is needed.  Their smallest sigma above 0 is
1/sqrt(20) = 0.2236.  Of the 6 dB Viterbi K=7 HDLC cases of qpsk16000,
combined and drift are at 119 frames of 120 with that sigma, and noise
and phase are at 120 with sigma 0, yet over 40 seeds about 0.5% of the
frames of these cases are lost.  With an exact bound, a case with sigma
0 would block on the one frame that its neighbors lose by chance.

Suppose that the number of frames lost in a case has a Poisson
distribution.  If the expected loss over the N seeds is 1, which is the
variance used as the floor, a measurement loses 6 or more with
probability 5.9e-4.  This is under the one-sided z = 3 tail of 1.35e-3,
and stays under it up to an expected loss of 1.17, at which the chance
that the baseline lost none is 0.31.  The floor changes no case with
sigma above 0, because no such case has a variance below 1/N, and it
does not change the sum over the noisy cases.  Three other bounds were
considered:

- A binomial floor from a stated per-frame loss rate.  The rate would be
  chosen and not measured, and a single rate does not fit profiles whose
  frames differ in length and coding.
- A sigma pooled over the noisy cases of the same profile.  Those cases
  are at lower SNRs, where more frames are lost.  Pooled over them,
  sigma is 0.28 to 0.83 frames for the Viterbi K=7 HDLC profiles, which
  allows a spread of 6 to 16 frames that depends on how many such cases
  a profile has.
- Fisher's exact test of the measurement's losses against a baseline
  with none.  If the two together lost m frames, the probability that
  all m are in the measurement is 2^-m, so the test allows 9 lost
  frames, almost twice the 5 that the floor allows.

A baseline changes only through an explicit `tools/channel.sh
--rebaseline`, in a separate commit.  `--rebaseline` prints the
comparison with the old baseline, and writes the new one whether or not
that comparison blocks, so that an approved change to a count that
blocks can still be made with the tool.  It never lowers a minimum: each
case's minimum is the larger of the old baseline's minimum and the
measured total, and a case new to the baseline gets its measured total.
Sigma and the wrong count are written as measured.

## Every-phase run

`tools/channel.sh --every-phase` (`tools/channel-every-phase.sh`) runs
the whole matrix with every keying of every I/Q case turned by its own
seeded phase, in the same way as in the phase condition.  It compares
the result with `tools/channel-every-phase-baseline.json` under the
channel check's rules.  Its list of allowed frames is separate,
`tools/channel-every-phase-allowed.json`, because an allowed frame
belongs to one realization of noise and phase, and turning the keyings
produces a different one.  This is not a commit-time check:
`tools/daily.sh` runs it after the channel check, and it can be run on
demand.

It runs in two steps, each with at most `CHANNEL_JOBS` seeds at once.
First, `channel --every-phase --seed N --record DIR` writes the received
samples of each case, after every impairment, to `DIR/CASE.iq` (I/Q,
interleaved little-endian f32) or `DIR/CASE.f32` (real samples), and
reports what was sent.  Then `channel --every-phase --seed N --replay
DIR` measures the receivers on those recordings, and gives the same
report as a direct `--every-phase` measurement.  The recordings, about
one set a seed under `target/channel-every-phase/`, stay until the next
run replaces them.  A case that fails can therefore be replayed alone
(`--case NAME`, repeatable), or its samples can be given to another
decoder.
