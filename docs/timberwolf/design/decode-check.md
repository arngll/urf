# Decode count check

The WA8LMF TNC Test CD exercises 1200-baud AFSK. Tracks 1 and 2 contain
traffic recordings, track 3 repeats a single packet, track 4 contains
mobile traffic, and tracks 5 through 7 are alignment tones. The check
decodes all seven extracted WAV files. The CD has no G3RUH or PSK, so
the synthetic channel check covers those.

The AFSK path definitions live in `twmodem::pipeline`, and the daemon
and the offline decoder use the same ten. The decoder reports each path
separately and their union. Each path owns its NRZI and HDLC state,
including its assembly buffer across audio chunks. The check uses HDLC
with FCS validation and no error correction. It reads channel zero of
16-bit PCM WAV input in 1024-sample chunks and counts unique complete
frames by their bytes, excluding the FCS, so identical repeated
transmissions count once.

`tools/decode.sh` compares these counts with
`tools/decode-baseline.json`. It rejects lower counts, a changed set of
tracks or paths, changed audio SHA-256 hashes, and frames rejected by
the AX.25 parser. A frame absent from `tools/decode-reference.json`
counts as an improvement when its FCS and its AX.25 parse succeed, and
the report lists it under `improvements`. The JSON report contains no
wall-clock measurements. Missing inputs, failed builds and decoding
errors block with exit status 2. The script runs the decoder executable
that cargo reports for the build it just ran, not a fixed path under
`target/`, for the reason given in [coverage-check.md](coverage-check.md).

The reference contains raw frame bytes decoded by the installed stock
Dire Wolf `atest`, with `-h -F 0 -0` and the recorded profile for each
track. It is generated only from the stock A/A+/B/B+ profiles at 1200
baud, with documented decimation 1 or 3, and never with repair of an
invalid FCS. To reproduce the reference JSON, capture each completed log
as `timberwolf-atest0N.txt` (or `timberwolf-atest0N-profile.txt` for
additional profiles), then run `node tools/decode-reference.mjs
LOG_DIRECTORY`. The importer checks dump offsets, declared frame
lengths, decoded-frame counts and completion markers. Audio hashes bind
every reference set to its exact recording. The reference stays
independent of timberwolf, whose additional decodes do not modify it.

`--rebaseline` records the current counts, after the reference checks
and a comparison with any existing baseline. It cannot lower an existing
bound. A change of baseline is a separate commit. `--phase-correction
FACTOR` overrides one decoder parameter for the deliberate-detuning
check; normal runs use the shipped values. `--compare` reads a
baseline/reference/current JSON object from stdin, which exercises the
comparison policy independently of the recordings.

The Rust decoder calls `protocol::ax25::Frame::parse`, from packetd's
`protocol` crate, on every FCS-stripped frame that HDLC emits. In its
JSON each frame is an object with `hex` and `well_formed` fields.
Whether the parse succeeds is the structural criterion, and jq reads
that flag rather than duplicating the AX.25 parser. The parser uses its
default modulo-8 interpretation. Of timberwolf's crates only testutil
depends on `packetd/protocol`; the daemon does not.

Valid extra frames contribute to the baseline like any other unique
frame. A missing or nonboolean classification blocks as an invalid
report. Frames with an invalid FCS never reach this report, because HDLC
rejects them before classification.

In noise a check sometimes passes garbage: a 16-bit FCS collides about
once in 2^16 frames, and an IL2P header-only frame without the trailing
CRC has only the header's two-root RS code. `tools/decode-allowed.json`
(track, hex) and `tools/channel-allowed.json` (case, hex) name each such
frame the two checks have met, with the evidence that it is garbage: its
length, and packetd's AX.25 parser refusing it. Only that frame in that
track or case is exempt from the malformed, absent-from-reference and
unexpected-frame rules. Any other frame still blocks, and so does an
entry whose frame is no longer decoded. The channel check names no IL2P
header-only frame: it counts them per case and bounds their total
instead, as [il2p-wire.md](il2p-wire.md) says.

## Measured-SNR tracks

KK4HEJ's modem-test-snr repository holds recordings of one set of 100
numbered 66-byte UI frames at measured signal-to-noise ratios, at 7200
Hz, with `decode.txt` listing every frame. It has no license, so the
check reads it from the reference tree (`MODEM_TEST_SNR`, by default
`/home/cross/reference/ninocarrillo/modem-test-snr`) and never copies
its audio or frames into this repository. Every `afsk-1200-ax25` track,
0 to 15 dB and the noiseless one, decodes through the same ten AFSK
paths. The reference for each is the frame list parsed from
`decode.txt`, marked `exact`: only frames in that list count toward the
ratchet, and any other frame blocks as a false decode rather than
counting as an improvement. `--rebaseline` adds new tracks, and new
configurations of a track, at zero before comparing, so their first
bounds are recorded like any other. A configuration or track that is
gone still blocks.

The `bpsk-1200-IL2Pc` and `qpsk-3600-IL2Pc` tracks use differential BPSK
and QPSK per the IL2P v0.6 symbol maps, with the IL2P trailing CRC.
These are NinoTNC's modes: BPSK at 1200 symbols a second on 1500 Hz with
RRC roll-off 0.9, and QPSK at 1800 on 1650 Hz with roll-off 0.3. The
decoder's `--modem bpsk1200` and `--modem qpsk3600` mix each down at its
carrier through the audio crate's I/Q adapter and decode it with
`channel::receive::Differential`, as IL2P with the CRC. Each has one
configuration, `differential`. Their references are `decode.txt`'s
frames, exact, as for AFSK.

| BPSK SNR (dB) | -3 | -2 | -1 | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | noiseless |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| frames | 0 | 0 | 4 | 52 | 95 | 99 | 100 | 100 | 100 | 100 | 100 | 100 |

| QPSK SNR (dB) | 2-3 | 4 | 5 | 6 | 7 | 8 | 9-18 | noiseless |
|---|---|---|---|---|---|---|---|---|
| frames | 0 | 2 | 48 | 89 | 98 | 100 | 100 | 100 |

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
