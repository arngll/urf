# Decode count gate

The WA8LMF TNC Test CD exercises 1200-baud AFSK. Tracks 1 and 2
contain traffic recordings, track 3 repeats a single packet, track 4
contains mobile traffic, and tracks 5 through 7 are alignment tones.
All seven extracted WAV files participate in the gate. G3RUH and PSK
belong in the synthetic channel gate because this CD does not exercise them.

The production AFSK path definitions live in the modem pipeline module.
The daemon and offline decoder use the same ten definitions. The decoder
reports each path separately and their union. Each path owns its NRZI and
HDLC state, including its assembly buffer across audio chunks. The gate
uses HDLC with FCS validation, without error correction. It reads channel
zero of 16-bit PCM WAV input in 1024-sample chunks and counts unique complete
frame bytes, excluding FCS. Identical repeated transmissions count once.

`tools/decode.sh` compares these counts to `tools/decode-baseline.json`.
It rejects lower counts, changed track or path inventories, changed audio
SHA-256 hashes, and frames rejected by the AX.25 parser.
Frames absent from `tools/decode-reference.json` are improvements when
their FCS and AX.25 parse succeed. The report lists them under `improvements`.
The JSON report contains no wall-clock measurements. Missing inputs, failed
builds and decoding errors block the gate with exit status 2.
It runs the decoder executable cargo reports for the build it just ran, not a
fixed path under target/; the coverage gate describes why.

The reference contains raw frame bytes decoded by the installed stock
Dire Wolf `atest`, with `-h -F 0 -0` and the recorded profile for each track.
Reference generation is restricted to stock A/A+/B/B+ profiles at 1200 baud,
with documented decimation 1 or 3. No invalid-FCS repair is permitted. Capture each completed log as
`timberwolf-atest0N.txt` (or `timberwolf-atest0N-profile.txt` for additional profiles), then run `node tools/decode-reference.mjs LOG_DIRECTORY`
to reproduce the reference JSON. The importer checks dump offsets, declared
frame lengths, decoded-frame counts and completion markers. Audio hashes
bind every reference set to its exact recording. The reference remains independent; additional Timberwolf decodes do not modify it.

`--rebaseline` explicitly records current counts after reference checks and
comparison to any existing baseline. It cannot lower an existing bound.
Baseline changes form a separate commit. `--phase-correction FACTOR` overrides
one decoder parameter for the deliberate-detuning check; normal runs use the
shipped values. `--compare` reads a baseline/reference/current JSON object
from stdin to exercise comparison policy independently of the recordings.

The Rust decoder calls `protocol::ax25::Frame::parse` on every FCS-stripped
frame emitted by HDLC. Its JSON represents each frame as an object with
`hex` and `well_formed` fields. A successful parse is the structural
criterion; jq reads that flag without duplicating the AX.25 parser.
The parser uses its default modulo-8 interpretation. The testutil crate
alone depends on the sibling `../../ukza/protocol` checkout; the daemon
does not gain this dependency. Builds of the decode tool require that checkout.

Valid extra frames contribute to the baseline like any other unique frame.
A missing or nonboolean classification blocks as an invalid report. Invalid
FCS frames never reach this report because HDLC rejects them before
classification.

In noise a check sometimes passes garbage: a 16-bit FCS collides about once
in 2^16 frames, and an IL2P header-only frame without the trailing CRC has
only the header's two-root RS code. `tools/decode-allowed.json` (track, hex)
and `tools/channel-allowed.json` (case, hex) name each such frame the gates
have met, with the evidence it is garbage: its length, and packetd's AX.25 parser
refusing it. Only that frame in that track or case is exempt from the
malformed, absent-from-reference and unexpected-frame rules; any other frame
still blocks, and an entry whose frame is no longer decoded blocks too.
The channel gate names no IL2P header-only frame: it counts them per
case and bounds their total instead, as `il2p-wire.md` says.

## Measured-SNR tracks

KK4HEJ's modem-test-snr repository holds recordings of one set of 100
numbered 66-byte UI frames at measured signal-to-noise ratios, at 7200 Hz,
with `decode.txt` listing every frame. It has no license, so the gate reads
it from the reference tree (`MODEM_TEST_SNR`, by default
`/home/cross/reference/ninocarrillo/modem-test-snr`) and never copies its
audio or frames into this repository. Every `afsk-1200-ax25` track, 0 to
15 dB and the noiseless one, decodes through the same ten AFSK paths. The
reference for each is the frame list parsed from `decode.txt`, marked
`exact`: only frames in that list count toward the ratchet, and any other
frame blocks the gate as a false decode rather than counting as an
improvement. `--rebaseline` adds new tracks, and new configurations of a track, at
zero before comparing, so their first bounds are recorded like any
other; a configuration or track that is gone still blocks.

The `bpsk-1200-IL2Pc` and `qpsk-3600-IL2Pc` tracks use differential BPSK
and QPSK per the IL2P v0.6 symbol maps, with the IL2P trailing CRC
(NinoTNC's modes: BPSK at 1200 symbols a second on 1500 Hz, RRC roll-off
0.9; QPSK at 1800 on 1650 Hz, roll-off 0.3). The decoder's `--modem
bpsk1200` and `--modem qpsk3600` mix each down at its carrier through the
audio crate's I/Q adapter and decode it with
`channel::receive::Differential`, IL2P with the CRC, as the one
configuration `differential`; their references are `decode.txt`'s frames,
exact, as for AFSK (timberwolf-z1r.38.1, timberwolf-z1r.38.2).

| BPSK SNR (dB) | -3 | -2 | -1 | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | noiseless |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| frames | 0 | 0 | 4 | 40 | 86 | 95 | 100 | 100 | 100 | 100 | 100 | 100 |

| QPSK SNR (dB) | 2-3 | 4 | 5 | 6 | 7 | 8 | 9-18 | noiseless |
|---|---|---|---|---|---|---|---|---|
| frames | 0 | 2 | 37 | 83 | 98 | 98 | 100 | 100 |

The baseline, unique listed frames of 100 per track:

| SNR (dB) | multi | path-0 | path-1 | path-2 | path-3 | path-4 | path-5 | path-6 | path-7 | path-8 | path-9 |
|----------|-------|--------|--------|--------|--------|--------|--------|--------|--------|--------|--------|
| 00 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| 01 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| 02 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| 03 | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| 04 | 17 | 2 | 7 | 8 | 7 | 9 | 0 | 0 | 0 | 0 | 2 |
| 05 | 62 | 25 | 42 | 41 | 41 | 35 | 1 | 0 | 0 | 0 | 23 |
| 06 | 87 | 64 | 76 | 77 | 76 | 69 | 6 | 0 | 8 | 0 | 65 |
| 07 | 99 | 89 | 98 | 98 | 96 | 95 | 36 | 0 | 42 | 0 | 87 |
| 08 | 100 | 98 | 99 | 99 | 99 | 99 | 69 | 0 | 78 | 0 | 96 |
| 09 | 100 | 100 | 100 | 100 | 100 | 100 | 94 | 1 | 94 | 0 | 97 |
| 10 | 100 | 100 | 100 | 100 | 100 | 100 | 99 | 0 | 99 | 2 | 98 |
| 11 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 4 | 99 | 16 | 99 |
| 12 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 20 | 98 | 42 | 99 |
| 13 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 43 | 98 | 62 | 100 |
| 14 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 67 | 100 | 81 | 100 |
| 15 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 83 | 99 | 92 | 98 |
| noiseless | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 100 |
