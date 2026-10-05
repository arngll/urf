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
PSK evaluates four fixed quadrant hypotheses with independent persistent
FEC and frame state. It includes DSSS chip acquisition and the byte decoder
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

The fixed matrix contains 43 profiles and 918 cases: one clean control per
profile; SNR values -6, 0, 6, 12 and 18 dB at zero offset, +25 Hz, +100 ppm,
and combined -25 Hz/-100 ppm; and a de-emphasis case at each SNR for AFSK.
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
   StandardNormal uses a fresh ChaCha8 seed 42 stream for each case, separate
   from payload generation. The paired noise realizations remain fixed
   across SNR points. This is sample SNR, not Eb/N0.

Numerical specifications fix signed rotations, even/odd analytic tones,
DC/Nyquist handling, signed interpolation and the de-emphasis impulse.
Seeded noise checks fix repeatability, zero-mean tolerances and component
power tolerances over 65536 samples. Full-sweep tests require the exact
matrix and payload identities, byte-identical repeated reports, no unknown
decoded payloads, and all four payloads at every clean control.

The analytic-signal convention follows the
[SciPy Hilbert definition](https://docs.scipy.org/doc/scipy/reference/generated/scipy.signal.hilbert.html);
transform normalization follows [RustFFT](https://docs.rs/rustfft/6.4.1/rustfft/).
The baseline records each case's parameters, transmitted identities and
minimum number of unique decodes. The comparator rejects count decreases,
unknown payloads, changed inputs or parameters, missing/extra cases and
incomplete clean controls. Baseline updates require an explicit
tools/channel.sh --rebaseline in a separate commit.
