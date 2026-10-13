# Fuzz gate

Every decoder that takes input from outside the process runs under
libFuzzer, and `tools/fuzz.sh` holds each one to a fixed number of
seeded executions without a crash, hang or out-of-memory, inside a
time budget of its own.

## Targets

The targets live in `fuzz/`, a cargo workspace of its own: cargo-fuzz
builds them with a nightly toolchain and sanitizer flags, so they stay
out of the main workspace. Each takes the fuzzer's bytes the way its
decoder takes its input off the air or off the wire. Bits are the bytes
least significant bit first. Samples are f32 from each four bytes in
little-endian order, NaN and infinities included, because the audio
device hands the daemon f32 samples unchecked.

| Target | Decoder |
|--------|---------|
| `hdlc` | `twl2::hdlc::HdlcDecoder`, hard and soft bits, into the 4096-byte buffer the receiver uses |
| `fx25` | `twl2::fx25::Fx25Decoder` |
| `il2p` | `twl2::il2p::Il2pDecoder`, without and with the trailing CRC |
| `rs` | `twl2::rs::RsCodec::decode` for each FX.25 tag's shortened code, and IL2P's header and payload codes at any block length |
| `ieee802154` | `twl2::ieee802154` byte decoder |
| `chase` | `twl2::chase::chase_correct`, any frame and soft magnitudes |
| `viterbi` | the K=7 Viterbi decoder, block and stream |
| `ldpc` | the bit-flipping decoder for each code on bytes of any length, belief propagation for TC128, TC256 and TC512, and the TC512 stream the PSK receiver runs |
| `turbo` | `turbo_decode` with streams of any length |
| `dsss` | the 802.15.4 chip receiver |
| `afsk` | `twmodem::channel::receive::Afsk` with the production paths, HDLC, FX.25 and IL2P |
| `g3ruh` | `twmodem::channel::receive::G3ruh` with HDLC, FX.25 and IL2P |
| `psk` | `twmodem::channel::receive::Psk` for each mode, symbol rate and code, with every framing |
| `transmit` | a gRPC transmit request's payload: framing, then the modulator |
| `config` | `DaemonConfig::parse` on any UTF-8 text |

The gRPC boundary's own conversions are prost's total `TryFrom<i32>`
for the modulation and framing enums, with a reject arm for unknown
values, so the payload they pass to the transmitter is what `transmit`
fuzzes. KISS and the AX.25 address parser are not in timberwolf: it
has no KISS, and packetd fuzzes AX.25.

The configuration parser is the root package's library target
(`src/lib.rs`, with the channel access types its configuration names),
which the daemon binary uses, so the `config` target reaches it.
`tools/lint.sh` and `tools/verify-build.sh` check `fuzz/` with the same
stable fmt and clippy as the main workspace, naming its files under
`fuzz/`; only running the targets needs nightly.

## Corpus

`fuzz/corpus/<target>/` holds a minimal seed corpus: one valid frame
for each framing, a clean codeword for each Reed-Solomon code, the
start of a clean burst for each modulation, and `example.kdl`. The
testutil binary `fuzz-corpus` writes it, and testutil's `fuzz_corpus`
test holds the corpus checked in to what it writes:

    cargo run -p testutil --bin fuzz-corpus -- fuzz/corpus

The gate runs from a scratch copy, so a run never changes the corpus
checked in.

## The gate

`tools/fuzz.json` gives each target its executions, its time budget in
seconds and its longest input. `tools/fuzz.sh` runs each target once:

    cargo +nightly fuzz run T <scratch corpus> -- -runs=R -seed=1
      -max_len=L -max_total_time=S -timeout=10 -rss_limit_mb=2048
      -malloc_limit_mb=512

The executions are 1e6 for every target fast enough to reach them in
under an hour. Under the sanitizer the demodulators, the slower FEC
decoders, the transmit path and the configuration parser run 20 to
330 inputs a second, so each gets about twenty minutes of runs, 25,000
to 300,000, and a budget near twice what that took when measured. The
whole gate takes about four hours.

A target is clean when libFuzzer exits 0 having done its R runs. The
gate blocks on a crash (a panic is one), a hang (one input over ten
seconds), memory over 2048 MB, one allocation over 512 MB, a run that
ends at its time budget short of R, a target `fuzz/` has that
`tools/fuzz.json` does not name, or a name with no target.
`FUZZ_RUNS` replaces every target's R for a short run, as the
aggregate gate does. It emits JSON; exit 0 is clean, exit 2 blocked.

The report reduction is `tools/fuzz.jq`. `tools/fuzz.sh --compare`
reads the budgets, the targets listed and each run's status and log as
one JSON object on standard input and reports on them without building
or running anything. `tools/fuzz-test.sh` specifies the report that way
over recorded libFuzzer logs, and `tools/verify-build.sh` runs it; the
gate itself runs on its own, as `tools/channel.sh` does, because it
needs nightly and takes hours.

A crash leaves its input in `fuzz/artifacts/<target>/`. It becomes a
regression test in the crate that owns the decoder, failing before the
fix, with a bead.
