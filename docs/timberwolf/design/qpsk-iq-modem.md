# QPSK / I/Q Modem Design

## Overview

timberwolf's PSK modem handles QPSK and O-QPSK (and potentially
higher-order constellations) over a flat baseband channel.  The modem
works natively in complex (I/Q) baseband.  The audio crate provides two
adapter paths: direct I/Q for baseband-connected radios, and
carrier-modulated real audio for sound card setups.

The same core serves 802.15.4 O-QPSK, and leaves room for future
higher-order modulations (8-PSK, 16-QAM).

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
| PSK-24 | 16 kbaud | QPSK | rate-3/4 | ~24 kbps |
| PSK-32 | 16 kbaud | QPSK | none | 32 kbps |
| PSK-48 | 16 kbaud | 8-PSK | rate-1/2 K=7 | ~24 kbps |
| 802.15.4 | 2 Mchip/s (62.5 ksym) | O-QPSK+DSSS | - | 250 kbps |

The 802.15.4 case is different (DSSS spreading at chip rate, not raw
symbols) but shares the O-QPSK demod core.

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
                              Viterbi decode     direct to L2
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

O-QPSK delays Q by half a symbol relative to I.  Both transmitter and
receiver select `psk::Mode::Qpsk` or `psk::Mode::Oqpsk`, and the daemon
maps its modulation configuration to that mode for both.

The shared transmitter applies the delay to shaped Q samples.  The
receiver delays carrier-corrected I by the same amount before timing
recovery, so that the decision sample contains the I and Q components of
the same symbol.  QPSK uses zero delay.  The delay's state persists
across input chunks and starts with zeros.

At an odd number of samples per symbol, half a symbol falls between
samples, so the delay interpolates linearly: for delay D = k + f, output
at n is (1-f) x[n-k] + f x[n-k-1]. The configured 3-sample symbol
therefore uses a 1.5-sample delay and does not round to one or two
samples.

Tests of the configured transmitter check the exact unchanged I waveform
and the interpolated Q delay at 3, 4 and 30 samples per symbol,
including across chunk boundaries.  Receiver tests independently stagger
a QPSK waveform by 15 samples at 30 samples per symbol and require the
literal AX.25 frame, including when input arrives one sample at a time.
A direct transmitter-to-receiver test also checks waveform equality with
the independent reference and exact decoded bytes.

### DSSS transmit boundary

For IEEE 802.15.4 framing, the transmitter expands every encoded byte
into 64 chips with the modem's DSSS codec before O-QPSK modulation.
This includes the preamble, SFD, length, payload and FCS.  Each byte
sends its low nibble first, and each nibble selects a 32-chip sequence.
Other framings are not spread, and send their own bit serialization and
preambles.

The transmit test captures the actual request through in-memory audio
and compares every sample with modulation of literal chip words.  It
checks spreading and ordering under the current framing codec.  It does
not certify IEEE over-air interoperability.

### DSSS receive acquisition

The modem's DSSS receiver retains a sliding 32-chip window.  During
acquisition, each of the 32 possible chip phases tracks preamble zero
nibbles followed by delimiter nibbles 7 and A.  After acquiring the
delimiter, the receiver emits a start event and combines successive
low/high nibbles into bytes at the acquired phase.  It does not restart
acquisition inside an active frame.

It acquires the delimiter only after four preamble zero nibbles, half
the eight that the SHR sends.  If two were enough, a demodulator
hypothesis at the wrong rotation, whose chips despread to other nibbles,
could read 0, 0, 7, A in a frame's data, take a bogus length and hold
through the next keying's preamble.  On seed 11 of the channel check's
DSSS phase case at 18 dB, rotation 0 started in this way inside keying 1
on a length of 121 bytes and missed keying 3, which the other hypotheses
also lost.  Over seeds 1-200 of the 27 DSSS cases, four zeros decode 22
frames more than two.  Six decode 38 fewer, because at 0 dB the
preamble's nibbles are not all zero.  Restarting on any delimiter found
inside a frame decodes 151 fewer, because the frames' data restart them.

DSSS's preamble repeats every spread symbol, which is 32 chips or 16
O-QPSK symbols, and not every octet's 4.  The O-QPSK preamble
measurement described below therefore never fires on it at its usual
period, and the loops would acquire each keying alone.  A receiver whose
only framing is IEEE 802.15.4 instead builds its demodulators with
`Quadrants::spread`, whose measurement folds over 16 symbols and is
searched as O-QPSK's flags are.  With this and the four zeros, over
seeds 1-200 the DSSS cases decode 1575 frames more than with neither,
and no case fewer.

The receiver converts demapper LLRs by negation, because the demapper
uses positive for zero while the despreader uses positive for one.
Confidence magnitude is preserved.  A start event initializes byte
framing.  The receiver's frame buffer persists across bytes and audio
chunks.  A completed frame or a framing/FCS error resets chip
acquisition for the next frame.

Tests assert exact frame bytes through the actual receive path at all 32
initial chip offsets and all three sample phases at 16 ksymbols/s,
including chunks containing one I/Q sample.  Modem tests separately
check literal byte events, reset at a different chip phase, no output
for silence or a preamble without its delimiter, and no start for a
delimiter after fewer than four preamble symbols.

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
(`channel::receive::Psk`) gives each bit and its reliability to IL2P's
decoder, which with the trailing CRC flips the least reliable bits of a
damaged header or CRC (Soft decisions in [il2p-wire.md](il2p-wire.md)).
The K=7 and LDPC decoders' output bits carry no reliability and reach
IL2P as hard decisions.  The gain was measured with the channel cases'
IL2P given the trailing CRC, over seeds 1-200: QPSK 1600 28769 -> 29986
frames, O-QPSK 1600 27600 -> 28305, QPSK 16000 20331 -> 20365, O-QPSK
16000 20166 -> 20229, with no case fewer and no wrong frame.  An hour of
Gaussian noise decodes no frame in BPSK, QPSK or O-QPSK at 1600 or 16000
symbols a second.

### Carrier recovery

PSK requires coherent detection, so the receiver must track the carrier
phase.  For audio-passband use, the carrier is at ~1700 Hz.  For direct
baseband, the carrier is nominally at DC but may have residual offset.

The receiver uses a **Costas loop** (decision-directed PLL), the
standard approach for PSK.  It estimates the phase error from the
constellation decisions and feeds it to a loop filter that tracks the
carrier.  This works for QPSK and 8-PSK.

For QPSK, the phase error estimator is:
```
e = Im(received * conj(decided))
```

The oscillator advances at the input sample rate.  Constellation
decisions update its phase and frequency only when timing recovery emits
a symbol, because the pulse-shape transitions between symbols are not
constellation points.  The frequency correction divides the symbol-rate
integral update by samples per symbol, so that the oscillator frequency
remains in radians per sample.

The loop's proportional and integral gains are set from its bandwidth at
a damping of 1/√2.  They assume a detector whose mean error for a
carrier error θ is θ itself, as QPSK's is on a unit constellation.
O-QPSK's is smaller.  The receiver removes the carrier before it delays
I by half a symbol, so θ mixes into each rail the other rail half a
symbol off its instant, and the mean error is sin
θ·(E[I′·s_I] + E[Q′·s_Q])/√2, where I′ and Q′ are the rails half a
symbol off and s_I, s_Q the decisions.  Half a symbol off, a rail
carries the adjacent symbol at the raised cosine's value there,
p(T/2) = (2/π)·cos(πα/2)/(1 − α²), which is 0.627 at the roll-off of
0.25.  Measured open loop at 5-20 degrees on random data, against
QPSK's, it is 0.686 at 1600 symbols a second, whose 65 taps span about
two symbols, and 0.60 at 16000.  On 0x1b, whose Q rail is zero between
its instants, it is 0.43 and 0.35.  An uncorrected O-QPSK loop therefore
runs with 0.63 of its proportional gain and a damping of 0.56.
`Mode::carrier_detector_gain` gives each mode's detector gain, p(T/2)
for O-QPSK and 1 for BPSK and QPSK, and `CostasLoop` divides its gains
by it.

With that correction, O-QPSK's loop at 0.04 is as wide as its bandwidth
says, which is wider than the uncorrected loop, and over seeds 1-32 of
the O-QPSK cases it lost 1488 frames, most at −6 dB.  The preamble
measurement described below sets the loop's frequency and phase, so the
loop has little to acquire and a narrower one tracks better.  Over seeds
1-40 of the 486 O-QPSK cases, against the uncorrected loop at 0.04,
0.025 gains 585 frames; this is the proportional gain that the
uncorrected loop ran at, damped as designed. 0.02 gains 1048, 0.015
gains 1323, and 0.01 gains 1372, but with uncoded IL2P at 16000 symbols
a second 58 frames worse at 6 dB.  Holding the uncorrected loop at 0.04
from each preamble measurement to the preamble's end and tracking at
0.02 corrected gained 533, at 1600 symbols a second alone.

Over seeds 1-200, 0.015 gains 6758 frames but uncoded IL2P at 16000
loses 32 at 6 dB (20 in one case). 0.02 gains 5409 and no family loses:
at 1600 symbols a second uncoded IL2P +421, LDPC IL2P +240, K=7 IL2P
+453, uncoded FX.25 +703, K=7 FX.25 +822, at 16000 LDPC FX.25 +414, and
no case more than 3 frames worse.  O-QPSK's carrier loop therefore runs
at 0.02 (`Mode::carrier_bandwidth`).  At 0.015 every 1600 family gains
over 0.02, but at 16000 uncoded IL2P loses 67 frames at 6 dB and the
clean K=7 HDLC phase case 2, so both rates run at 0.02.

QPSK's loop, which is measured over the preamble as O-QPSK's is, runs at
0.02 too.  Over seeds 1-40 of the 486 QPSK cases, against 0.04 and
retuning beyond 0.04 rad a symbol, 0.03 gains 1085 frames, 0.02 gains
1801 and 0.015 gains 1880, but 0.015 loses a frame on the clean cases
and more than 0.02 at 6 dB. 0.02 retuning beyond the frequency it pulls
in within 8 symbols gains 1687.  Over seeds 1-200 that last choice gains
8557 frames: at 16000 symbols a second K=7 FX.25 +2683, K=7 HDLC +2046,
K=7 IL2P +2293, nearly all at 0 dB, and at 1600 uncoded FX.25 +478 and
uncoded IL2P +321, and +1402 at −6 dB.  LDPC HDLC at 1600 loses 35, the
one family that loses. 6 dB loses 77 frames at 1600 and gains 65 at
16000, and no case loses more than 31 (K=7 HDLC at 16000 with the phase
at 6 dB).  Wrong frames are 22 against 23.  On KK4HEJ's QPSK 3600 tracks
0.02 decodes 1437 frames against 0.04's 1431, and no track fewer. 0.015
decodes 1443, and 0.03 decodes 1432 with the 5 dB track 2 fewer.  BPSK's
loop runs at 0.04, because on KK4HEJ's BPSK 1200 tracks, where it
decodes 850 frames, every narrower loop decodes fewer (0.03 848, 0.02
847, 0.015 841) and some track fewer.

Some preambles do not give the carrier's phase from the lines described
below: HDLC's flags and K=7's 0xdd fill under O-QPSK.  If the
measurement gave such a preamble the frequency alone, the loop would
have to pull in each keying's phase itself.  A keying whose carrier lay
near 45 degrees from the loop's phase would start the loop at the
detector's saddle, where the noise decides which lock it leaves for and
how soon.  On the channel check's seeds the corrected loop left some
keyings later than the uncorrected one had: every-phase seed 17 of
uncoded HDLC at 18 dB with every impairment lost its last frame, and
seed 10 of K=7 FX.25 at 6 dB its fifth.  Holding a wider loop from each
preamble measurement to the preamble's end recovers those frames but
costs more than it recovers, nearly all at −6 dB.  Against 0.02
throughout, over seeds 1-40, 0.03 after every measurement loses 272
frames, and after a measurement that gives the frequency alone 0.03
loses 269 and 0.04 loses 708.  The loop is therefore not held, and the
preamble gives the phase by a search instead.

The Costas loop has a 4-fold phase ambiguity for QPSK (any 90° rotation
of the constellation is valid). This is resolved by a known preamble
or by differential encoding.

### Preamble acquisition

The Costas and timing loops acquire a burst together, and on HDLC's
flags they can settle into a false lock.  The constellation is then 45°
off and one symbol in four is sampled early, and each loop's error
averages zero over the flags' four-symbol pattern.  Through Tx, RRC,
Costas and the decision-directed timing loop at 1600 symbols a second, a
clean burst on carrier from carrier phase 45° never locked within the
128-symbol preamble from start samples 10-29 of 30, nor from 60° from
10-20. 25 Hz off it failed from 6 to 23 start samples at every phase,
and 40 Hz off from nearly all.  Gardner's detector, and timing taken
ahead of the Costas loop, fell into the same lock.

A wider Costas loop does not solve this, and neither does a two-speed
one, wide until it locks and narrow after.  Each pulled in the 25 Hz
offset, over which the loop at its own width took up to 150 symbols, but
each let noise in: at 0.05 and 0.06 the channel check lost 168 and 202
cases.

`psk::preamble` therefore measures the burst over its preamble with no
loop, and the demodulator sets the loops to the measurement:

- **Frequency.**  HDLC's flags and IL2P's fill octets repeat every four
  QPSK symbols, so the received signal r(n) repeats every P = 4 symbols
  except for the carrier's turn, and the sum of r(n)·conj(r(n − P)) over
  a 16-symbol window has phase ωP, unambiguous within 200 Hz at 1600
  symbols a second.  The sum's magnitude against the sum of the
  products' magnitudes is near 1 only over such a stretch.  Once it has
  stayed above 0.9 for a whole window the burst is measured, and it is
  not measured again until the ratio falls below 0.5.

  The K=7 code turns each data bit into a symbol, so its flags repeat
  every eight symbols, and a measurement over four never fires on them.
  Under it P is therefore 8 symbols, the length of a coded octet
  (`Code::qpsk_symbols_per_octet`), unambiguous within 100 Hz at 1600
  symbols a second, and the receiver tells the demodulator its code.
  The coded 0xdd fill repeats every four symbols, and so every eight as
  well.  Uncoded and LDPC-coded patterns use P = 4.  With P = 8 for
  every code, over seeds 1-200, uncoded FX.25 lost 17 frames on O-QPSK
  1600 (all at −6 dB) and 16 on QPSK 1600, and the channel check counted
  three wrongly decoded uncoded IL2P frames at −6 dB.
- **Timing.**  This is Oerder and Meyr's estimator: the phase of
  |r(n)|²'s line at the symbol rate is the decision instants', whatever
  the carrier.  On a four-symbol pattern that line is the product of the
  pattern's two equal components at half the symbol rate, so the pattern
  does not bias it.  One repeated point, as 0x55 octets give on QPSK,
  has no such line, and a line under 0.01 of the window's energy (the
  flags give 0.034) gives no timing.

  Oerder and Meyr's estimator is classically sampled at four samples a
  symbol.  At the RRC's roll-off of 0.25, however, |r(n)|² occupies
  ±1.25/T, so at 16000 symbols a second (three samples a symbol) its
  line at 1/T takes in no alias, and over clean flags and 0x1b fill the
  measurement gives the instants within 10⁻³ samples and the phase
  within 0.003 rad.  At that rate the measured phase and instant are
  taken only together, when the Costas loop's phase is off by more than
  π/8 (the false lock, above).  Otherwise the frequency alone is taken.
  Taking the instant whenever the timing loop was off cost QPSK 16000 28
  frames over the channel check at 20 seeds (8994 -> 8966), most of them
  FX.25 and LDPC frames at 6 dB whose stretches of flags were measured
  again inside the frame.  Taking the phase alone, or the phase within
  π/8 when only the frequency was off, cost LDPC FX.25 at 6 dB one
  frame.
- **Phase.**  The window's decision samples are raised to the fourth
  power and turned by the measured frequency to the present sample.
  Their sum's phase is four times the carrier's plus π, which gives the
  carrier's within QPSK's 90° ambiguity.  It is taken when their
  magnitudes agree to 0.5.

The demodulator sets the loops only when one is further from the
measurement than tracking puts it.  The limits are the frequency that
the Costas loop pulls in within 8 symbols, a phase of π/8 (half the
false lock's 45°), and an instant an eighth of a symbol off.  It turns
the Costas loop to the nearest of the measured phase's four rotations
and moves the timing loop to the nearest measured instant.  A loop
already locked therefore keeps its rotation and its count of symbols
when a stretch of flags inside a frame (FX.25's fill, an LDPC codeword's
systematic half) is measured again.  The nearest instant can lie up to
half a symbol behind the sample that the loop takes next.  The loop then
decides that symbol on its latest sample and the following symbols on
the measured instants.  Interpolating toward the instant would
extrapolate the line through the last two samples up to 14 samples back,
which at 30 samples a symbol decided (0.30, -6.34) on a unit
constellation and moved Gardner's period 2.3 samples.  The channel check
and the decode counts are the same with either at 20 seeds.

The frequency threshold is the loop's own.  By Gardner's pull-in time,
T_P = Δω²/(2ζω_n³), a second-order loop pulls in Δω = √(2ζω_n³·T_P)
within T_P symbols.  With 2ζω_n = K_d·k_p and ω_n² = K_d·k_i, from the
loop's gains and its detector's gain, Δω = K_d·√(k_p·k_i·T_P)
(`CostasLoop::pull_in_within`).  A single threshold of 0.04 rad a symbol
for every loop would be 10 Hz at 1600 symbols a second, which the loop
at 0.04 pulls in within the preamble but the loop at 0.02 does not.  On
HDLC's flags at 1600 symbols a second, from every 15 degrees of phase
and every start sample, not retuned, the loop locked by symbol 128 up to
23 Hz at 0.04 (25 Hz failed) and 7.5 Hz at 0.02 (8 Hz failed under the
decision-directed timing loop), which are 12.6 and 10.1 symbols of
pull-in time.

The threshold must be lower than that, because the preamble is measured
after the loop has pulled part of the offset in, and less of the
preamble is left to pull in the rest.  When the loop was retuned only
beyond 10 symbols' pull-in, 7.4 Hz at 0.02, a burst 10 Hz off was
measured with the loop at 2.8 Hz, 7.2 Hz off, was not retuned, and was
not locked by symbol 128.  From 3 to 14 Hz under both timing loops, QPSK
and O-QPSK lock at every offset retuning beyond 4 to 8 symbols' pull-in
and not at 9 and 10 Hz beyond 10 symbols'. The demodulator retunes
beyond 8 symbols' pull-in: 0.072 rad a symbol (18.3 Hz at 1600) at 0.04
and 0.026 (6.7 Hz) at 0.02.  A lower threshold retunes more often on a
measurement that noise has moved, and costs frames.  Over seeds 1-40 of
the 513 O-QPSK cases, against 0.04 rad a symbol, 2.5 symbols (3.7 Hz at
0.02) gives −243 frames, 4 symbols −186, 6 −123, 8 −84, 10 −55, nearly
all at −6 and 0 dB at 1600 symbols a second and 6 dB at 16000.  Over
seeds 1-200, 8 symbols costs O-QPSK 386 of 476445 frames, no case more
than 22 (LDPC HDLC at 0 dB with every impairment), and BPSK's and QPSK's
decode tracks are unchanged.  A loop of no bandwidth pulls in nothing
and so would be retuned by every measurement, so the open-loop
measurement of the detector's gain disables retuning.

O-QPSK's carrier and timing are measured together.  The receiver delays
I by half a symbol so that the timing loop takes I and Q of one symbol
at one instant.  A quarter turn of the carrier with half a symbol of
timing pairs each Q rail with the next symbol's I rail instead, which is
a lock as good (the quadrant hypotheses re-pair it).  The locks lie on
the lattice (τ, θ), (τ + T/2, θ + 90°), and halfway between two of them,
a quarter symbol and 45° off, is a saddle.  There Gardner's detector has
no gain.  A carrier error θ mixes into each rail the other rail, whose
pulses lie half a symbol off, and Gardner's mean error half a symbol off
is the negation of its own, so the detector's mean error is cos 2θ times
its S-curve.  Measured 6 samples of 30 early on 0x1b octets its
magnitude is 0.194, 0.134, 0.063 and 0.003 at 0°, 22.5°, 35° and 45°,
and reversed beyond.  Random data gives the same proportions.

Under the stagger |r(n)|² has no line at the symbol rate, but r(n)²
does: E[r²] = e^{2jθ}(E[I²] − E[Q²]), and I² and Q² peak half a symbol
apart.  With τ the I rail's instant, the line at +1/T therefore has
phase 2θ − 2πτ/T and the line at −1/T has phase 2θ + 2πτ/T.  Over the
window, with its squared samples turned back by the measured frequency,
their ratio gives τ within half a symbol and then one of them θ within
180°.  This is one of the two pairings, each a lock.  The demodulator
takes the pairing whose phase is nearer the Costas loop's, moves the
timing loop to that pairing's instant (the Q rail's, which the delayed I
rail meets), and sets the loops as for QPSK.

A pattern whose rails' product has a line at the symbol rate pulls the
two lines' magnitudes apart.  Under O-QPSK HDLC's flags give one 0.06 to
0.08 of the window's energy and the other under 0.007, the K=7 code's
0xdd one 0.047 to 0.066 and the other 0.006 or less, and IL2P's 0x1b
both 0.094 clean and above 0.057 at −6 dB.  The measurement takes
O-QPSK's timing only when both lines exceed 0.04 of the window's energy.
At QPSK's 0.01, stretches of LDPC-coded HDLC frames that repeated for a
window, the smaller line at most 0.02, set the loops wrong, and LDPC
HDLC fell from 1374 frames to 1240 over the channel check, six cases
below their bounds.  Flags, coded or not, and K=7's 0xdd therefore give
O-QPSK's lines no timing at any SNR.

Where the lines do not time the window, the measurement searches the
repeating pattern itself for its pairing.  The window repeats every P
symbols (4, or 8 under K=7), so with the measured frequency removed it
folds into one period whose noise is averaged over its 16/P periods.
The period is band-limited and periodic, so its DFT interpolates it
exactly between samples, which linear interpolation does not at 16000
symbols a second's 3 samples a symbol.  For 32 Q-rail instants a symbol
and 64 carrier phases over 180 degrees, the search takes each symbol's I
rail half a symbol before its Q rail, both turned by the phase, and
measures how evenly they open, (Σ|I| + Σ|Q|)² / (2P·Σ(I² + Q²)), which
is 1 when every rail sample has one magnitude.  The most open instant
and phase are a pairing, and the other lies half a symbol and 90 degrees
off.  The demodulator takes the one nearer the Costas loop, as for the
lines.  Over clean flags, K=7 flags and 0xdd at 1600 and 16000 symbols a
second, on carrier and 10, 25 and −40 Hz off, from phases including ±45
degrees, and from several start samples, the search gives the carrier
within 2 degrees and the instant within a thirty-second of a symbol,
which are the grid's steps.  On 0xdd at 16000 symbols a second and 6 dB
it gives the carrier within 10 degrees.

The search's result is taken only when its opening exceeds 0.9 (clean
flags open 0.93 at 1600 symbols a second, whose 65 taps span two
symbols, and 0.998 at 16000) and exceeds the least open instant's by
0.03.  The second condition is needed because stretches of one repeated
point inside LDPC frames open equally at every instant (by under 0.01)
and would set the timing anywhere.  Without it, over seeds 1-40 LDPC
HDLC at 1600 symbols a second lost 1863 frames.  A searched preamble is
measured once, and only its stretch's first window is searched.  IL2P's
0x1b is timed by its lines and measured again each window, so a later
window may already hold the start of the frame.  On every-phase seed 7
of uncoded IL2P at 6 dB with every impairment such a window at the
preamble's end, its lines under the threshold, searched to a phase 41
degrees and an instant half a symbol from the locked loops, 5 Hz off,
and its frame was lost.  Such a window is given the frequency alone.

The search's turns depend only on the samples a symbol and the period.
They are the DFT's, each bin's to each of the 32 instants' rail ages,
and the 64 phases'. Each demodulator that can search computes them once,
when it is built, and a search only multiplies and adds, in the order
that the direct sums take, and so gives the same bits.  Under K=7 at
1600 symbols a second, O-QPSK's 240-sample period, the tables hold
181,056 complex values, 1.4 MB, for each of a receiver's four quadrants.
Computing the turns at each search cuts that receiver's real-time margin
from 63 to 42.

Timed by Gardner's detector, which has no gain at the saddle, O-QPSK's
loops are also set to the measurement when their carrier and timing
together are on the way to a saddle.  This is when the carrier's
distance from the measured phase over 45 degrees and the instant's
distance over a quarter symbol add to more than 0.75, though each lies
within its own bound.  On seed 2 of the channel check's O-QPSK 1600
uncoded IL2P case at 0 dB 25 Hz off, the first burst is measured with
the Costas loop 20 degrees and the timing 3.15 samples of 30 off (0.86
of the way), each inside its bound.  Left alone, the loops walked to the
saddle, crossed to the other pairing inside the header, and lost the
frame.  With the rule it decodes.  Over seeds 1-200 the O-QPSK 1600 IL2P
cases recover 18296 -> 18303 frames uncoded and 17438 -> 17439 with
LDPC, the largest fall one frame (uncoded, noise only at -6 dB).  At 0.6
they gain as much with four cases a frame worse, and at 0.9 three
frames.  At 16000 symbols a second, timed by decisions, the same rule
lost three frames at 6 dB, so it applies to Gardner's loop alone.

Under O-QPSK the preamble is measured again each window it repeats for,
while the measurement gives the carrier's phase from the lines, and each
measurement is taken by the rules above.  The reason is that the
decision-directed Costas detector is weakest on 0x1b octets.  A carrier
error mixes into each rail the other rail's value half a symbol off, and
the Q rail, which changes sign every symbol, is zero there.  Measured
open loop at 10 degrees, the O-QPSK detector's mean error is 0.33 of
QPSK's on the preamble and 0.58 on random data.  On seed 19 of the
O-QPSK 1600 uncoded IL2P case at 0 dB 25 Hz off, the third burst was
measured and taken 36 symbols into its preamble.  Over the preamble's
last 40 symbols the loop's frequency fell from 25 to 21 Hz and its phase
walked 35 degrees, and it slipped 180 degrees in the sync word and
header.  Measured again near the preamble's end, the loops are turned
and retuned before the sync word, and the frame decodes.  Over seeds
1-200 that case loses 1 frame where it lost 17.  The O-QPSK IL2P cases
at 1600 symbols a second decode 27518 -> 27756 frames uncoded, 26474 ->
26482 with LDPC and 31926 with K=7 as before, and at 16000 20164 ->
20238, 19285 -> 19308 and 20431 as before.  The largest fall is 4 frames
(LDPC at -6 dB, noise alone and combined).  HDLC's flags, whose lines
give O-QPSK no timing, are measured once: retuned each window, K=7 HDLC
lost a frame at 0 dB over seeds 1-20.

O-QPSK's lines are measured at three samples a symbol as well.  At the
RRC's roll-off of 0.25 r(n)² occupies ±1.25/T, so sampled at 3/T neither
line at ±1/T takes in an alias, and over a clean 0x1b preamble at 16000
symbols a second the measurement gives the carrier within 10⁻³ rad and
the Q rail's instant within 10⁻³ samples.  With the frequency alone the
Costas loop could settle on 0x1b in a stable false lock near ±35°, where
the alternating rail is weaker at its instant than the other rail's
value, one decision in four wrong.  Noiseless, from carrier phases every
15° and every start sample, uncoded IL2P bursts then failed to lock
within the preamble from 45° and 60° on carrier, 45° at +25 Hz and 75°
at −40 Hz.  With the measurement they lock from all.

At three samples a symbol the clean lines are larger, 0x1b's both 0.135
and the flags' 0.127 and 0.0007, and stretches of LDPC-coded FX.25
frames that repeat for a window reach 0.051 at 6 dB.  Taken above 0.04
they set the loops wrong, and over seeds 1-200 LDPC FX.25 lost 8 frames.
At that rate O-QPSK's timing is therefore taken above 0.06, which 0x1b's
lines fall under only at 6 dB and below (23 of 640 preambles at 6 dB
over 40 seeds).  Over the channel check at 20 seeds O-QPSK 16000
recovers 8988 frames with the measurement as without it, uncoded IL2P
1031 -> 1034 (at 6 dB with every impairment 76 -> 79) and LDPC IL2P 960
-> 957.  Over seeds 1-200 it recovers 90047 -> 90056, uncoded IL2P 10282
-> 10292 and LDPC IL2P 9661 -> 9660.

QPSK at 16000 symbols a second needs the phase and instant as well as
the frequency.  With the frequency alone, the channel check's phase
condition, which turns each keying by its own carrier phase
([modem-composition.md](modem-composition.md)), lost frames on the clean
channel: over seeds 1-20 K=7 HDLC decoded 77 of 80 and uncoded IL2P 79.
Each lost frame opened a keying whose carrier was 30-50° from the loop's
phase.  Seeds 12 and 14 started the first keying at 35.8° and 35.5°, and
seed 2 at 34.7°. There, through the K=7 flags, the Costas loop's phase
cycled between −0.10 and −0.25 rad against a carrier of 0.61 (45° off)
and the decision instants alternated 0.87 and 0.05 samples from the
symbols', with decisions of ±1.16 on one rail and ±0.4 on the other,
until data drew the loops out some 70 symbols into the frame.  Seed 5's
third uncoded IL2P keying turned the carrier 30° from the second's and
started a third of a symbol later.  Noiseless, K=7 HDLC failed to lock
within its preamble from 35° and 45° and uncoded IL2P from 30-50°, at
some of the three start samples.  When the phase and instants are
measured and taken out of the false lock, every coding locks from every
phase every 5° and every start sample, and over seeds 1-20 QPSK 16000's
phase cases recover 2799 frames against 2789, every clean control 80 of
80. No case without the phase condition changes (8994).

With the measurement the burst locks within the preamble from every
carrier phase and start sample at 0, ±10, ±25 and ±40 Hz.  Over the
channel check's PSK cases at 20 seeds it recovers 42919 frames where the
loops alone recovered 42480: QPSK 1600 +211, O-QPSK 1600 +217, O-QPSK
16000 +11, QPSK 16000 unchanged. 60 cases are better and 10 worse, each
by one or two frames at 12 dB or below.

### Symbol timing recovery

Below 4 samples a symbol, the receiver times symbols with a
Mueller–Muller detector after carrier correction and O-QPSK component
alignment.  With component-wise sign decisions `d(y)`, the timing error
is:

```
e = Re(conj(d(previous)) * current - conj(d(current)) * previous)
```

A positive error lengthens the next decision interval, and a negative
error shortens it.  The controller linearly interpolates each decision
sample.  Its PI gains convert symbol units to samples using samples per
symbol.

The integrator estimates period correction and is bounded to a quarter
of the nominal period in either direction. The proportional correction
applies to the next interval. The first symbol establishes history.

Gardner's detector, `e = Re((current - previous) * conj(midpoint))`, in
`psk::timing`, times BPSK, QPSK and O-QPSK at 4 or more samples a symbol
(QPSK and O-QPSK at 1600 symbols a second at 48 kHz, and NinoTNC's BPSK
1200 and QPSK 3600 at 7200 Hz), at a loop bandwidth of 0.01.  The
builder chooses the detector by rate unless told one.  On KK4HEJ's BPSK
tracks Gardner's decodes 756 listed frames where the decision-directed
loop, whose sign decisions on BPSK's empty Q rail are noise, decodes
612.  On the QPSK tracks, at 4 samples a symbol, it decodes 1338 against
      1314.

On a burst that starts a third of a symbol off, the four-symbol pattern
of HDLC's flags would hold Gardner's loop at a false equilibrium through
the whole preamble.  It therefore takes the decision instant measured
over the preamble, as the decision-directed loop does, and acquires from
every carrier phase and start sample on carrier and ±25 and ±40 Hz off.
With it the channel check's QPSK 1600 cases recover 13187 frames at 20
seeds where the decision-directed loop, with the preamble measurement,
recovers 12452: 59 cases better, 8 worse (by at most 4 frames, all at 0
dB or below), no violations.  Without the measurement, over the channel
check's QPSK 1600 cases it recovers 22059 frames at 20 seeds where the
decision-directed loop recovers 21148, and 21847 with its own bandwidth
narrowed to 0.01, so the detector gains and not only the narrower loop.

Gardner's loop needs a bandwidth of its own because at 0.03 it swings
the period by some 0.7 samples a symbol, and it slipped a symbol at IL2P
frame onset when the preamble was 0x55 octets, one repeated QPSK point
with no timing in them.  It is not used at 16000 symbols a second,
because at 3 samples a symbol its midpoint is interpolated between
samples a third of a symbol apart.  There (at 0.03) QPSK recovered 8609
frames against the decision-directed loop's 8907, and O-QPSK lost clean
IL2P controls (LDPC 80 to 0).

O-QPSK at 1600 symbols a second can be timed by Gardner's detector only
because its preamble's carrier and timing are measured (Preamble
acquisition, above).  With the frequency alone measured, O-QPSK 1600
IL2P lost a clean-control frame and 33 cases fell below their bounds
over a 0x55 preamble.  With the timing-bearing fill (IL2P's preamble on
coherent QPSK and O-QPSK, below) uncoded IL2P fell 1370 -> 1347 frames,
six cases below their bounds, at 0 dB 25 Hz off 59 of a bound of 74.
From carrier phases near 45° the loops sat at the saddle through the
preamble.  At 0 dB 25 Hz off, seed 2, the timing stayed a quarter symbol
off and the carrier 30-37° off from the frequency's measurement to the
sync word, and on a clean burst the demodulator timed by Gardner was not
decoding right by the end of IL2P's preamble from most start samples at
most carrier phases.  The decision-directed loop, three times as wide,
left the saddle within the frame's first symbols.  With the staggered
measurement the burst timed by Gardner decodes right by the end of the
preamble from every carrier phase and start sample on carrier and 25 Hz
either side, and over the channel check at 20 seeds O-QPSK 1600 recovers
12794 frames against the decision-directed loop's 12156 (12163 with the
measurement, before the bound on the decision fraction):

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
largest losses were K=7 HDLC 25 Hz off, at 0 dB 60 -> 43 frames (bound
14), as with Gardner alone.  In this comparison the measurement ran over
four symbols only.  K=7-coded flags repeat every eight, so that preamble
was not measured, the Costas loop started the first keying at 0 Hz, and
the first frame was lost at every SNR 25 Hz off (58 of 80 at 18 dB timed
by Gardner, 60 by decisions).  Measured over eight symbols (Preamble
acquisition), the K=7 code's preamble tunes the carrier loop within it.
Over the channel check at 20 seeds K=7 HDLC on O-QPSK 1600 goes 1391 ->
1641 and K=7 FX.25 1462 -> 1647, every case 25 Hz off either side from 0
to 18 dB decoding 80 of 80.  On QPSK 1600 K=7 HDLC goes 1650 -> 1672 and
K=7 FX.25 1655 -> 1671.  The total goes 52154 -> 52629, no case below
its bound, the largest fall one frame (K=7 FX.25 at −6 dB on carrier).

O-QPSK and QPSK at 16000 symbols a second use the decision-directed
loop.  A Gardner detector does not acquire the configured coded-flag
preamble at that rate.  On the fixed waveform, its mean timing error had
multiple zero crossings within a symbol interval, and the live loop
drifted through the header although no frequency or clock offset was
imposed.  The decision-directed detector avoids this by using the
constellation information available after carrier correction.

[The MathWorks symbol synchronizer
reference](https://www.mathworks.com/help/comm/ref/comm.symbolsynchronizer-system-object.html)
defines this detector and describes its narrowband suitability and
carrier recovery requirement.  Tests check literal detector errors, the
exact HDLC address header after coded flags, and complete frames.

The exact-frame tests exercise clean QPSK, a 0.3-radian phase offset
with frequency offsets of -0.0002, 0 and +0.0002 radians per sample, all
30 initial sample phases at 1600 symbols/s and 48000 samples/s, and
single-sample input chunks.  Both recovery loops remain enabled.  Each
case must recover the literal AX.25 frame through the HDLC FCS check.

### LDPC TC512 framing

A PSK channel's coding is an explicit choice of uncoded, Viterbi K=7, or
LDPC TC512.  The daemon maps configuration to the same modem coding
choice for TX and RX.  LDPC uses the Labrador codec with 256 information
bits and 512 codeword bits.

Timberwolf's local LDPC stream places the 64-bit marker
`034776C7272895B0` before each codeword.  Marker, data and parity bytes
are sent MSB first.  Each transmit call partitions its L2 bit stream
into 256-bit blocks and zero-pads its final partial block.  A
64-zero-bit tail provides additional channel symbols for pulse-shaping
delay without starting a new codeword.  Consecutive transmissions
therefore reacquire their own leading markers.  Empty input emits
nothing.  L2 framing determines the payload boundaries after decoding.

The receiver hunts for a complete marker, then collects exactly 512
bits.  It does not interpret marker patterns inside a codeword.  The
bit-flipping decoder gets at most 100 iterations.  A converged codeword
emits its 256 information bits, and a failed codeword emits none.  Both
outcomes return to marker acquisition.  Acquisition and partial-block
storage persist across audio chunks.

The rolling 64-bit marker history also advances during codeword
collection and survives its completion.  This matters after a symbol
slip, when a codeword can consume the opening bits of the next marker.
Because those bits are preserved, the exact complete marker is
recognized as its remaining bits arrive.  A marker inside a codeword
never restarts collection, since the receiver only accepts markers while
searching.

The byte-oriented LDPC decoder checks the exact codeword length for the
selected code before calling Labrador.  Empty, truncated and oversized
inputs return None, as do codewords for which decoding does not
converge.  Malformed input is therefore a decoding failure and not an
assertion failure.  This applies to every supported TC and TM code.

This is a local stream format using the TC512 code and the LDPC start
sequence from [CCSDS 231.0-B-4](https://ccsds.org/Pubs/231x0b4e1.pdf).
It does not establish CCSDS link interoperability.  The exact codeword
test uses the 0-through-31 data and fixed parity fixture published in
Labrador LDPC 1.2.1's encoder tests.  Receiver tests assert literal HDLC
frame bytes across blocks and single-IQ-sample chunks for QPSK and
O-QPSK.  The longer-chunk tests cover 1600 and 16000 symbols/s.

### Transmission boundaries

PSK modulation accepts streaming bit slices.  It retains the RRC filter
and O-QPSK stagger state between calls, and its output length is always
the number of symbols times samples per symbol.  Ending a packet is a
separate operation.

At a packet boundary, `Tx::finish` emits the pending zero-input filter
response before the daemon completes audio output and releases PTT.  It
processes `tap_count - 1 + ceil(stagger_samples)` input samples, enough
to empty both the pulse-shaping filter and Q delay.  It emits nothing
before the first symbol, or after a completed drain until new symbols
arrive.  The drain introduces no protocol bits, extra flags or
receiver-only padding.

Without the drain, a packet would stop after the last symbol's input
samples, which truncates the physical pulse response.  A later
transmission could expose the pending samples, so that only the final
frame disappeared in a clean run.  A literal 65-tap impulse response
checks the complete waveform and repeated bursts.  Configured
finite-packet tests check QPSK/O-QPSK with uncoded and Viterbi
HDLC/FX.25/IL2P, plus O-QPSK DSSS, using default lead and tail settings
with no subsequent transmission.

### Quadrant ambiguity

A QPSK Costas loop can lock at any of four quarter-turn phases.  The
receiver therefore evaluates the four fixed IQ rotations with
independent demodulator and FEC/framing state.  All hypotheses use the
same default recovery settings.

Rotating the input does not cover O-QPSK's quarter turn.  A quarter turn
exchanges the rails, and the receiver delays the I rail by half a
symbol, so after a quarter turn the loops lock with each symbol's Q rail
paired with the next symbol's I rail.  The demodulator's symbols are
then `(-Q[k-1], I[k])`, a quarter turn in every rotated hypothesis
alike.  Uncoded, that stream is the sent bits one bit late with every I
bit inverted.  Under the K=7 code it pairs no two bits of one code
symbol.  O-QPSK therefore adds, for each rotation, a hypothesis that
re-pairs the rails one rail back, `(I[k-1], Q[k-1])` from the previous
symbol's Q rail and this symbol's negated I rail, which makes eight
hypotheses in all.  Which pairing the loops end a preamble in is not
fixed (see IL2P's preamble under the K=7 code, below).

Coherent BPSK (`psk::Mode::Bpsk`) has two rotations, half turns, so two
demodulators.  Its symbols carry one bit, so under the K=7 code the
receiver cannot tell which of two successive bits begins a code symbol's
pair.  Each rotation therefore feeds two Viterbi decoders, the second
paired one bit later (`Code::decoders`).

A hypothesis only delivers frames after the protocol checks, including
FCS, and a K=7 path only while its decoder agrees with the symbols.  The
second condition is needed because the wrong hypotheses decode every
keying too.  On seed 4 of QPSK 16000's K=7 HDLC phase case on a clean
channel, the last keying reached hypothesis 0 turned 270 degrees (its
decisions are the sent symbols under that turn, 445 of 447).  A quarter
turn of a K=7 stream is no codeword, but the Viterbi decoder decodes it
all the same, to a pseudo-random stream in which the HDLC decoder found
flags and a 38-byte span whose FCS checked, a 1 in 65536 chance a span.
Which stream comes out depends on the decoder's survivor state as the
keying begins (fed from 200 symbols before it the frame appears, from
its first symbol it does not), so any change to the loops draws such
frames elsewhere.  Without the condition, over seeds 1-200 of the 999
O-QPSK, QPSK and DSSS cases the receiver decodes five such frames with
the uncorrected loops, two of them from K=7 paths, and over their K=7
cases the corrected loops decode three.

The decoder measures how well its best path fits the symbols as it goes.
The best path metric's gain at each step against the step's total |LLR|
is the decided path's agreement with the symbols, weighted by their
confidence, 1 for a codeword stream on a clean channel.  A stream that
is no codeword cannot be fitted.  Over random K=7 data with Gaussian
noise and 256-step windows, a quarter-turned stream scores 0.75-0.79 at
Es/N0 10 dB and 0.82-0.86 at 0 dB, where noise flattens every path, and
the codeword stream 0.96 and above at 4 dB and 0.85-0.90 at 0 dB.  A
codeword stream with one coded bit in eight contradicted, which the
decoder still decodes, scores 0.75.

Each K=7 decoder keeps that agreement over a window decaying in 256
steps and says with each bit whether its path agrees, above 0.85.  A
path refuses a frame its deframer completes while it does not.  The
turned keying above scored 0.83 where the genuine frames scored 0.96 and
above.  The uncoded and LDPC paths always agree.  Over seeds 1-200 of
the K=7 cases of O-QPSK and QPSK at 1600 and 16000 symbols a second the
agreement refuses all three wrong K=7 frames and no genuine one.  Over
all 999 cases the corrected loops and this rule together decode 32213
frames more than without them, and one wrong frame where there were
three such.  That one is from an uncoded path (seed 179 of QPSK 16000's
uncoded HDLC drift case at 6 dB: 0xba 0x03 0x1f, 32 bytes of 0x8b, 0x75,
a turned keying's repeating fill).  Resetting the survivor state at a
keying's start would only change which turned keyings decode to frames.

Noise fits the decoder's path as well.  Over 400000 steps of symbols
drawn at random the agreement is 0.851 in the median and 0.875 at most,
whatever their scale.  Half of a stretch with no keying on it therefore
agrees above 0.85, and a frame its deframer completes there passes if
its FCS checks by chance.  Seed 58 of QPSK 16000's K=7 HDLC drift case
at -6 dB decoded such a frame, 14 bytes opened by a lone flag, its path
agreeing 0.858 and a quarter turn of it 0.872.  No bound on the
agreement alone refuses it.  Over seeds 1-200 a genuine frame that two
flags opened decoded at 0.858 too, and refusing a frame whose hypothesis
fits worse than another hypothesis at its last bit lost 3837 genuine
frames.

Each K=7 decoder therefore says with each bit how its path fits the
symbols (`coding::Fit`): no better than a quarter turn of a codeword, at
0.85 or below; as noise does, up to 0.875; or as a codeword does.  A
path refuses every frame it completes while it fits no better than a
quarter turn, and an HDLC frame that a lone flag opened while it fits as
noise does.  The flags tell the two apart because a keying puts two
flags or more before each of its frames, and noise makes a lone flag at
one bit position in 256 and two in a row at one in 65536.

An uncoded path has no code to measure its fit with, and a quarter turn
maps the QPSK constellation onto itself.  The four demodulators are one
loop fed rotated input, so their carrier, timing and decision statistics
are the same and their decisions are rotations of each other (seed 179's
are, bit for bit).  Only the bits tell the rotations apart, and of the
bits only the framing's are known.  In seed 179 the second keying's
flags reached quadrant 3 turned to the repeating octet 0x8b, which holds
no flag.  A flag that the bits between the two keyings made there opened
a span, the turned flags kept it open, and a flag that the turned frame
made by chance closed it 36 bytes later, its FCS checking.  Quadrant 0
heard the keying's flags, 31 in a row, and its frame within that span.

Of HDLC frames on different paths that overlap, one at most is the
keying's, and the number of flags in a row that opened each says which.
A keying puts 32 flags before its first frame and two between its
frames.  A turned keying's fill makes none, and turned data makes one by
chance, at one bit position in 256, and two in a row at one in 65536.
The HDLC decoder counts the flags in a row that opened the span it
receives and the bits it has heard since (`hdlc::Opening`), each uncoded
path counts the bits it has deframed, and the receiver takes an uncoded
frame opened by two flags or more as it is heard.

A frame opened by a lone flag it holds while another path receives a
span opened by more flags, if all of those flags were heard after the
frame opened and before it closed, as the keying's flags open its
frame's span inside seed 179's.  It refuses the frame if another path's
frame that overlaps it and was opened by more flags passes its FCS, and
otherwise takes it.  Holding is what refuses seed 179's, because that
frame closed before the keying's own did.

A span opened before the frame is not waited on.  At -6 dB a keying's
garbled flags left its last frame opened by a lone flag, and two such
frames waited past the end of their recordings on spans of turned bits
that two chance flags had opened before them and that no flag closed.
Nor is a run of flags that began before the frame opened.  That is the
frame's own keying heard on another path a few bits off, and over seeds
1-200 four genuine K=7 frames, the last of their recordings, waited past
the end on such runs, 30 and 33 flags, that ended 1 to 3 bits after
their own.

The receiver refuses on a frame, not on flags.  A frame's payload turned
can hold any number of flags (a run of ASCII zeros, 0x30, is a run of
flags turned half a turn), so refusing a frame across which another
quadrant hears flags would lose such frames.  Only the other quadrant's
frame checking shows its keying.  For the same reason a frame opened by
two flags or more is not held.  A path still in the previous keying's
tail when a turned keying follows with no gap is in a span opened by
five flags across which another quadrant hears that keying's flags.  So
is a path in a keying's second frame whose payload another quadrant
hears as flags.  Only the other quadrant's frame checking tells them
apart, and holding for it would hold the second frame for as long as
that quadrant's span lasts.

The LDPC paths are left to their code.  Their decided bits are not in
step across paths (an LDPC path decides a block at once), and arbitrated
by their bit counts they lost 5350 genuine LDPC HDLC frames over seeds
1-200.  What still passes on an uncoded path is a frame opened by a lone
flag across a keying whose own frame fails its FCS, and a frame opened
by the previous keying's flags across a turned keying that follows with
no gap.  Each needs its span's FCS to check by chance.

A K=7 path's decided bits are in step across the hypotheses
(`coding::Decoder::in_step`), as an uncoded path's are, because each
decodes a bit a code symbol through the same traceback.  The code cannot
see a half turn.  Every generator of the K=7 code has odd weight, so the
complement of a codeword is a codeword, of the complemented bits.  The
hypothesis half a turn from a keying's therefore decodes its bits
complemented and agrees with its symbols as well as the keying's own
does.  A run of flags complemented holds no flag.  In seed 119 of QPSK
16000's K=7 HDLC phase case at 0 dB quadrant 3 was in a span that its
first keying's tail had opened, five flags, when the second keying
arrived half a turn from the first.  The turned preamble, 0xc0 repeated
at the span's alignment, held no flag, a flag that the turned frame made
by chance closed the span 39 bytes later, and its FCS checked, while
quadrant 1 heard the second keying's 28 flags and its frame within that
span.

K=7 paths therefore join the arbitration.  The receiver holds every
frame a K=7 path takes, not only one that a lone flag opened, while
another K=7 path receives a span that more flags opened within it, and
refuses it if such a frame passes its FCS.  An uncoded frame that two
flags or more opened is not held, since a quadrant that hears the
payload of a keying's second frame as flags would hold it for as long as
that span lasts.  A K=7 frame can be.  A K=7 path's quarter turns decode
to bits as random as noise's, which hold two flags in a row at one bit
position in 65536, and its half turn makes a run of flags only where the
keying's own bits hold a run of their complement, 0x81 repeated.
Another K=7 path therefore seldom hears more flags within a frame of a
keying it is not hearing.

The arbitration of uncoded paths was measured over seeds 1-200 of the
999 O-QPSK, QPSK and DSSS cases, as sent and with each keying's phase
turned (`channel --every-phase`).  The receiver decodes every case's
sent frames as it does without it, 935356 and 933388, and refuses the
one wrong frame that came from an uncoded path: every-phase seed 80 of
O-QPSK 16000's uncoded HDLC drift case at 18 dB, 19 bytes holding a
turned fill, 0x4d 0x4d 0x4d.  The other wrong HDLC frames came from K=7
paths (seed 58 of QPSK 16000's K=7 HDLC drift case at -6 dB, seed 119 of
its phase case at 0 dB, and every-phase seed 119 of its noise and phase
cases at 0 dB).  With the noise level and the K=7 arbitration as well,
the receiver decodes, over the same seeds and cases, every one of the
same frames in every case, 935356 and 933388, and no wrong HDLC frame.
Its 93 wrong frames are wrong IL2P frames, which these rules do not
affect.  The present loops do not produce seed 179's frame, so its
recorded keyings are a unit test.

The daemon suppresses duplicate valid payloads through its frame
emitter.  Rejected hypotheses still contribute per-path failure
observations, like AFSK diversity paths.  This requires four PSK
demodulators per configured PSK receive path, and for O-QPSK eight FEC
and framing paths.  The real-time check (`tools/bench.sh`) measures the
cost.

Exact configured tests cover QPSK and O-QPSK at 1600 and 16000
symbols/s, all four rotations, and 1024-float and single-IQ-sample input
chunks.  They require one exact payload and reject a frame with a
corrupted FCS.  A clean BPSK, QPSK and O-QPSK channel at 1600 symbols/s
decodes every frame of every coding and framing, a clean O-QPSK Viterbi
IL2P channel at 1600 and 16000 symbols/s every frame from each start
sample through a symbol, and a clean uncoded and LDPC-coded QPSK and
O-QPSK IL2P channel at 1600 symbols/s every frame from each of the 30
start samples.  The coherent modes use no differential encoding.  IL2P
v0.6's differential maps are a modulation of their own, below.

### IL2P's preamble under the K=7 code

The preamble and tail octet is chosen by framing and modulation
(`framing::preamble(framing, modulation, ..)`).  IL2P under the K=7 code
idles with 0xdd, because the usual 0x55 does not time O-QPSK there.  The
code turns 0x55 octets into symbols alternating between `(1,1)` and
`(0,0)`, and O-QPSK's stagger makes that the tone `exp(j*pi*t/T)`, which
fixes only the carrier phase less `pi*tau/T` of the timing.  The loops
slid along that line through the preamble and settled on either pairing
as the sync word arrived, garbling it on every hypothesis.  No receiver
can tell phase from timing in a tone, so the coded preamble must carry
timing. 0xdd codes to the four-symbol pattern `(0,0),(0,0),(1,1),(0,0)`,
with both rails equal, which is not a tone under the stagger and repeats
within the preamble measurement's four symbols.  Every period-of-four
octet codes to rails that are equal, so none gives Oerder and Meyr's
estimator a line under O-QPSK.  What 0xdd gives the decision-directed
loops is one lock instead of a line of them.

0xdd suits only the K=7 code.  With it uncoded and LDPC IL2P lost frames
at both rates (O-QPSK 16000 uncoded IL2P's clean control decoded 60 of
80).  Over the channel check at 20 seeds, 0xdd in place of 0x55 gains
the Viterbi IL2P cases 586 frames (O-QPSK 1600 +180 in 20 cases, none
worse; O-QPSK 16000 +377, one case 1 frame worse; QPSK 1600 +19; QPSK
16000 +10), every Viterbi IL2P noise/18 case decodes 80 of 80, and the
clean O-QPSK Viterbi IL2P channel decodes every frame from every start
sample at 1600 and 16000 symbols a second.

Under the K=7 code the only octets whose symbols alternate are 0x55 and
0xaa, both rails together, the tone under O-QPSK's stagger.  A
period-of-four octet, which the preamble measurement needs, codes to
equal rails.  Measured against 0xdd over the channel check at 20 seeds,
0x55 cost QPSK 1600 19 frames and O-QPSK 16000 376. 0x33, 0x66 and 0x99
cost O-QPSK 1600 17 to 23, and 0x11, 0x33 and 0x99 left QPSK within 2.
The K=7 code therefore uses 0xdd on every coherent mode.

### IL2P's preamble on coherent QPSK and O-QPSK

Uncoded and LDPC-coded IL2P on coherent QPSK and O-QPSK idles with 0x1b
and not 0x55.  IL2P's 0x55 octets are the QPSK point `01` repeated.
Neither rail changes, so neither timing detector nor the preamble
measurement takes an instant from them, and a frame would begin wherever
the timing loop had run to.  Started near half a symbol off, Gardner's
loop stayed there through the sync word, its decisions near zero on a
rail: a clean QPSK channel at 1600 symbols a second lost the first frame
uncoded from start samples 6-12 of 30, and with LDPC from 9.  IL2P v0.6
recommends a preamble that reverses the carrier for PSK, as its
differential maps' zeros do (below), and coherent PSK is timberwolf's
own wire format, so the fill is free to change. 0x1b is the symbols `00,
01, 10, 11`: the Q rail reverses every symbol and the I rail every
second symbol, repeating every four.  Under LDPC the preamble's 32
octets are one block, sent as the marker, the fill as the codeword's
systematic half, and its parity.  BPSK keeps 0x55, which on BPSK
reverses the carrier every symbol.

The fill must time both detectors at both rates. 0x33, the symbols `00,
11` alternating, reverses both rails every symbol, which suits Gardner's
detector.  But Mueller and Muller's detector, which times 16000 symbols
a second, has no error on a sequence that alternates every symbol, and
under O-QPSK's stagger two rails alternating together are again a tone.
The fills were measured over the channel check at 20 seeds against 0x55,
with Mueller and Muller's detector timing O-QPSK at both rates. 0x33
gained QPSK 1600 85 frames uncoded and 44 with LDPC but cost QPSK 16000
13 and 56, six cases below their bounds, and lost O-QPSK LDPC frames on
the clean channel from some start samples at both rates.  Of the octets
with one rail alternating and the other repeating every four symbols,
0x27, 0xb1, 0x4e, 0x72 and 0x8d put one, three, six, six and six of
O-QPSK 1600's uncoded IL2P cases, off frequency or combined, below their
bounds.  On QPSK 0x1b, 0x27, 0x6c, 0x72 and 0xe4 gained alike.  With
0x1b no case falls below its bound and no frame is wrongly decoded:

| Profile | IL2P uncoded | IL2P LDPC | All cases |
|---|---|---|---|
| QPSK 1600 | 1369 -> 1440 | 1325 -> 1360 | 13206 -> 13312 |
| QPSK 16000 | 1021 -> 1038 | 909 -> 963 | 8923 -> 8994 |
| O-QPSK 1600 | 1360 -> 1370 | 1333 -> 1344 | 12135 -> 12156 |
| O-QPSK 16000 | 1031 -> 1031 | 938 -> 960 | 8966 -> 8988 |

Two cases fell, both within their bounds: uncoded O-QPSK 1600 IL2P at 0
dB off frequency, 80 -> 77, and uncoded O-QPSK 16000 IL2P at 6 dB with
every impairment, 78 -> 76.  The second falls into the Costas loop's
false lock on 0x1b at three samples a symbol.  With O-QPSK's carrier and
timing measured there (Preamble acquisition) it decodes 79.

Timed by Gardner's detector with the frequency alone measured, O-QPSK
1600 with 0x1b recovered 12674 frames against the decision-directed
loop's 12156 (K=7 IL2P 1449 -> 1613, K=7 FX.25 1252 -> 1462, uncoded
FX.25 1386 -> 1459), but uncoded IL2P fell 1370 -> 1347, six cases below
their bounds (at 0 dB off frequency 59 of a bound of 74).  With 0x27,
ten fell.  With O-QPSK's carrier and timing measured over 0x1b (Preamble
acquisition) Gardner times O-QPSK 1600, and uncoded IL2P recovers 1424.

### IL2P v0.6 differential PSK (NinoTNC)

IL2P v0.6 defines PSK symbol maps that carry data in the change of
carrier phase from one symbol to the next.  For BPSK a 1 bit is no
change and a 0 bit half a turn.  For QPSK each dibit, its first bit the
more significant, turns the carrier 11 = 0, 10 = +90, 01 = +270 and
00 = +180 degrees.  The recommended preamble is 0 bits, the carrier
reversed every symbol.  NinoTNC's BPSK mode sends them at 1200 symbols a
second on a 1500 Hz carrier with RRC roll-off 0.9, and its QPSK mode at
1800 symbols a second on 1650 Hz with roll-off 0.3, as KK4HEJ's
modem-test-snr tracks record them at 7200 samples a second.  The QPSK
map's points are timberwolf's Gray constellation, 45 degrees and each
quarter turn on: 00, 10, 11, 01.

`channel::Modulation::Differential { map, symbol_rate, rrc_alpha }` is
that modulation.  `psk::differential::Encoder` turns data bits into the
constellation symbols that carry their changes, and the coherent PSK
transmitter (`psk::tx::Tx` in the map's mode) shapes them.
`framing::preamble` idles IL2P on it with zero octets.
`channel::receive::Differential` runs the coherent demodulator in the
map's mode (RRC, the preamble measurement, Costas, timing), and
`psk::differential::Decoder` recovers the bits from the change between
successive decisions.  One path therefore decodes whichever rotation the
carrier loop locks at, and no rotation hypotheses are needed.  The
preamble measurement takes the carrier's phase from the decision samples
raised to the constellation's order (squared for BPSK), within its
ambiguity.

The decoder also says how far each bit can be trusted.  The reliability
is the smallest magnitude among the rails of the two decision samples,
the previous symbol's and this one's, whose change of sign alone would
flip the bit.  For BPSK that is the weaker of the two symbols.  For QPSK
a rail's sign change turns the symbol a quarter turn, which flips one
bit of the dibit.  The receiver gives each bit and its reliability to
IL2P's decoder, which with the trailing CRC flips the least reliable
bits of a damaged header or CRC (Soft decisions in
[il2p-wire.md](il2p-wire.md)).

The receiver runs two such paths over the same samples, each with its
own demodulator, decoder and IL2P state, and reports the frames of both.
The daemon suppresses the duplicates, as for AFSK's paths.  They differ
in the timing loop's bandwidth: Gardner's 0.01 and 0.03.  At 0.01 the
loop pulls in over some 100 symbols, longer than a keying's preamble,
and below about 5 dB the preamble measurement does not fire, so a keying
that starts a fraction of a symbol off the last loses its first frame.
On the 4 dB BPSK track frame 25, which opens the third keying after 861
bits of noise, came out with 122 bit errors.  The 0.03 path acquires
within the preamble but alone loses frames that the narrow loop keeps
(QPSK 6 dB 65 -> 64, 9 dB 99 -> 98).  Together they decode 2243 listed
frames on the modem-test-snr IL2P+CRC tracks against 2210, losing none,
at about 1.7 times the receive time (62 s of the 4 dB BPSK track in
0.068 s against 0.039 s).  Without tx delay, BPSK keyings a fraction of
a symbol apart lost a frame at three of 18 start samples, and QPSK with
5 ms lost one at three of 12.  With both paths none is lost.  The
builder's `ted_bw` sets either detector's bandwidth, each otherwise at
its own default (Gardner 0.01, decision-directed 0.01 for its detector's
gain).

The decision-directed loop's gains, like the Costas loop's, assume a
detector whose mean error is the timing offset itself, in symbols.
Measured open loop on random data, Mueller and Muller's is 2.5 times the
offset at 16000 symbols a second, QPSK and O-QPSK alike, and 2.08 at
1600. For the raised cosine it is 2√2·cos(πα)/(1 − 4α²), 2.67 at the
      roll-off of 0.25, from the pulse's slope a symbol off its peak.
      An uncorrected loop therefore runs some 2.5 times wider than its
      bandwidth says.  On seed 15 of O-QPSK 16000's K=7 IL2P case at 6
      dB, with every keying turned by its own phase, the fourth keying
      is measured and its carrier right before its frame, but at 0.03
      the uncorrected timing loop slips a symbol inside the frame (51
      decisions in 150 samples) and the frame is lost.  At 0.02 and
      below it does not slip.  Over seeds 1-40 of the O-QPSK cases at
      16000 symbols a second, against 0.03, the uncorrected loop gains
      705 frames at 0.02, 1279 at 0.015 and 2108 at 0.01, most of them
      K=7 at 0 dB, and at 0.01 no case is worse.

`Mode::timing_detector_gain` states the detector's gain, two rails at
2·cos(πα)/(1 − 4α²) each for QPSK and O-QPSK (2√2 times it with their
points at ±1/√2), one rail for BPSK, and `Recovery` divides its gains by
it, as the Costas loop does its own.  Uncorrected, the loop is not only
wider but overdamped, its damping 1/√2 times √2.67.  Corrected, it is
the loop that its bandwidth and damping say, so its bandwidth was chosen
separately.  Over seeds 1-40 of the cases at 16000 symbols a second,
against the uncorrected loop, O-QPSK at 0.03 gains 1324 frames, 0.02
2160, 0.015 2611, 0.01 2986, and 0.007 and 0.005 some 200 more with K=7
HDLC at 0 dB up to 12 worse.  DSSS at 0.01 gains 314.

QPSK at 0.01 gained 2174 but lost 14 to 30 frames in K=7 HDLC's phase
cases at 12 and 18 dB at every corrected bandwidth from 0.04 down, and
at 0.06 and 0.08, near the gain the uncorrected loop had, it lost 423
and 2055 with its integrator 2.5 times stronger.  Those keyings start on
K=7-coded flags, whose |r|² line at three samples a symbol is 0.0044 of
the window's energy, under the 0.01 that times the symbols.  The
preamble gave no timing, and the loop sat in the flags' false lock, 45
degrees and a quarter symbol off, which the uncorrected loop had left.
QPSK below four samples a symbol therefore searches its preamble as
O-QPSK does when the line gives no instant, with the rails sampled at
one instant.  At 1600 symbols a second, where the line times the flags,
the search gains nothing and cost LDPC FX.25 13 frames over the same
seeds, so it is not used there.  With the search, QPSK 16000 at 0.01
gains 2270 frames, no case more than 3 worse.  Every mode's
decision-directed loop runs at 0.01.  The decode tracks decode the same
number of frames as with the uncorrected loop.

The receiver has no AGC, so the Costas and Gardner errors scale with the
input level.  On the BPSK tracks a level 6 dB lower or higher than
recorded decodes 754 and 762 listed frames against 756, 12 dB lower 711
and 12 dB higher 739.

### Viterbi decoder (optional FEC)

The code is a rate-1/2, constraint length K=7 convolutional code
(64-state trellis).  It is the same code as Voyager's, and is widely
used in amateur satellite work.

- Generator polynomials: G1=0x79, G2=0x5B (octal 171, 133)
- 64 states, which is trivial on CPU and also fits the GPU shader
- Soft-input Viterbi using the demapper's confidence values
- Puncturing for rate-3/4: delete every other parity bit

The Viterbi sits between the demapper and L2. If FEC is disabled,
the demapper's hard decisions go directly to L2.

Live reception retains the 64 path metrics and a 35-row survivor ring
across input chunks.  Each received LLR pair advances the trellis and
normalizes metrics against the best state.  The first 35 pairs produce
no output.  After that, each pair produces one bit from a traceback
starting at the current best state.  Empty chunks leave all decoder
state unchanged.  Memory use is independent of burst length.

A complete-block decoder is also available, for callers that know block
boundaries.  Live audio chunks are not codeword boundaries and never
reset the streaming decoder. [Continuous Viterbi
decoding](https://www.mathworks.com/help/comm/ref/vitdec.html) requires
this state persistence and has an explicit traceback delay.

Literal wire-vector tests require identical delayed bits for chunks of
1, 7, 31 and 128 symbols, including empty calls between chunks.
Configured QPSK and O-QPSK tests require exact FCS-validated frames at
1600 and 16000 symbols/s, including single-IQ-sample chunks at the
higher rate.

## Audio crate: two paths

The audio crate's `IqAdapter` converts between the I/Q modem and the
physical audio interface.

### Direct baseband path

This path is for radios with direct modulator/discriminator access, or
SDR:

```
RX: audio device → I/Q samples → modem
TX: modem → I/Q samples → audio device
```

If the sound card is stereo, I maps to the left channel and Q to the
right.  If the radio provides a complex baseband interface (SDR), this
is native.

### Audio passband path

This path is for standard sound cards and radio audio jacks:

```
RX: real audio → mix down with NCO at carrier freq → complex baseband → modem
TX: modem → complex baseband → mix up with NCO → real audio
```

The carrier frequency is configurable (default ~1700 Hz for center of
voice passband).  The NCO (numerically controlled oscillator) is a
simple sine/cosine pair.  This is the same approach as V.26 QPSK over
telephone lines.

### Path selection

The modulation's block in the channel configuration specifies which
path:

```kdl
channel "vhf-psk" {
    device "hw:1,0"
    sample-rate 48000
    framing "hdlc"
    modulation {
        qpsk {
            symbol-rate 16000
            baseband "direct"     // or "carrier" 1700
        }
    }
}
```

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

## Implementation plan

1. **IqSample type and complex RRC filter** — extend existing RRC to
   operate on complex samples (apply independently to I and Q).

2. **QPSK constellation mapper/demapper** — quadrant map, soft output.

3. **Costas loop carrier recovery** — decision-directed PLL for phase
   tracking.

4. **Symbol timing recovery** — Mueller–Muller TED on corrected complex
   samples.

5. **Viterbi decoder** — K=7 rate-1/2, 64-state trellis, soft input.
   The existing GPU shader structure applies directly.

6. **Audio carrier mixer** — NCO-based up/down conversion for the
   audio passband path.

7. **O-QPSK mode** — Q offset parameter in the timing recovery.

8. **802.15.4 variant** — DSSS spreading/despreading on top of O-QPSK.

## Relation to existing code

- **RRC filter**: `rrc` in `timberwolf/modem/src/filter.rs` computes the
  taps, and the demodulator runs two instances of the filter (I and Q
  independently).
- **Timing recovery**: Gardner's detector for BPSK, QPSK and O-QPSK at 4
  or more samples a symbol, and the decision-directed Mueller–Muller
  detector otherwise, both in `psk::timing`.
- **Viterbi**: the GPU compute shader for the K=7 convolutional code is
  `timberwolf/gpu/src/viterbi_k7.wgsl`.  `viterbi_scrambler.wgsl` in the
  same directory is for a different trellis (the scrambler, not the
  convolutional code).
- **Pipeline DAG**: `timberwolf/modem/src/pipeline.rs` handles AFSK
  fan-out.  PSK has a receiver of its own (`channel::receive::Psk`),
  because its sample type is different.
- **L2 framing**: all the framers (HDLC, FX.25, IL2P, 802.15.4) work
  unchanged, because they consume bits, not samples.

## Open questions

- **Differential encoding**: QPSK has a 4-fold phase ambiguity. DQPSK
  (differential QPSK) resolves this by encoding data in phase changes
  rather than absolute phase. Adds ~2 dB SNR penalty. Alternative:
  use a known sync word (like IL2P) for initial phase resolution.

- **Preamble design**: the carrier PLL and symbol timing need a known
  sequence to lock. A standard QPSK preamble is alternating symbols
  (e.g., +1+j, -1-j, +1+j, ...) which gives both carrier and timing
  transitions. Length depends on loop bandwidth.

- **Interoperability**: there's no standard amateur QPSK mode at
  16 kbaud. This would be a timberwolf-specific mode. Interop is only
  with other timberwolf instances (or anything implementing the same
  spec). This is fine for a private network.

- **SDR integration**: if the radio is an SDR, the audio crate's
  carrier mixer is redundant — the SDR provides I/Q natively. Support
  both paths.
