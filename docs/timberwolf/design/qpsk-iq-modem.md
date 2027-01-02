# QPSK / I/Q Modem Design

## Overview

timberwolf's PSK modem handles QPSK and O-QPSK over a flat baseband
channel, and could be extended to higher-order constellations.  The
modem works in complex (I/Q) baseband throughout.  The audio crate
provides two ways to connect it to a radio: direct I/Q for radios that
accept baseband, and real audio modulated onto a carrier for sound
cards.

The same core serves 802.15.4 O-QPSK, and leaves room for higher-order
modulations such as 8-PSK and 16-QAM.

## Motivation

- G3RUH 9600 is the fastest standard mode: 9.6 kbps, no FEC.
- QPSK at 16 kbaud with rate-1/2 FEC gives ~15 kbps net, which is 50%
  faster with better error resilience.
- 802.15.4 uses O-QPSK, and 6LoWPAN/ARNGLL need its demodulator.
- The regulatory constraint on 2m is 19.2 kbaud symbol rate and 20 kHz
  occupied bandwidth.

## Target configurations

| Config | Symbol rate | Modulation | FEC | Net throughput |
|--------|-----------|------------|-----|---------------|
| PSK-16 | 16 kbaud | QPSK | rate-1/2 K=7 | ~15 kbps |
| PSK-32 | 16 kbaud | QPSK | none | 32 kbps |
| 802.15.4 | 2 Mchip/s (62.5 ksym) | O-QPSK+DSSS | - | 250 kbps |

802.15.4 differs from the others in that its symbols are chips of a DSSS
spreading code, but it uses the same O-QPSK demodulator.

There is no standard amateur QPSK mode at 16 kbaud, so the 16 kbaud
configurations interoperate only with other timberwolf stations, or with
anything else that implements this design.

## Architecture

### Modem core: complex baseband

The PSK modem works entirely in complex (I/Q) samples.  It never sees a
carrier, because the audio adapter has already removed it.

```
RX pipeline:
  I/Q samples → RRC matched filter (complex)
              → carrier/phase recovery (Costas loop)
              → symbol timing recovery
              → constellation demapper → soft symbols
                                            │
                                   ┌────────┴────────┐
                                FEC decode       direct to L2
                              (if FEC enabled)
                                   │
                                L2 framing

TX pipeline:
  L2 frame → [FEC encode] → constellation mapper
           → RRC pulse shaping (complex)
           → I/Q output
```

### I/Q sample type

```rust
pub type Iq = num_complex::Complex32;
```

The modem's process method:

```rust
impl OqpskDemod {
    /// Process a chunk of complex baseband samples. Returns soft symbol decisions.
    pub fn process(&mut self, samples: &[Iq]) -> &[SoftSymbol];
}
```

### QPSK / O-QPSK unification

O-QPSK delays Q by half a symbol relative to I.  The transmitter and the
receiver each take a `psk::Mode::Qpsk` or `psk::Mode::Oqpsk`, and the
daemon derives the mode for both from its modulation configuration.

The transmitter, which both modes share, applies the delay to the shaped
Q samples.  The receiver removes the carrier and then delays I by the
same amount before timing recovery, so that each decision sample
contains the I and Q components of the same symbol.  For QPSK the delay
is zero.  The delay line starts filled with zeros and keeps its contents
from one input chunk to the next.

With an odd number of samples per symbol, half a symbol falls between
two samples, so the delay interpolates linearly: for a delay of D = k +
f samples, the output at n is (1-f) x[n-k] + f x[n-k-1].  A
configuration with 3 samples per symbol is therefore delayed by exactly
1.5 samples, and not rounded to one or two.

Tests of the configured transmitter check that the I waveform is
unchanged and that the Q waveform is delayed exactly, at 3, 4 and 30
samples per symbol and across chunk boundaries.  The receiver tests
build their input independently of the transmitter, by staggering a QPSK
waveform by 15 samples at 30 samples per symbol.  They require the
literal AX.25 frame, including when the input arrives one sample at a
time.  Another test connects the transmitter directly to the receiver,
and checks both that the waveform equals the independent reference and
that the decoded bytes are exact.

### DSSS transmit boundary

For IEEE 802.15.4 framing, the transmitter uses the modem's DSSS codec
to expand every encoded byte into 64 chips before O-QPSK modulation.
This includes the preamble, SFD, length, payload and FCS.  The low
nibble of each byte is sent first, and each nibble selects a 32-chip
sequence, whose chips are sent in the order in which the standard's
table lists them, c0 first.  Other framings are not spread, and have
their own bit serialization and preambles.

The transmit test captures the output of a real transmit request through
in-memory audio, and compares every sample with the modulation of
literal chip words.  This checks the spreading and the ordering under
the current framing codec, but does not show that the signal would
interoperate with other IEEE 802.15.4 equipment.

### DSSS receive acquisition

The modem's DSSS receiver keeps a sliding window of 32 chips.  During
acquisition it tracks each of the 32 possible chip phases, looking for
the preamble's zero nibbles followed by the delimiter nibbles 7 and A.
When it finds the delimiter, the receiver emits a start event, and from
then on combines successive low and high nibbles into bytes at the phase
where the delimiter was found.  It does not restart acquisition inside
an active frame.

The delimiter is accepted only after four of the preamble's zero
nibbles, which is half of the eight in the SHR.  If two were enough, a
demodulator hypothesis at the wrong rotation could start a frame that is
not there: its chips despread to the wrong nibbles, and those could read
0, 0, 7, A somewhere in a frame's data.  The receiver would then take a
bogus length and be held in that frame through the next keying's
preamble.

This was seen in the channel check (`tools/channel.sh`), which passes
bursts through simulated channels, each with its own noise seed, and
counts the frames decoded
([modem-composition.md](modem-composition.md)).  On seed 11 of its DSSS
phase case at 18 dB, rotation 0 started in this way inside keying 1 with
a length of 121 bytes.  It missed keying 3 as a result, and the other
hypotheses lost that keying too.  Over seeds 1-200 of the 27 DSSS cases,
requiring four zeros decodes 22 more frames than requiring two.
Requiring six decodes 38 fewer, because at 0 dB some of the preamble's
nibbles are not received as zero.  Restarting on any delimiter found
inside a frame decodes 151 fewer, because the data in the frames causes
restarts.

The despreader always returns the nearest of the 16 sequences, however
poor the match, so the nibbles alone do not show that a preamble was
received.  At a wrong rotation or chip phase the zero sequence, repeated,
can still read as a run of zeros.  Worked out from the table of
sequences, the best such match on a clean channel has 20 chips of 32
right, a correlation of 8 where the true one is 32, and several nibbles
share it.  The receiver therefore also adds up, over the zeros and the
delimiter, the correlation with the chosen sequences and the magnitude
of the chips.  It starts a frame only if the correlation is more than
half the magnitude.  Taking the sum over at least six nibbles, and not
each nibble alone, keeps noise in one of them from refusing a frame.

The DSSS preamble repeats every spread symbol, which is 32 chips or 16
O-QPSK symbols, whereas the preambles of the other framings repeat every
octet, or 4 symbols.  The O-QPSK preamble measurement described below
would never fire on it at its usual period, and the loops would have to
acquire each keying unaided.  A receiver whose only framing is IEEE
802.15.4 therefore builds its demodulators with `Quadrants::spread`.
The measurement then folds over 16 symbols, and searches the preamble in
the same way as it does O-QPSK flags.  With this and the four-zero rule
together, over seeds 1-200 the DSSS cases decode 1575 frames more than
with neither, and no case decodes fewer.

The receiver negates the demapper's LLRs before despreading, because the
demapper uses positive for zero and the despreader uses positive for
one.  The magnitude, which carries the confidence, is unchanged.  A
start event initializes byte framing, and the receiver's frame buffer
persists across bytes and audio chunks.  When a frame is completed, or
fails its framing or FCS check, chip acquisition is reset for the next
frame.

Tests assert the exact frame bytes through the real receive path at all
32 initial chip offsets and all three sample phases at 16 ksymbols/s,
including with chunks of one I/Q sample.  Separate modem tests check the
literal byte events, acquisition at a different chip phase after a
reset, that silence or a preamble without its delimiter produces no
output, and that a delimiter after fewer than four preamble symbols does
not start a frame.

### Constellation demapper

The demapper maps I/Q samples to symbol decisions.  For QPSK, this is
quadrant detection.  It outputs soft decisions (distance from the
decision boundary) for Viterbi:

```rust
pub enum Constellation {
    Bpsk,
    Qpsk,
}

pub struct SoftSymbol {
    /// Hard decision: symbol index.
    pub bits: u8,
    /// Number of valid bits.
    pub num_bits: u8,
    /// Per-bit soft confidence (approximate LLR).
    /// Positive = more likely 0, negative = more likely 1.
    pub llr: [f32; 3],
}
```

Without a code, a bit's reliability is the magnitude of the rail that
decides it (`SoftSymbol::decisions`).  The uncoded receiver
(`channel::receive::Psk`) passes each bit and its reliability to IL2P's
decoder.  If the trailing CRC is in use, that decoder flips the least
reliable bits of a damaged header or CRC, as described under Soft
decisions in [il2p-wire.md](il2p-wire.md).  The bits that come out of
the K=7 and LDPC decoders carry no reliability, so they reach IL2P as
hard decisions.

The gain was measured on the channel check's IL2P cases, with the
trailing CRC enabled, over seeds 1-200.  QPSK 1600 went from 28769 to
29986 frames, O-QPSK 1600 from 27600 to 28305, QPSK 16000 from 20331 to
20365, and O-QPSK 16000 from 20166 to 20229, with no case decoding fewer
and no wrong frame.  An hour of Gaussian noise decodes no frame in BPSK,
QPSK or O-QPSK at 1600 or 16000 symbols a second.

### Carrier recovery

PSK is detected coherently, so the receiver must track the carrier
phase.  In the audio passband, the carrier is at ~1700 Hz.  In direct
baseband it is nominally at DC, but there may be a residual offset.

The receiver uses a **Costas loop** (decision-directed PLL), the
standard approach for PSK.  It estimates the phase error from the
constellation decisions and feeds it to a loop filter that tracks the
carrier.

For QPSK, the phase error estimator is:
```
e = Im(received * conj(decided))
```

The oscillator advances at the input sample rate, but its phase and
frequency are updated only when timing recovery emits a symbol, because
between symbols the pulse shape is in transition and the samples are not
constellation points.  The integral update is therefore made at the
symbol rate, and is divided by the samples per symbol to keep the
oscillator's frequency in radians per sample.

The loop's proportional and integral gains are computed from its
bandwidth at a damping of 1/√2.  The computation assumes a detector
whose mean error for a carrier error θ is θ itself, which is true of
QPSK's detector on a unit constellation.  For O-QPSK the mean error is
smaller.  The receiver removes the carrier before it delays I by half a
symbol, so a carrier error mixes into each rail the value of the other
rail half a symbol away from its decision instant.  The mean error is
then sin θ·(E[I′·s_I] + E[Q′·s_Q])/√2, where I′ and Q′ are the rails
half a symbol off and s_I, s_Q the decisions.

Half a symbol away from its instant, a rail carries the adjacent symbol
with the raised cosine's value there, p(T/2) = (2/π)·cos(πα/2)/(1 − α²),
which is 0.627 at the roll-off of 0.25.  Measured open loop at 5-20
degrees on random data, O-QPSK's mean error relative to QPSK's is 0.686
at 1600 symbols a second, where the 65 taps span about two symbols, and
0.60 at 16000.  On 0x1b, whose Q rail is zero between its instants, it
is 0.43 and 0.35.

Without a correction, an O-QPSK loop would therefore run with 0.63 of
its proportional gain and a damping of 0.56.
`Mode::carrier_detector_gain` returns the detector gain of each mode,
which is p(T/2) for O-QPSK and 1 for BPSK and QPSK, and `CostasLoop`
divides its gains by it.

Once corrected, O-QPSK's loop at 0.04 really has that bandwidth.  This
makes it wider than the uncorrected loop, and over seeds 1-32 of the
O-QPSK cases it lost 1488 frames, most of them at −6 dB.  The loop does
not need to be so wide.  The preamble measurement described below sets
its frequency and phase, which leaves it little to acquire, and a
narrower loop tracks better.

The corrected loop was compared at several bandwidths with the
uncorrected loop at 0.04, over seeds 1-40 of the 486 O-QPSK cases.  At
0.025, which gives the proportional gain that the uncorrected loop ran
at but with the intended damping, it gains 585 frames.  It gains 1048 at
0.02, 1323 at 0.015 and 1372 at 0.01, although at 0.01 uncoded IL2P at
16000 symbols a second is 58 frames worse at 6 dB.  Another arrangement,
which kept the uncorrected loop at 0.04 from each preamble measurement
to the end of the preamble and then tracked with the corrected loop at
0.02, gained 533, only at 1600 symbols a second.

Over seeds 1-200, 0.015 gains 6758 frames, but uncoded IL2P at 16000
loses 32 at 6 dB (20 of them in one case).  0.02 gains 5409, and no
family of cases loses.  At 1600 symbols a second uncoded IL2P gains 421,
LDPC IL2P 240, K=7 IL2P 453, uncoded FX.25 703 and K=7 FX.25 822.  At
16000 LDPC FX.25 gains 414, and no case is more than 3 frames worse.
O-QPSK's carrier loop therefore runs at 0.02
(`Mode::carrier_bandwidth`).  Every family at 1600 does better at 0.015
than at 0.02, but at 16000 uncoded IL2P loses 67 frames at 6 dB and the
clean K=7 HDLC phase case loses 2, so 0.02 is used at both rates.

QPSK's loop also runs at 0.02, because its preamble is measured in the
same way.  Bandwidths were compared over seeds 1-40 of the 486 QPSK
cases, against a loop at 0.04 that was retuned when it was more than
0.04 rad a symbol from the measured frequency.  0.03 gains 1085 frames,
0.02 gains 1801 and 0.015 gains 1880, but 0.015 loses a frame on the
clean cases and loses more than 0.02 does at 6 dB.  When the loop at
0.02 is instead retuned beyond the frequency that it can pull in within
8 symbols, it gains 1687.

That last choice is the one in use, and over seeds 1-200 it gains 8557
frames.  At 16000 symbols a second K=7 FX.25 gains 2683, K=7 HDLC 2046
and K=7 IL2P 2293, nearly all at 0 dB.  At 1600 uncoded FX.25 gains 478
and uncoded IL2P 321, and the gain at −6 dB is 1402.  The only family
that loses is LDPC HDLC at 1600, which loses 35.  At 6 dB the total
falls by 77 frames at 1600 and rises by 65 at 16000, and no case loses
more than 31 (K=7 HDLC at 16000 with the phase condition at 6 dB).
There are 22 wrong frames, against 23.

On KK4HEJ's QPSK 3600 tracks, 0.02 decodes 1437 frames where 0.04
decodes 1431, and no track decodes fewer.  0.015 decodes 1443.  0.03
decodes 1432, with the 5 dB track 2 fewer.  BPSK's loop runs at 0.04,
because on KK4HEJ's BPSK 1200 tracks, where it decodes 850 frames, every
narrower loop decodes fewer (0.03 848, 0.02 847, 0.015 841), and does
worse on some track.

For some preambles the spectral lines described below do not give the
carrier's phase.  These are HDLC's flags and K=7's 0xdd fill, when sent
as O-QPSK.  If such a preamble gave only the frequency, the loop would
have to pull in the phase of each keying itself.  A keying whose carrier
was near 45 degrees from the loop's phase would start the loop at the
saddle of the detector's curve, where the noise decides which lock it
moves toward and how soon.

On the channel check's seeds, the corrected loop left the saddle later
than the uncorrected one on some keyings.  Every-phase seed 17 of
uncoded HDLC at 18 dB with every impairment lost its last frame, and
seed 10 of K=7 FX.25 at 6 dB lost its fifth.  Those frames are recovered
if a wider loop is used from each preamble measurement to the end of the
preamble, but that costs more than it recovers, nearly all of it at −6
dB.  Compared with 0.02 throughout, over seeds 1-40, using 0.03 after
every measurement loses 272 frames.  Widening the loop only after a
measurement that gives the frequency alone loses 269 at 0.03 and 708 at
0.04.  The loop is therefore not widened, and the phase of these
preambles is found by a search instead.

The Costas loop has a 4-fold phase ambiguity for QPSK (any 90° rotation
of the constellation is valid).  The receiver does not resolve it from
the preamble.  It decodes the signal in each rotation, as described
under Quadrant ambiguity below.  IL2P v0.6's differential modes carry
their bits in the change from one symbol to the next, and are the same
at every rotation.

### Preamble acquisition

The Costas and timing loops acquire a burst together, and on HDLC's
flags they can settle into a false lock.  In this state the
constellation is 45° off and one symbol in four is sampled early, yet
each loop's error averages zero over the flags' four-symbol pattern, so
nothing moves the loops out of it.

The false lock is easy to reach.  A clean burst at 1600 symbols a second
was run through the transmitter, the RRC filter, the Costas loop and the
decision-directed timing loop.  With no carrier offset, it never locked
within the 128-symbol preamble from a carrier phase of 45° when it
started at samples 10-29 of 30, nor from 60° at samples 10-20.  At 25 Hz
off it failed from 6 to 23 of the start samples at every phase, and at
40 Hz off from nearly all of them.  Gardner's detector fell into the
same lock, and so did a receiver that recovered timing ahead of the
Costas loop.

A wider Costas loop does not solve this, and neither does one that is
wide until it locks and narrow afterward.  Both pulled in the 25 Hz
offset, which had taken the loop at its normal width up to 150 symbols,
but both also let in noise: at 0.05 and 0.06 the channel check lost 168
and 202 cases.

`psk::preamble` therefore measures the burst over its preamble without
using a loop, and the demodulator sets the loops to the measurement:

- **Frequency.**  HDLC's flags and IL2P's fill octets repeat every four
  QPSK symbols.  The received signal r(n) therefore repeats every P = 4
  symbols, except that the carrier turns it, and the sum of
  r(n)·conj(r(n − P)) over a 16-symbol window has phase ωP.  This is
  unambiguous within 200 Hz at 1600 symbols a second.  The ratio of the
  sum's magnitude to the sum of the products' magnitudes is near 1 only
  while the signal repeats in this way.  The burst is measured once the
  ratio has stayed above 0.9 for a whole window, and is not measured
  again until the ratio has fallen below 0.5.

  The K=7 code turns each data bit into a symbol, so its flags repeat
  every eight symbols, and a measurement over four would never fire on
  them.  With that code P is therefore 8 symbols, the length of a coded
  octet (`Code::qpsk_symbols_per_octet`), and the frequency is
  unambiguous within 100 Hz at 1600 symbols a second.  The receiver
  tells the demodulator which code is in use.  The coded 0xdd fill
  repeats every four symbols, and so every eight as well.  Uncoded and
  LDPC-coded patterns use P = 4.  Using P = 8 for every code was worse:
  over seeds 1-200, uncoded FX.25 lost 17 frames on O-QPSK 1600 (all at
  −6 dB) and 16 on QPSK 1600, and the channel check counted three
  wrongly decoded uncoded IL2P frames at −6 dB.
- **Timing.**  This is Oerder and Meyr's estimator.  |r(n)|² has a
  spectral line at the symbol rate, and the phase of that line gives
  the decision instants, whatever the carrier is.  On a four-symbol
  pattern the line is the product of the pattern's two components at
  half the symbol rate, which are equal, so the pattern does not bias
  it.  A single repeated point, which is what 0x55 octets give on QPSK,
  has no such line.  If the line is less than 0.01 of the window's
  energy, no timing is taken from it (the flags give 0.034).

  Oerder and Meyr's estimator is classically sampled at four samples a
  symbol.  At the RRC's roll-off of 0.25, however, |r(n)|² occupies
  only ±1.25/T, so at 16000 symbols a second (three samples a symbol)
  nothing aliases onto its line at 1/T.  Over clean flags and 0x1b fill
  the measurement gives the instants within 10⁻³ samples and the phase
  within 0.003 rad.  At that rate the measured phase and instant are
  used only together, and only when the Costas loop's phase is off by
  more than π/8, which indicates the false lock described above.
  Otherwise only the frequency is used.  Using the instant whenever the
  timing loop was off cost QPSK 16000 28 frames over the channel check
  at 20 seeds (8994 -> 8966).  Most were FX.25 and LDPC frames at 6 dB
  in which a stretch of flags inside the frame was measured again.
  Using the phase alone, or using a phase within π/8 when only the
  frequency was off, cost LDPC FX.25 at 6 dB one frame.
- **Phase.**  The window's decision samples are raised to the fourth
  power and turned by the measured frequency to the present sample.
  The phase of their sum is four times the carrier's plus π, which
  gives the carrier's phase within QPSK's 90° ambiguity.  It is used
  when the magnitude of the sum is at least 0.5 of the sum of the
  magnitudes.

The demodulator sets the loops only when one of them is further from the
measurement than it would be if it were tracking.  For the frequency,
the limit is what the Costas loop can pull in within 8 symbols.  For the
phase it is π/8, half of the false lock's 45°, and for the decision
instant an eighth of a symbol.  The Costas loop is turned to the nearest
of the four rotations of the measured phase, and the timing loop is
moved to the nearest measured instant.  A loop that is already locked
therefore keeps its rotation and its symbol count when a stretch of
flags inside a frame, such as FX.25's fill or the systematic half of an
LDPC codeword, is measured again.

The nearest instant can be up to half a symbol before the next sample
that the loop takes.  In that case the loop decides that symbol on its
latest sample, and the following symbols on the measured instants.
Interpolating toward the instant would mean extrapolating the line
through the last two samples up to 14 samples back.  At 30 samples a
symbol this decided (0.30, -6.34) on a unit constellation and moved
Gardner's period 2.3 samples.  At 20 seeds, the channel check and the
decode counts are the same either way.

The frequency limit depends on the loop.  Gardner's formula for the
pull-in time of a second-order loop, T_P = Δω²/(2ζω_n³), means that it
pulls in an offset of Δω = √(2ζω_n³·T_P) within T_P symbols.  With 2ζω_n
= K_d·k_p and ω_n² = K_d·k_i, where k_p and k_i are the loop's gains and
K_d is its detector's gain, this is Δω = K_d·√(k_p·k_i·T_P)
(`CostasLoop::pull_in_within`).  A single limit of 0.04 rad a symbol for
every loop would be 10 Hz at 1600 symbols a second.  The loop at 0.04
can pull that in within the preamble, but the loop at 0.02 cannot.

This was measured on HDLC's flags at 1600 symbols a second, from every
15 degrees of phase and every start sample, without retuning.  The loop
locked by symbol 128 at offsets up to 23 Hz at 0.04 (25 Hz failed) and
up to 7.5 Hz at 0.02 (8 Hz failed under the decision-directed timing
loop).  By the formula, these are 12.6 and 10.1 symbols of pull-in time.

The limit has to be lower than that.  By the time the preamble is
measured, the loop has already pulled in part of the offset, and there
is less of the preamble left in which to pull in the rest.  For example,
when the loop was retuned only beyond 10 symbols' pull-in, which is 7.4
Hz at 0.02, a burst 10 Hz off was measured when the loop had reached 2.8
Hz.  The remaining error was 7.2 Hz, so the loop was not retuned, and it
had not locked by symbol 128.  From 3 to 14 Hz, with either timing loop,
QPSK and O-QPSK lock at every offset when the limit is 4 to 8 symbols'
pull-in, but not at 9 and 10 Hz when it is 10 symbols'.

The demodulator therefore retunes beyond 8 symbols' pull-in, which is
0.072 rad a symbol (18.3 Hz at 1600) at 0.04 and 0.026 (6.7 Hz) at 0.02.
A lower limit would retune more often on a measurement that noise has
moved, and that costs frames.  Over seeds 1-40 of the 513 O-QPSK cases,
compared with a limit of 0.04 rad a symbol, 2.5 symbols (3.7 Hz at 0.02)
gives −243 frames, 4 symbols −186, 6 −123, 8 −84 and 10 −55, nearly all
at −6 and 0 dB at 1600 symbols a second and at 6 dB at 16000.  Over
seeds 1-200, 8 symbols costs O-QPSK 386 of 476445 frames, with no case
losing more than 22 (LDPC HDLC at 0 dB with every impairment), and
BPSK's and QPSK's decode tracks are unchanged.

A loop with no bandwidth can pull in nothing, so every measurement would
retune it.  The test that measures the detector's gain open loop
therefore disables retuning.

O-QPSK's carrier and timing have to be measured together.  The receiver
delays I by half a symbol so that the timing loop samples I and Q of one
symbol at one instant.  If the carrier is a quarter turn off and the
timing half a symbol off, each Q rail is paired with the next symbol's I
rail instead.  This is an equally good lock, and the quadrant hypotheses
described below pair the rails correctly again.  In terms of timing and
phase the locks therefore lie at (τ, θ), (τ + T/2, θ + 90°) and so on.

Halfway between two of these locks, a quarter symbol and 45° from each,
is a saddle where Gardner's detector has no gain.  A carrier error θ
mixes into each rail the other rail, whose pulses are half a symbol off.
Gardner's mean error half a symbol off is the negation of the error at
the instant itself, so the detector's mean error is cos 2θ times its
S-curve.  Measured 6 samples of 30 early on 0x1b octets, its magnitude
is 0.194, 0.134, 0.063 and 0.003 at 0°, 22.5°, 35° and 45°, and beyond
that the sign is reversed.  Random data gives the same proportions.

With the stagger, |r(n)|² has no line at the symbol rate, but r(n)²
does: E[r²] = e^{2jθ}(E[I²] − E[Q²]), and I² and Q² peak half a symbol
apart.  If τ is the I rail's instant, the line at +1/T has phase 2θ −
2πτ/T and the line at −1/T has phase 2θ + 2πτ/T.  The squared samples of
the window are first turned back by the measured frequency.  The ratio
of the two lines then gives τ within half a symbol, and either line then
gives θ within 180°.  The result is one of the two possible pairings,
each of which is a lock.  The demodulator chooses the pairing whose
phase is nearer the Costas loop's, and moves the timing loop to that
pairing's instant, which is the Q rail's instant, where the delayed I
rail coincides with it.  It then decides whether to set the loops by the
same rules as for QPSK.

If the product of a pattern's rails has a line at the symbol rate, the
two lines above differ in magnitude.  Sent as O-QPSK, HDLC's flags give
one line of 0.06 to 0.08 of the window's energy and the other under
0.007.  The K=7 code's 0xdd gives one of 0.047 to 0.066 and the other of
0.006 or less.  IL2P's 0x1b gives both at 0.094 when clean, and both
above 0.057 at −6 dB.  O-QPSK's timing is taken from the lines only when
both exceed 0.04 of the window's energy, so flags, coded or not, and
K=7's 0xdd never give it at any SNR.

QPSK's threshold of 0.01 is too low for this.  It let the loops be set
wrongly by stretches of LDPC-coded HDLC frames that repeated for a
window, in which the smaller line was at most 0.02.  LDPC HDLC fell from
1374 frames to 1240 over the channel check, with six cases below their
bounds.

When the lines give no timing for a window, the measurement searches the
repeating pattern itself for a pairing.  The window repeats every P
symbols (4, or 8 under K=7), so once the measured frequency has been
removed it can be folded into one period, which averages the noise over
the window's 16/P periods.  The folded period is band-limited and
periodic, so its DFT interpolates it exactly between samples.  Linear
interpolation would not be exact enough at 16000 symbols a second, where
there are only 3 samples a symbol.

The search covers 32 Q-rail instants a symbol and 64 carrier phases over
180 degrees.  For each combination it takes each symbol's I rail half a
symbol before its Q rail, turns both by the phase, and measures how
evenly open they are, (Σ|I| + Σ|Q|)² / (2P·Σ(I² + Q²)), which is 1 when
every rail sample has the same magnitude.  The instant and phase with
the greatest opening are one pairing, and the other is half a symbol and
90 degrees away.  As with the lines, the demodulator uses the one nearer
the Costas loop.

The search was tested over clean flags, K=7 flags and 0xdd at 1600 and
16000 symbols a second, on carrier and 10, 25 and −40 Hz off, from
phases including ±45 degrees, and from several start samples.  It gives
the carrier within 2 degrees and the instant within a thirty-second of a
symbol, which are the steps of its grid.  On 0xdd at 16000 symbols a
second and 6 dB, with the carrier 25 Hz off, half of 4000 noise seeds
give the carrier within 4.3 degrees and 92% within 10 degrees.

The result of the search is used only when its opening exceeds 0.9 and
is also at least 0.03 greater than the opening of the least open
instant.  Clean flags open 0.93 at 1600 symbols a second, where the 65
taps span two symbols, and 0.998 at 16000.  The second condition is
needed because LDPC frames contain stretches of one repeated point.
These are almost equally open at every instant, within 0.01, so the
search could set the timing anywhere.  Without the condition, over seeds
1-40 LDPC HDLC at 1600 symbols a second lost 1863 frames.

Only the first window of a repeating stretch is searched, so a preamble
that has to be searched is measured once.  IL2P's 0x1b, by contrast, is
timed by its lines and measured again in each window, and a later window
may already contain the start of the frame.  This happened on
every-phase seed 7 of uncoded IL2P at 6 dB with every impairment.  In a
window at the end of the preamble the lines were under the threshold,
and a search gave a phase 41 degrees and an instant half a symbol from
those of the locked loops, with the frequency 5 Hz off, and the frame
was lost.  For such a window only the frequency is measured.

The complex factors (turns) used by the search depend only on the
samples per symbol and the period.  They are those of the DFT, those
that take each bin to each of the 32 instants on each rail, and those of
the 64 phases.  They are computed once, when a receiver is built, and
the demodulators of all its rotations share them (`Quadrants`).  A
search then only multiplies and adds, in the same order as if it
computed the sums directly, and so gives the same bits.  Under K=7 at
1600 symbols a second, where O-QPSK's period is 240 samples, the shared
tables hold 181,056 complex values, or 1.4 MB.  Computing the turns at
each search instead would cut that receiver's real-time margin from 63
to 42.

Because Gardner's detector has no gain at the saddle, there is one more
rule for O-QPSK timed by it.  The loops are also set to the measurement
when the carrier and timing errors, each within its own limit, together
put the loops on the way to a saddle.  The test is whether the carrier's
distance from the measured phase, as a fraction of 45 degrees, and the
instant's distance, as a fraction of a quarter symbol, add up to more
than 0.75.

For example, on seed 2 of the channel check's O-QPSK 1600 uncoded IL2P
case at 0 dB 25 Hz off, the first burst is measured when the Costas loop
is 20 degrees and the timing 3.15 samples of 30 off.  Each is inside its
limit, but the sum is 0.86.  Without the rule, the loops moved to the
saddle, crossed to the other pairing inside the header, and lost the
frame.  With the rule the frame decodes.

Over seeds 1-200 the O-QPSK 1600 IL2P cases go from 18296 to 18303
frames uncoded and from 17438 to 17439 with LDPC.  The largest fall is
one frame (uncoded, noise only at -6 dB).  A threshold of 0.6 gains as
much but makes four cases a frame worse, and 0.9 gains three frames.  At
16000 symbols a second, where timing is recovered from decisions, the
same rule lost three frames at 6 dB, so it is applied only with
Gardner's detector.

With O-QPSK, as long as the preamble goes on repeating and the lines
give the carrier's phase, the measurement is made again in each window,
and the rules above decide each time whether it is used.  This is needed
because the decision-directed Costas detector is at its weakest on 0x1b
octets.  A carrier error mixes into each rail the other rail's value
half a symbol off, but the Q rail changes sign every symbol and is zero
there.  Measured open loop at 10 degrees, the O-QPSK detector's mean
error is 0.33 of QPSK's on the preamble and 0.58 on random data.

The effect showed on seed 19 of the O-QPSK 1600 uncoded IL2P case at 0
dB 25 Hz off.  The loops were set to the measurement of the third burst
36 symbols into its preamble.  Over the last 40 symbols of the preamble
the loop's frequency then fell from 25 to 21 Hz and its phase drifted 35
degrees, and it slipped 180 degrees in the sync word and header.  When
the preamble is measured again near its end, the loops are corrected
before the sync word and the frame decodes.

Over seeds 1-200 that case loses 1 frame, against 17 with a single
measurement.  The O-QPSK IL2P cases at 1600 symbols a second go from
27518 to 27756 frames uncoded and from 26474 to 26482 with LDPC, and
stay at 31926 with K=7.  At 16000 they go from 20164 to 20238 uncoded
and from 19285 to 19308 with LDPC, and stay at 20431 with K=7.  The
largest fall is 4 frames (LDPC at -6 dB, noise alone and combined).
HDLC's flags, whose lines give O-QPSK no timing, are measured once.
Retuning in each window on them lost K=7 HDLC a frame at 0 dB over seeds
1-20.

O-QPSK's lines are also measured at three samples a symbol.  At the
RRC's roll-off of 0.25, r(n)² occupies ±1.25/T, so when it is sampled at
3/T nothing aliases onto the lines at ±1/T.  Over a clean 0x1b preamble
at 16000 symbols a second, the measurement gives the carrier within 10⁻³
rad and the Q rail's instant within 10⁻³ samples.

If only the frequency were measured, the Costas loop could settle on
0x1b in a stable false lock near ±35°.  There the alternating rail is
weaker at its instant than the value mixed in from the other rail, and
one decision in four is wrong.  Noiseless uncoded IL2P bursts were tried
from carrier phases every 15° and every start sample.  With the
frequency alone, they failed to lock within the preamble from 45° and
60° on carrier, from 45° at +25 Hz and from 75° at −40 Hz.  With the
full measurement they lock from all of them.

At three samples a symbol the lines of a clean signal are larger: 0x1b's
are both 0.135, and the flags' are 0.127 and 0.0007.  Stretches of
LDPC-coded FX.25 frames that repeat for a window reach 0.051 at 6 dB.
With a threshold of 0.04 these set the loops wrongly, and over seeds
1-200 LDPC FX.25 lost 8 frames.  The threshold at that rate is therefore
0.06.  0x1b's lines fall below it only at 6 dB and lower (23 of 640
preambles at 6 dB over 40 seeds).

Over the channel check at 20 seeds, O-QPSK 16000 recovers 8988 frames
with or without the measurement.  Uncoded IL2P goes from 1031 to 1034
(at 6 dB with every impairment from 76 to 79) and LDPC IL2P from 960 to
957.  Over seeds 1-200 the total goes from 90047 to 90056, uncoded IL2P
from 10282 to 10292 and LDPC IL2P from 9661 to 9660.

QPSK at 16000 symbols a second also needs the phase and instant, and not
only the frequency.  With the frequency alone, it lost frames on the
clean channel under the channel check's phase condition, which turns
each keying by its own carrier phase
([modem-composition.md](modem-composition.md)).  Over seeds 1-20, K=7
HDLC decoded 77 of 80 and uncoded IL2P 79.  Each lost frame was the
first of a keying whose carrier was 30-50° from the loop's phase.

Seeds 12 and 14 started the first keying at 35.8° and 35.5°, and seed 2
at 34.7°.  In these, the loops were caught in the false lock through the
K=7 flags: the Costas loop's phase cycled between −0.10 and −0.25 rad
against a carrier of 0.61 (45° off), the decision instants alternated
between 0.87 and 0.05 samples from the symbols', and the decisions were
±1.16 on one rail and ±0.4 on the other.  The loops came out of it only
some 70 symbols into the frame, when data arrived.  In seed 5, the
carrier of the third uncoded IL2P keying was turned 30° from the
second's, and the keying started a third of a symbol later.  Without
noise, K=7 HDLC failed to lock within its preamble from 35° and 45°, and
uncoded IL2P from 30-50°, at some of the three start samples.

When the phase and instants are measured and used to leave the false
lock, every coding locks from every start sample at phases every 5°.
Over seeds 1-20 QPSK 16000's phase cases recover 2799 frames, against
2789 with the frequency alone, and every clean control recovers 80 of
80.  No case without the phase condition changes (8994).

With the measurement, the burst locks within the preamble from every
carrier phase and start sample at 0, ±10, ±25 and ±40 Hz.  Over the
channel check's PSK cases at 20 seeds it recovers 42919 frames, where
the loops alone recovered 42480.  QPSK 1600 gains 211, O-QPSK 1600 gains
217, O-QPSK 16000 gains 11, and QPSK 16000 is unchanged.  60 cases are
better and 10 are worse, each by one or two frames at 12 dB or below.

### Symbol timing recovery

Below 4 samples a symbol, the receiver times symbols with a
Mueller–Muller detector after carrier correction and O-QPSK component
alignment.  With component-wise sign decisions `d(y)`, the timing error
is:

```
e = Re(conj(d(previous)) * current - conj(d(current)) * previous)
```

A positive error lengthens the next decision interval, and a negative
error shortens it.  Each decision sample is found by linear
interpolation.  The PI gains are converted from symbols to samples using
the number of samples per symbol.

The integrator estimates the correction to the period, and is limited to
a quarter of the nominal period in either direction.  The proportional
correction applies only to the next interval.  The first symbol produces
no error, and only supplies the previous value for the second.

At 4 or more samples a symbol, BPSK, QPSK and O-QPSK are timed instead
by Gardner's detector, `e = Re((previous - current) * conj(midpoint))`,
at a loop bandwidth of 0.01.  Both detectors are in `psk::timing`.
Gardner's therefore covers QPSK and O-QPSK at 1600 symbols a second at
48 kHz, and NinoTNC's BPSK 1200 and QPSK 3600 at 7200 Hz.  The builder
chooses the detector by rate unless it is told which to use.  On
KK4HEJ's BPSK tracks Gardner's detector decodes 756 listed frames.  The
decision-directed loop decodes 612, because BPSK's Q rail is empty and
its sign decisions there are noise.  On the QPSK tracks, at 4 samples a
symbol, Gardner's decodes 1338 against 1314.

When a burst starts a third of a symbol off, the four-symbol pattern of
HDLC's flags would hold Gardner's loop at a false equilibrium through
the whole preamble.  The loop is therefore set to the decision instant
measured over the preamble, as the decision-directed loop is.  It then
acquires from every carrier phase and start sample, on carrier and ±25
and ±40 Hz off.

With the measurement, Gardner's loop recovers 13187 frames over the
channel check's QPSK 1600 cases at 20 seeds, where the decision-directed
loop recovers 12452.  59 cases are better and 8 worse (by at most 4
frames, all at 0 dB or below), with no violations.  Without the
measurement, over the channel check's QPSK 1600 cases at 20 seeds,
Gardner's loop recovers 22059 frames where the decision-directed loop
recovers 21148.  With its own bandwidth narrowed to 0.01 the
decision-directed loop recovers 21847, so part of the gain comes from
the detector and not only from the narrower loop.

Gardner's loop needs a narrower bandwidth than the 0.03 that the
decision-directed loop had in these comparisons.  At 0.03 it changes the
period by some 0.7 samples a symbol, and it slipped a symbol at the
start of an IL2P frame when the preamble was 0x55 octets, which are one
repeated QPSK point and carry no timing.  Gardner's detector is not used
at 16000 symbols a second, because at 3 samples a symbol its midpoint is
interpolated between samples a third of a symbol apart.  At that rate
(at 0.03) QPSK recovered 8609 frames against the decision-directed
loop's 8907, and O-QPSK lost clean IL2P controls (LDPC went from 80 to
0).

O-QPSK at 1600 symbols a second can be timed by Gardner's detector only
because the carrier and timing of its preamble are measured together
(Preamble acquisition, above).  When only the frequency was measured,
O-QPSK 1600 IL2P with a 0x55 preamble lost a clean-control frame, and 33
cases fell below their bounds.  With a fill that carries timing (IL2P's
preamble on coherent QPSK and O-QPSK, below), uncoded IL2P fell from
1370 to 1347 frames.  Six cases were below their bounds, and at 0 dB 25
Hz off 59 frames were recovered against a bound of 74.

The cause was that from carrier phases near 45° the loops stayed at the
saddle through the preamble.  At 0 dB 25 Hz off, seed 2, the timing
stayed a quarter symbol off and the carrier 30-37° off from the time the
frequency was measured until the sync word.  Even on a clean burst, the
demodulator timed by Gardner's detector was not yet decoding correctly
at the end of IL2P's preamble from most start samples at most carrier
phases.  The decision-directed loop, three times as wide, left the
saddle within the first symbols of the frame.

With the joint measurement, the demodulator timed by Gardner's detector
decodes correctly by the end of the preamble from every carrier phase
and start sample, on carrier and 25 Hz either side.  Over the channel
check at 20 seeds O-QPSK 1600 recovers 12794 frames, against the
decision-directed loop's 12156 (12163 with the measurement, before its
interpolation fraction was bounded):

| O-QPSK 1600 | Decision-directed | Gardner |
|---|---|---|
| HDLC uncoded | 1339 | 1339 |
| FX.25 uncoded | 1386 | 1461 |
| IL2P uncoded | 1370 | 1424 |
| HDLC K=7 | 1313 | 1391 |
| FX.25 K=7 | 1252 | 1462 |
| IL2P K=7 | 1449 | 1647 |
| HDLC LDPC | 1357 | 1374 |
| FX.25 LDPC | 1346 | 1346 |
| IL2P LDPC | 1344 | 1350 |

Forty cases are better and twenty worse, none below its bound.  The
largest losses were in K=7 HDLC 25 Hz off, which fell from 60 to 43
frames at 0 dB (bound 14), as it does with Gardner's detector alone.

In this comparison the measurement always ran over four symbols.
K=7-coded flags repeat every eight, so that preamble was not measured
and the Costas loop started the first keying at 0 Hz.  As a result the
first frame was lost at every SNR 25 Hz off (58 of 80 decoded at 18 dB
timed by Gardner's detector, 60 timed by decisions).  When it is
measured over eight symbols (Preamble acquisition), the K=7 code's
preamble tunes the carrier loop before the preamble ends.

Over the channel check at 20 seeds, this takes K=7 HDLC on O-QPSK 1600
from 1391 to 1641 frames and K=7 FX.25 from 1462 to 1647.  Every case 25
Hz off either side, from 0 to 18 dB, decodes 80 of 80.  On QPSK 1600,
K=7 HDLC goes from 1650 to 1672 and K=7 FX.25 from 1655 to 1671.  The
total goes from 52154 to 52629, with no case below its bound, and the
largest fall is one frame (K=7 FX.25 at −6 dB on carrier).

O-QPSK and QPSK at 16000 symbols a second use the decision-directed
loop, because Gardner's detector does not acquire the configured
coded-flag preamble at that rate.  On the fixed test waveform, its mean
timing error had several zero crossings within a symbol interval, and
the running loop drifted through the header even though there was no
frequency or clock offset.  The decision-directed detector avoids this
by using the constellation decisions, which are available once the
carrier has been removed.

[The MathWorks symbol synchronizer
reference](https://www.mathworks.com/help/comm/ref/comm.symbolsynchronizer-system-object.html)
defines this detector, and explains that it suits narrowband signals and
needs carrier recovery ahead of it.  Tests check literal detector
errors, the exact HDLC address header after coded flags, and complete
frames.

The exact-frame tests cover clean QPSK, a 0.3-radian phase offset with
frequency offsets of -0.0002, 0 and +0.0002 radians per sample, all 30
initial sample phases at 1600 symbols/s and 48000 samples/s, and
single-sample input chunks.  Both recovery loops are enabled throughout.
Each case must recover the literal AX.25 frame through the HDLC FCS
check.

### LDPC TC512 framing

The coding of a PSK channel is configured explicitly as uncoded, Viterbi
K=7 or LDPC TC512.  The daemon maps that configuration to the same modem
coding for both TX and RX.  LDPC uses the Labrador codec, with 256
information bits in a codeword of 512 bits.

The LDPC stream format is timberwolf's own.  The 64-bit marker
`034776C7272895B0` is sent before each codeword, and marker, data and
parity bytes are all sent MSB first.  Each transmit call splits its L2
bit stream into 256-bit blocks and pads the last one with zeros if it is
short.  It then adds a tail of 64 zero bits, which gives the
pulse-shaping filter enough channel symbols to finish without starting a
new codeword.  Because each transmission begins with its own marker, the
receiver reacquires on each of a series of transmissions.  Empty input
produces no output.  The payload's boundaries are determined after
decoding by the L2 framing.

The receiver searches for a complete marker and then collects exactly
512 bits, without looking for markers inside the codeword.  The
bit-flipping decoder runs for at most 100 iterations.  If it converges,
the receiver emits the codeword's 256 information bits, and if it does
not, the receiver emits nothing.  In both cases it goes back to
searching for a marker.  The state of the search and any partly
collected block persist across audio chunks.

The history of the last 64 bits, which is compared with the marker, also
advances while a codeword is being collected and is kept when the
codeword ends.  This matters after a symbol slip, when a codeword can
take in the first bits of the next marker.  Because those bits are still
in the history, the marker is recognized when its remaining bits arrive.
A marker inside a codeword never restarts collection, since the receiver
accepts markers only while it is searching.

The byte-oriented LDPC decoder checks that a codeword has exactly the
length of the selected code before it calls Labrador.  It returns None
for empty, truncated and oversized inputs, as it does for codewords on
which decoding does not converge.  Malformed input is therefore reported
as a decoding failure, and does not trip an assertion.  This applies to
every supported TC and TM code.

The format uses the TC512 code and the LDPC start sequence from [CCSDS
231.0-B-4](https://ccsds.org/Pubs/231x0b4e1.pdf), but this does not make
it interoperable with CCSDS links.  The exact codeword test uses the
fixture published in the encoder tests of Labrador LDPC 1.2.1, whose
data is 0 through 31 with a fixed parity.  Receiver tests assert literal
HDLC frame bytes for QPSK and O-QPSK, across blocks and with chunks of a
single IQ sample.  The tests with longer chunks cover 1600 and 16000
symbols/s.

### Transmission boundaries

PSK modulation accepts its bits in slices of any length.  It keeps the
state of the RRC filter and the O-QPSK stagger between calls, and its
output length is always the number of symbols times the samples per
symbol.  Ending a packet is a separate operation.

At the end of a packet, `Tx::finish` emits the rest of the filter's
response, with zeros as input, before the daemon completes the audio
output and releases PTT.  It processes `tap_count - 1 +
ceil(stagger_samples)` input samples, which is enough to empty both the
pulse-shaping filter and the Q delay.  It emits nothing if no symbol has
been sent since it was last called.  This drain adds no protocol bits,
no extra flags and no padding for the receiver's benefit.

Without the drain, a packet would stop at the last symbol's input
samples, and the physical pulse response would be cut short.  The
samples left in the filter would come out only at the start of a later
transmission, so in a clean run just the final frame would be missing.
A test with a literal 65-tap impulse response checks the complete
waveform and repeated bursts.  Finite-packet tests of the configured
modem check QPSK/O-QPSK with uncoded and Viterbi HDLC/FX.25/IL2P, plus
O-QPSK DSSS, using the default lead and tail settings and no subsequent
transmission.

### Quadrant ambiguity

A QPSK Costas loop can lock at any of four phases, a quarter turn apart.
The receiver therefore evaluates four hypotheses, one for each fixed
rotation of the I/Q input, each with its own demodulator and FEC/framing
state.  All of them use the same default recovery settings.

For O-QPSK, rotating the input is not enough to cover a quarter turn.  A
quarter turn exchanges the rails, and the receiver delays the I rail by
half a symbol, so after a quarter turn the loops lock with each symbol's
Q rail paired with the next symbol's I rail.  The demodulator's symbols
are then `(-Q[k-1], I[k])`, and they are off by the same quarter turn in
every rotated hypothesis.  Without a code, that stream is the
transmitted bits one bit late with every I bit inverted.  Under the K=7
code, no pair of bits in it belongs to one code symbol.

O-QPSK therefore adds a second hypothesis for each rotation, which makes
eight in all.  It re-pairs the rails one rail back, forming `(I[k-1],
Q[k-1])` from the previous symbol's Q rail and this symbol's negated I
rail.  Both pairings are needed because the one in which the loops end a
preamble is not fixed (see IL2P's preamble under the K=7 code, below).

Coherent BPSK (`psk::Mode::Bpsk`) has only two rotations, half a turn
apart, so it needs two demodulators.  Its symbols carry one bit each, so
under the K=7 code the receiver cannot tell which of two successive bits
begins a code symbol's pair.  Each rotation therefore feeds two Viterbi
decoders, the second paired one bit later (`Code::decoders`).

A hypothesis delivers a frame only if it passes the protocol checks,
including the FCS.  A K=7 path must also have a decoder whose output
agrees with the received symbols.  The second condition is needed
because the wrong hypotheses also decode every keying, and occasionally
produce a frame.

This happened on seed 4 of QPSK 16000's K=7 HDLC phase case on a clean
channel.  The last keying reached hypothesis 0 turned by 270 degrees
(445 of 447 of its decisions are the transmitted symbols under that
turn).  A K=7 stream turned by a quarter turn is not a codeword, but the
Viterbi decoder still decodes it, to a pseudo-random stream.  In that
stream the HDLC decoder found flags around a 38-byte span whose FCS
checked, which has a chance of 1 in 65536 for each span.

Which stream comes out depends on the state of the decoder's survivors
when the keying begins.  If the decoder is fed from 200 symbols before
the keying, the frame appears, and if it is fed from the keying's first
symbol, it does not.  Any change to the loops therefore makes such
frames appear in other places.  Without the condition, over seeds 1-200
of the 999 O-QPSK, QPSK and DSSS cases, the receiver decodes five such
frames with the uncorrected loops, two of them from K=7 paths.  Over the
K=7 cases among them, the corrected loops decode three.

The decoder measures how well its best path fits the symbols as it runs.
At each step it compares the gain in the best path metric with the
step's total |LLR|.  The ratio is the agreement between the decided path
and the symbols, weighted by their confidence, and is 1 for a codeword
stream on a clean channel.  A stream that is not a codeword cannot be
fitted as well.  With random K=7 data, Gaussian noise and 256-step
windows, a stream turned by a quarter turn scores 0.76-0.80 at Es/N0 10
dB, and 0.83-0.86 at 0 dB, where noise reduces the difference between
paths.  The codeword stream scores 0.95 and above at 4 dB and 0.85-0.90
at 0 dB.  A codeword stream with one coded bit in eight contradicted,
which the decoder still decodes, scores 0.75.

Each K=7 decoder keeps a running value of the agreement that decays over
256 steps, and reports with each bit whether its path agrees, meaning
that the value is above 0.85.  While it does not, the path refuses any
frame that its deframer completes.  The turned keying described above
scored 0.83, and the genuine frames scored 0.96 and above.  The uncoded
and LDPC paths always count as agreeing.

Over seeds 1-200 of the K=7 cases of O-QPSK and QPSK at 1600 and 16000
symbols a second, this check refuses all three wrong K=7 frames and no
genuine one.  Over all 999 cases, the corrected loops and this rule
together decode 32213 frames more than without them, and one wrong frame
of this kind instead of three.  That one is from an uncoded path (seed
179 of QPSK 16000's uncoded HDLC drift case at 6 dB: 0xba 0x03 0x1f, 32
bytes of 0x8b, 0x75, which is the repeating fill of a turned keying).
Resetting the survivors at the start of each keying would not help, as
it would only change which turned keyings decode to frames.

Noise also fits the decoder's path fairly well.  Over 400000 steps of
symbols drawn at random, the agreement had a median of 0.855 and a
maximum of 0.879, whatever the scale of the symbols.  These are measured
values and not bounds: noise can exceed any limit below 1 by chance, and
20000 random symbols of one fixed seed do pass 0.88.  In a stretch with
no keying, the agreement is therefore above 0.85 more often than not,
and a frame completed then is accepted if its FCS checks by chance.
Seed 58 of QPSK 16000's K=7 HDLC drift case at -6 dB decoded such a
frame, 14 bytes opened by a single flag.  Its path agreed at 0.858, and
a quarter turn of it at 0.872.

No limit on the agreement alone can refuse that frame, because over
seeds 1-200 a genuine frame that was opened by two flags also decoded at
0.858.  Refusing a frame when another hypothesis fits better at its last
bit does not work either: it lost 3837 genuine frames.

Each K=7 decoder therefore reports with each bit one of three degrees of
fit (`coding::Fit`).  At 0.85 or below, the path fits no better than a
quarter turn of a codeword would.  Up to 0.88 it fits as well as noise
usually does, and above that it fits as a codeword does.  In the first case the
path refuses every frame that it completes, and in the second it refuses
an HDLC frame that was opened by a single flag.  The number of flags
separates noise from a keying because a keying sends two flags or more
before each of its frames, whereas noise produces a single flag at one
bit position in 256 and two in a row at one in 65536.

An uncoded path has no code by which to measure its fit, and a quarter
turn maps the QPSK constellation onto itself.  The four demodulators are
in effect one loop fed with rotated input, so their carrier, timing and
decision statistics are the same, and their decisions are rotations of
each other (in seed 179 this is true bit for bit).  Only the bits can
tell the rotations apart, and the only bits known in advance are those
of the framing.

In seed 179, the second keying's flags reached quadrant 3 turned into
the repeating octet 0x8b, which contains no flag.  The bits between the
two keyings happened to make a flag there, which opened a span.  The
turned flags did not close it, and 36 bytes later a flag that occurred
by chance in the turned frame did, and the FCS checked.  Within that
span, quadrant 0 received the keying's flags, 31 in a row, and its
frame.

When HDLC frames on different paths overlap, at most one of them is the
keying's, and the number of consecutive flags that opened each frame
shows which.  A keying sends 32 flags before its first frame and two
between its frames.  The fill of a turned keying contains none.  Turned
data contains a flag by chance at one bit position in 256, and two in a
row at one in 65536.

The HDLC decoder therefore counts the consecutive flags that opened the
span it is receiving, and the bits it has received since then
(`hdlc::Opening`).  Each uncoded path also counts the bits that it has
deframed.  An uncoded frame that was opened by two flags or more is
accepted as soon as it is received.

A frame that was opened by a single flag is held if another path is
receiving a span that was opened by more flags, and all of those flags
were received after the frame opened and before it closed.  This is the
situation in seed 179, where the keying's flags open its own frame's
span inside the wrong one.  The receiver refuses the held frame if
another path delivers an overlapping frame that was opened by more flags
and passes its FCS, and otherwise accepts it.  The frame has to be held
because, in seed 179, the wrong frame closed before the keying's own
did.

The receiver does not wait for a span that opened before the frame.  At
-6 dB, a keying's garbled flags left its last frame opened by a single
flag.  Two such frames waited past the end of their recordings for spans
of turned bits that had been opened earlier by two chance flags, and
that no flag closed.  The receiver also does not wait for a span whose
run of flags began before the frame opened.  Such a run belongs to the
frame's own keying, received on another path a few bits off.  Over seeds
1-200, four genuine K=7 frames, each the last of its recording, waited
past the end because of such runs, of 30 and 33 flags, that ended 1 to 3
bits after their own.

It takes another frame to refuse a frame, and flags alone are not
enough.  A frame's payload, when turned, can contain any number of flags
(a run of ASCII zeros, 0x30, is a run of flags turned by half a turn).
If a frame were refused whenever another quadrant received flags during
it, such frames would be lost.  Only a frame that passes its check in
the other quadrant shows that the keying is there.

For the same reason, a frame opened by two flags or more is not held.
Two situations look alike from the flags.  In one, a turned keying
follows the previous one with no gap, so that a path still in the tail
of the previous keying is in a span opened by five flags while another
quadrant receives the new keying's flags.  In the other, a path is
receiving a keying's second frame, and another quadrant receives its
payload as flags.  Only the frame check in the other quadrant tells them
apart, and waiting for it would hold the second frame for as long as
that quadrant's span lasts.

The LDPC paths are not compared in this way, and rely on their code.  An
LDPC path decides a whole block at once, so the decided bits are not in
step across paths.  When the paths were arbitrated by their bit counts
anyway, they lost 5350 genuine LDPC HDLC frames over seeds 1-200.

Two kinds of wrong frame can still be accepted on an uncoded path.  One
is a frame opened by a single flag across a keying whose own frame fails
its FCS.  The other is a frame opened by the previous keying's flags
across a turned keying that follows with no gap.  In both, the FCS of
the span has to check by chance.

On the K=7 paths, as on the uncoded ones, the decided bits are in step
across the hypotheses (`coding::Decoder::in_step`), because each path
decodes one bit per code symbol through the same traceback.

The code cannot detect a half turn.  Every generator of the K=7 code has
odd weight, so the complement of a codeword is also a codeword, that of
the complemented bits.  The hypothesis half a turn away from a keying
therefore decodes its bits complemented, and agrees with its symbols as
well as the correct hypothesis does.  A complemented run of flags
contains no flag.

This caused a wrong frame in seed 119 of QPSK 16000's K=7 HDLC phase
case at 0 dB.  Quadrant 3 was in a span opened by the five flags of its
first keying's tail when the second keying arrived half a turn from the
first.  The turned preamble, 0xc0 repeated at the span's alignment,
contained no flag.  A flag that occurred by chance in the turned frame
closed the span 39 bytes later, and its FCS checked.  Within that span,
quadrant 1 received the second keying's 28 flags and its frame.

The K=7 paths are therefore arbitrated too.  The receiver holds every
frame that a K=7 path accepts, and not only those opened by a single
flag, while another K=7 path is receiving a span that was opened within
it by more flags.  It refuses the held frame if the frame in that span
passes its FCS.

An uncoded frame opened by two flags or more is not held, because a
quadrant that receives the payload of a keying's second frame as flags
would hold it for as long as that span lasts.  With K=7 this is not a
concern.  At a quarter turn, a K=7 path decodes to bits as random as
noise, which contain two flags in a row at one bit position in 65536.
At a half turn it produces a run of flags only where the keying's own
bits contain a run of their complement, 0x81 repeated.  Another K=7 path
that is not receiving the keying correctly will therefore seldom find
more flags within one of its frames.

The arbitration of uncoded paths was measured over seeds 1-200 of the
999 O-QPSK, QPSK and DSSS cases, both as sent and with each keying's
phase turned (`channel --every-phase`).  In every case the receiver
decodes the same transmitted frames as without it, 935356 and 933388 in
total.  It refuses the one wrong frame that came from an uncoded path:
every-phase seed 80 of O-QPSK 16000's uncoded HDLC drift case at 18 dB,
19 bytes that include a turned fill, 0x4d 0x4d 0x4d.  The other wrong
HDLC frames came from K=7 paths (seed 58 of QPSK 16000's K=7 HDLC drift
case at -6 dB, seed 119 of its phase case at 0 dB, and every-phase seed
119 of its noise and phase cases at 0 dB).

With the check against noise and the K=7 arbitration as well, over the
same seeds and cases, the receiver still decodes every one of those
frames in every case, 935356 and 933388, and no wrong HDLC frame.  The
93 wrong frames that remain are IL2P frames, which these rules do not
affect.  The present loops do not produce seed 179's frame, so its
recorded keyings are kept as a unit test.

If several hypotheses decode one transmission, the receiver reports it
once ([modem-composition.md](modem-composition.md)).  Rejected
hypotheses still count toward the per-path failure statistics, as AFSK
diversity paths do.  Each configured PSK receive path needs four PSK
demodulators, and for O-QPSK eight FEC and framing paths.  The real-time
check (`tools/bench.sh`) measures the cost.

Exact tests of the configured receiver cover QPSK and O-QPSK at 1600 and
16000 symbols/s, all four rotations, and input chunks of 1024 floats and
of a single IQ sample.  They require exactly one payload, and require
that a frame with a corrupted FCS is rejected.

Further tests require every frame to be decoded on a clean channel.  At
1600 symbols/s they cover BPSK, QPSK and O-QPSK with every coding and
framing.  O-QPSK Viterbi IL2P is tested at 1600 and 16000 symbols/s from
each start sample through a symbol, and uncoded and LDPC-coded QPSK and
O-QPSK IL2P at 1600 symbols/s from each of the 30 start samples.  The
coherent modes use no differential encoding.  IL2P v0.6's differential
maps are a separate modulation, described below.

### IL2P's preamble under the K=7 code

The preamble and tail octet is chosen by framing and modulation
(`framing::preamble(framing, modulation, ..)`).  IL2P under the K=7 code
idles with 0xdd, because the usual 0x55 gives O-QPSK no timing there.
The code turns 0x55 octets into symbols that alternate between `(1,1)`
and `(0,0)`, which O-QPSK's stagger makes into the tone `exp(j*pi*t/T)`.
From a tone, the receiver can find only the combination of carrier phase
and timing given by the phase less `pi*tau/T`, and no receiver can
separate the two.  The loops drifted along that line of equivalent
states through the preamble, and settled on either pairing as the sync
word arrived, which garbled it on every hypothesis.

The coded preamble therefore has to carry timing.  0xdd is coded to the
four-symbol pattern `(1,1),(0,0),(0,0),(0,0)`.  Both rails are equal,
but under the stagger the pattern is not a tone, and it repeats within
the four symbols of the preamble measurement.  Every octet that has a
period of four symbols is coded to equal rails, so none of them gives
Oerder and Meyr's estimator a line under O-QPSK.  The advantage of 0xdd
is that the decision-directed loops have a single lock on it, and not a
line of them.

0xdd suits only the K=7 code.  Uncoded and LDPC IL2P lost frames with it
at both rates (O-QPSK 16000 uncoded IL2P's clean control decoded 60 of
80).  Over the channel check at 20 seeds, using 0xdd in place of 0x55
gains the Viterbi IL2P cases 586 frames.  O-QPSK 1600 gains 180 in 20
cases, with none worse, O-QPSK 16000 gains 377, with one case 1 frame
worse, QPSK 1600 gains 19 and QPSK 16000 gains 10.  Every Viterbi IL2P
noise/18 case decodes 80 of 80, and the clean O-QPSK Viterbi IL2P
channel decodes every frame from every start sample at 1600 and 16000
symbols a second.

Other octets were tried as well.  Under the K=7 code the only octets
whose symbols alternate are 0x55 and 0xaa, and in both the rails
alternate together, which is the tone under O-QPSK's stagger.  The
octets with a period of four symbols, which the preamble measurement
needs, are coded to equal rails.  Compared with 0xdd over the channel
check at 20 seeds, 0x55 cost QPSK 1600 19 frames and O-QPSK 16000 376.
0x33, 0x66 and 0x99 cost O-QPSK 1600 17 to 23, while on QPSK 0x11, 0x33
and 0x99 were within 2.  The K=7 code therefore uses 0xdd in every
coherent mode.

### IL2P's preamble on coherent QPSK and O-QPSK

Uncoded and LDPC-coded IL2P on coherent QPSK and O-QPSK idles with 0x1b
instead of 0x55.  IL2P's 0x55 octets are the QPSK point `01` repeated.
Neither rail changes, so neither timing detector can find a decision
instant from them, nor can the preamble measurement, and a frame would
begin wherever the timing loop had drifted to.  If Gardner's loop
started near half a symbol off, it stayed there through the sync word,
with its decisions near zero on one rail.  As a result a clean QPSK
channel at 1600 symbols a second lost the first frame from start samples
6-12 of 30 when uncoded, and from 9 with LDPC.

The fill can be changed freely, because coherent PSK is timberwolf's own
wire format.  IL2P v0.6 itself recommends for PSK a preamble that
reverses the carrier, as zeros do under its differential maps (below).
0x1b is the symbols `00, 01, 10, 11`.  The Q rail reverses every symbol
and the I rail every second symbol, and the pattern repeats every four.
Under LDPC the preamble's 32 octets are one block, which is sent as the
marker, the fill as the systematic half of the codeword, and its parity.
BPSK keeps 0x55, which on BPSK reverses the carrier every symbol.

The fill has to give timing to both detectors at both rates.  0x33 is
the symbols `00, 11` alternating, so both rails reverse every symbol,
which suits Gardner's detector.  However, Mueller and Muller's detector,
which is used at 16000 symbols a second, has no error on a sequence that
alternates every symbol, and under O-QPSK's stagger two rails that
alternate together are again a tone.

The fills were compared with 0x55 over the channel check at 20 seeds,
with Mueller and Muller's detector timing O-QPSK at both rates.  0x33
gained QPSK 1600 85 frames uncoded and 44 with LDPC.  It cost QPSK 16000
13 and 56, with six cases below their bounds, and lost O-QPSK LDPC
frames on the clean channel from some start samples at both rates.  In
0x27, 0xb1, 0x4e, 0x72 and 0x8d one rail alternates and the other
repeats every four symbols.  They put one, three, six, six and six of
O-QPSK 1600's uncoded IL2P cases, off frequency or combined, below their
bounds.  On QPSK, 0x1b, 0x27, 0x6c, 0x72 and 0xe4 gained about the same.
With 0x1b no case falls below its bound and no frame is wrongly decoded:

| Profile | IL2P uncoded | IL2P LDPC | All cases |
|---|---|---|---|
| QPSK 1600 | 1369 -> 1440 | 1325 -> 1360 | 13206 -> 13312 |
| QPSK 16000 | 1021 -> 1038 | 909 -> 963 | 8923 -> 8994 |
| O-QPSK 1600 | 1360 -> 1370 | 1333 -> 1344 | 12135 -> 12156 |
| O-QPSK 16000 | 1031 -> 1031 | 938 -> 960 | 8966 -> 8988 |

Two cases fell, both within their bounds: uncoded O-QPSK 1600 IL2P at 0
dB off frequency from 80 to 77, and uncoded O-QPSK 16000 IL2P at 6 dB
with every impairment from 78 to 76.  The second is caused by the Costas
loop's false lock on 0x1b at three samples a symbol.  When O-QPSK's
carrier and timing are measured there (Preamble acquisition), it decodes
79.

When O-QPSK 1600 with 0x1b was timed by Gardner's detector but only the
frequency was measured, it recovered 12674 frames, against the
decision-directed loop's 12156.  K=7 IL2P went from 1449 to 1613, K=7
FX.25 from 1252 to 1462 and uncoded FX.25 from 1386 to 1459.  But
uncoded IL2P fell from 1370 to 1347, with six cases below their bounds
(at 0 dB off frequency, 59 against a bound of 74), and with 0x27 ten
fell.  Now that O-QPSK's carrier and timing are measured over 0x1b
(Preamble acquisition), Gardner's detector times O-QPSK 1600, and
uncoded IL2P recovers 1424.

### IL2P v0.6 differential PSK (NinoTNC)

IL2P v0.6 defines PSK symbol maps that carry data in the change of
carrier phase from one symbol to the next.  For BPSK, a 1 bit is no
change and a 0 bit is half a turn.  For QPSK, each dibit, with its first
bit the more significant, turns the carrier as follows: 11 = 0, 10 =
+90, 01 = +270 and 00 = +180 degrees.  The recommended preamble is 0
bits, which reverse the carrier every symbol.

NinoTNC uses these maps.  Its BPSK mode sends 1200 symbols a second on a
1500 Hz carrier with an RRC roll-off of 0.9, and its QPSK mode 1800
symbols a second on 1650 Hz with a roll-off of 0.3.  These are the
signals recorded in KK4HEJ's modem-test-snr tracks, at 7200 samples a
second.  The points of the QPSK map are timberwolf's Gray constellation:
00, 10, 11 and 01, starting at 45 degrees and a quarter turn apart.

In the code this modulation is `channel::Modulation::Differential { map,
symbol_rate, rrc_alpha }`.  To transmit, `psk::differential::Encoder`
turns the data bits into constellation symbols whose changes carry them,
and the coherent PSK transmitter (`psk::tx::Tx` in the map's mode)
shapes those symbols.  `framing::preamble` idles IL2P with zero octets
on this modulation.

To receive, `channel::receive::Differential` runs the coherent
demodulator in the map's mode (RRC, the preamble measurement, Costas,
timing), and `psk::differential::Decoder` recovers the bits from the
change between successive decisions.  A path therefore decodes correctly
at whichever rotation the carrier loop locks, and no rotation hypotheses
are needed.  The preamble measurement finds the carrier's phase, within
its ambiguity, from the decision samples raised to the power of the
constellation's order (squared for BPSK).

The decoder also reports how far each bit can be trusted.  Each bit
depends on two decision samples, the previous symbol's and this one's.
Its reliability is the smallest magnitude among those rails of the two
samples whose change of sign alone would flip the bit.  For BPSK that is
the weaker of the two symbols.  For QPSK, a change of sign on one rail
turns the symbol a quarter turn, which flips one bit of the dibit.  The
receiver passes each bit and its reliability to IL2P's decoder, which
with the trailing CRC flips the least reliable bits of a damaged header
or CRC (Soft decisions in [il2p-wire.md](il2p-wire.md)).

The receiver runs two such paths over the same samples, each with its
own demodulator, decoder and IL2P state, and returns the frames of both.
`channel::receive::Receiver` reports a transmission that both decode
once, as it does for AFSK's paths.  The paths differ only in the
bandwidth of the timing loop, which is Gardner's usual 0.01 in one and
0.03 in the other.

Neither bandwidth is enough alone.  At 0.01 the loop takes some 100
symbols to pull in, which is longer than a keying's preamble, and below
about 5 dB the preamble measurement does not fire.  A keying that starts
a fraction of a symbol off the previous one therefore loses its first
frame.  For example, frame 25 of the 4 dB BPSK track opens the third
keying after 861 bits of noise, and was received with 122 bit errors.
The path at 0.03 acquires within the preamble, but alone it loses frames
that the narrow loop decodes (QPSK at 6 dB falls from 65 to 64, and at 9
dB from 99 to 98).

Together they decode 2243 listed frames on the modem-test-snr IL2P+CRC
tracks, against 2210, and lose none.  This takes about 1.7 times the
receive time (62 s of the 4 dB BPSK track in 0.068 s, against 0.039 s).
With no tx delay, BPSK keyings a fraction of a symbol apart lost a frame
at three of 18 start samples, and QPSK with 5 ms lost one at three of
12.  With both paths, none is lost.  The builder's `ted_bw` sets the
bandwidth of either detector.  Otherwise each has its own default (0.01
for Gardner's, and 0.01 for the decision-directed detector, whose loop
is corrected for the detector's gain).

The gains of the decision-directed loop, like those of the Costas loop,
are computed for a detector whose mean error is the timing offset
itself, in symbols.  Measured open loop on random data, the mean error
of Mueller and Muller's detector is 2.5 times the offset at 16000
symbols a second, for both QPSK and O-QPSK, and 2.08 times at 1600.  For
the raised cosine it is 2√2·cos(πα)/(1 − 4α²), from the slope of the
pulse a symbol away from its peak, which is 2.67 at the roll-off of
0.25.  Without a correction, the loop therefore runs some 2.5 times
wider than its bandwidth says.

This can lose frames.  In seed 15 of O-QPSK 16000's K=7 IL2P case at 6
dB, with every keying turned by its own phase, the fourth keying is
measured and its carrier is correct before its frame.  But at 0.03 the
uncorrected timing loop slips a symbol inside the frame (51 decisions in
150 samples), and the frame is lost.  At 0.02 and below it does not
slip.  Over seeds 1-40 of the O-QPSK cases at 16000 symbols a second,
compared with 0.03, the uncorrected loop gains 705 frames at 0.02, 1279
at 0.015 and 2108 at 0.01, most of them K=7 at 0 dB, and at 0.01 no case
is worse.

`Mode::timing_detector_gain` returns the detector's gain.  For BPSK,
which has one rail, it is 2·cos(πα)/(1 − 4α²).  For QPSK and O-QPSK it
is 2√2·cos(πα)/(1 − 4α²), because they have two rails with their points
at ±1/√2.  `Recovery` divides its gains by the result, as the Costas
loop does.

Without the correction the loop is overdamped as well as too wide,
because its damping is 1/√2 times √2.67.  With it, the loop has the
bandwidth and damping it was designed for, and the bandwidth had to be
chosen again.  Over seeds 1-40 of the cases at 16000 symbols a second,
compared with the uncorrected loop, O-QPSK gains 1324 frames at 0.03,
2160 at 0.02, 2611 at 0.015 and 2986 at 0.01.  At 0.007 and 0.005 it
gains some 200 more, but K=7 HDLC at 0 dB is up to 12 worse.  DSSS at
0.01 gains 314.

QPSK at 0.01 gained 2174, but in K=7 HDLC's phase cases at 12 and 18 dB
it lost 14 to 30 frames at every corrected bandwidth from 0.04 down.  At
0.06 and 0.08, near the gain that the uncorrected loop had, it lost 423
and 2055, because its integrator was 2.5 times stronger.  Those keyings
start on K=7-coded flags, whose |r|² line at three samples a symbol is
0.0044 of the window's energy.  This is under the 0.01 needed to time
the symbols, so the preamble gave no timing.  The loop then stayed in
the flags' false lock, 45 degrees and a quarter symbol off, which the
uncorrected loop had been able to leave.

For this reason, when the line gives no instant, QPSK below four samples
a symbol searches its preamble as O-QPSK does, but with both rails
sampled at the same instant.  With the search, QPSK 16000 at 0.01 gains
2270 frames, with no case more than 3 worse.  At 1600 symbols a second
the line does time the flags.  There the search gained nothing and cost
LDPC FX.25 13 frames over the same seeds, so it is not used.  The
decision-directed loop runs at 0.01 in every mode.  The decode tracks
decode the same number of frames as with the uncorrected loop.

The receiver has no AGC, so the errors of the Costas and Gardner
detectors scale with the input level.  The effect was measured on the
BPSK tracks, which decode 756 listed frames as recorded.  With the level
6 dB lower or higher they decode 754 and 762, and 12 dB lower or higher
711 and 739.

### Viterbi decoder (optional FEC)

The code is a rate-1/2, constraint length K=7 convolutional code
(64-state trellis).  It is the same code as Voyager's, and is widely
used in amateur satellite work.

- Generator polynomials: G1=0x79, G2=0x5B (octal 171, 133)
- 64 states, which is trivial on CPU and also fits the GPU shader
- Soft-input Viterbi using the demapper's confidence values

Each data bit enters the encoder's register at the most significant end,
and the pair of channel bits is the parity of the register under G1,
sent first, and under G2.  A single one bit followed by zeros is
therefore sent as the binary digits of the generators read from left to
right, 1111001 as the first bits of the pairs and 1011011 as the second.
IEEE 802.11a uses the same code with the same order, and its worked
example (the SIGNAL field of Table G.7, encoded in Table G.8) is the
test vector for the encoder, for the CPU decoder and for the GPU shader.
After the data, the encoder adds six zero bits, which return the
register to zero.

The Viterbi decoder sits between the demapper and L2.  Without a code,
the demapper's bits go directly to L2.  IL2P's decoder also receives the
reliability of each bit, as described under Constellation demapper.

In live reception, the decoder keeps its 64 path metrics and a survivor
ring of 35 rows across input chunks.  Each received pair of LLRs
advances the trellis, and the metrics are normalized against the best
state.  The first 35 pairs produce no output.  After that, each pair
produces one bit, by a traceback from the current best state.  Empty
chunks leave the decoder's state unchanged, and its memory use does not
depend on the length of the burst.

There is also a complete-block decoder, for callers that know where the
blocks begin and end.  The boundaries of live audio chunks are not
codeword boundaries, so they never reset the streaming decoder.
[Continuous Viterbi
decoding](https://www.mathworks.com/help/comm/ref/vitdec.html) requires
the state to persist in this way, and has an explicit traceback delay.

Tests with literal wire vectors require identical delayed bits for
chunks of 1, 7, 31 and 128 symbols, with empty calls between chunks.
Tests of the configured QPSK and O-QPSK receivers require exact
FCS-validated frames at 1600 and 16000 symbols/s, including with
single-IQ-sample chunks at the higher rate.

## Audio crate: two paths

The audio crate's `IqAdapter` converts between the I/Q modem and the
physical audio interface.

### Direct baseband path

This path is for SDRs, and for radios that give direct access to the
modulator and discriminator:

```
RX: audio device → I/Q samples → modem
TX: modem → I/Q samples → audio device
```

With a stereo sound card, I is on the left channel and Q on the right.
A radio with a complex baseband interface (an SDR) provides this
natively.

A channel with this path therefore opens both its audio input and its
audio output in stereo.  Any other modulation on the same channel, which
needs only one audio channel, is sent as the I of a signal whose Q is
zero: its samples go to the left channel, and the right one is silent.

### Audio passband path

This path is for standard sound cards and radio audio jacks:

```
RX: real audio → mix down with NCO at carrier freq → complex baseband → modem
TX: modem → complex baseband → mix up with NCO → real audio
```

The configuration gives the carrier frequency, for example 1700 Hz,
which is the center of the voice passband.  The NCO (numerically
controlled oscillator) is a simple sine/cosine pair.  This is the same
approach as V.26 QPSK over telephone lines.

### Path selection

The block for the modulation in the channel configuration selects the
path:

```kdl
channel "vhf-psk" {
    device "hw:CARD=CODEC,DEV=0"
    sample_rate 48000
    framing "hdlc"
    modulation {
        qpsk {
            symbol_rate 1600
            baseband "carrier" 1700     // or "direct"
        }
    }
}
```

`device` names the sound card as ALSA does, and the card may be given
by its id, as here, or by its number, as in `hw:1,0`.  The kernel
numbers the cards in the order it finds them, so the number of a USB
card can change from one boot to the next, and the id is the better name
for a configuration file.  `timberwolf --list-devices` prints the names
to use.  On OpenBSD `device` is a descriptor of sndio instead, such as
`snd/0` (see [openbsd-sound](openbsd-sound.md)).

A block with no `baseband` node uses the direct path.  `"carrier"` has
no default frequency, and the configuration is rejected if it does not
give one.

### Limits on the settings

timberwolf refuses to start when a PSK block asks for a signal that the
modem cannot make or receive at the channel's sample rate.

The sample rate must be a whole multiple of `symbol_rate`, with 3 to 40
samples to a symbol.  The transmitter makes every symbol the same whole
number of samples long, so at any other ratio it would send at a rate
other than the configured one.  With two samples to a symbol, the
symbol-rate line that the preamble measurement and the timing depend on
falls at or beyond half the sample rate, and three is the fewest that is
tested.  At the other end, the RRC filters have a fixed length, which
covers fewer symbols the longer a symbol is, and 40 samples is the
longest symbol with which a test receives a frame.

`rrc_alpha` must be from 0.1 to 1.  A signal with no excess bandwidth
has no symbol-rate line, which leaves the timing nothing to measure, and
0.1 is the smallest roll-off for which the properties of the filter are
tested ([dsp-properties.md](dsp-properties.md)).

On the audio path, a signal of symbol rate R and roll-off α extends
R(1 + α)/2 to either side of its carrier.  The carrier must be at least
that far above 0 and that far below half the sample rate, because beyond
either of them the signal overlaps its own mirror image.  At 1600
symbols a second and the default roll-off of 0.25 that is 1000 Hz, so a
1700 Hz carrier can be used.  At 16000 symbols a second it is 10000 Hz,
which a voice passband cannot hold, and such a channel uses the direct
path.

## Occupied bandwidth

With RRC pulse shaping at rolloff alpha:

```
BW = symbol_rate × (1 + alpha)
```

At 16 kbaud:
- alpha=0.25: BW = 20.0 kHz (fills the 20 kHz limit exactly)
- alpha=0.20: BW = 19.2 kHz (small margin)
- alpha=0.50: BW = 24.0 kHz (exceeds limit)

The G3RUH modem uses the same RRC filter on real samples.  The PSK modem
applies it to I and Q separately.

## Relation to existing code

- **RRC filter**: `rrc` in `timberwolf/modem/src/filter.rs` computes the
  taps, and the demodulator runs two instances of the filter, one each
  for I and Q.
- **Timing recovery**: both detectors are in `psk::timing`.  Gardner's
  is used for BPSK, QPSK and O-QPSK at 4 or more samples a symbol, and
  the decision-directed Mueller–Muller detector otherwise.
- **Viterbi**: the GPU compute shader for the K=7 convolutional code is
  `timberwolf/gpu/src/viterbi_k7.wgsl`.  `viterbi_scrambler.wgsl` in the
  same directory is for the scrambler's trellis, which is a different
  one.
- **Pipeline DAG**: `timberwolf/modem/src/pipeline.rs` handles AFSK
  fan-out.  PSK has a receiver of its own (`channel::receive::Psk`),
  because its sample type is different.
- **L2 framing**: all the framers (HDLC, FX.25, IL2P, 802.15.4) work
  unchanged, because they consume bits, not samples.
