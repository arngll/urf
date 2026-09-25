# Decode count gate

The WA8LMF TNC Test CD exercises 1200-baud AFSK. Tracks 1 and 2
contain traffic recordings, track 3 repeats a single packet, track 4
contains mobile traffic, and tracks 5 through 7 are alignment tones.
All seven extracted WAV files participate in the gate. G3RUH and PSK
belong in the synthetic channel gate because this CD does not exercise them.

The production AFSK path definitions live in the modem pipeline module.
The daemon and offline decoder use the same six definitions. The decoder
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
There is no per-frame approval registry. A missing or nonboolean classification
blocks as an invalid report. Invalid FCS frames never reach this report because
HDLC rejects them before classification.
