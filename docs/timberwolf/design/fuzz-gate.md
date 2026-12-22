# Fuzz gate

Every decoder that receives input from outside the process runs under
libFuzzer. `tools/fuzz.sh` runs each one for a fixed number of seeded
executions, within its own time budget, and requires that none crashes,
hangs or runs out of memory.

## Targets

The targets live in `timberwolf/fuzz/`. It is a cargo workspace of its
own, because cargo-fuzz builds the targets with a nightly toolchain and
sanitizer flags. Each target reads the fuzzer's bytes in the form its
decoder receives off the air or off the wire. Bits are the bytes, least
significant bit first. Samples are f32, each from four bytes in
little-endian order. NaN and infinities are included, because the audio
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

At the gRPC boundary, prost's total `TryFrom<i32>` converts the
modulation and framing enums, with a reject arm for unknown values. What
remains is the payload handed to the transmitter, which `transmit`
fuzzes. timberwolf has no KISS and no AX.25 address parser; packetd
fuzzes AX.25.

The configuration parser is in timberwolf's library target
(`timberwolf/src/lib.rs`, with the channel access types its
configuration names), which the daemon binary also uses, so the `config`
target can reach it. `tools/lint.sh` and `tools/verify-build.sh` check
`timberwolf/fuzz/` with the same stable fmt and clippy as the main
workspace and name its files under that directory. Only running the
targets needs nightly.

## Corpus

`timberwolf/fuzz/corpus/<target>/` holds a minimal seed corpus: one
valid frame for each framing, a clean codeword for each Reed-Solomon
code, the start of a clean burst for each modulation, and `example.kdl`.
The testutil binary `fuzz-corpus` writes it, and testutil's
`fuzz_corpus` test checks that the corpus in the repository is what the
binary writes:

    cargo run -p testutil --bin fuzz-corpus -- timberwolf/fuzz/corpus

`tools/fuzz.sh` runs from a scratch copy, so a run never changes the
corpus checked in.

## The gate

`tools/fuzz.json` gives each target its executions, its time budget in
seconds and its longest input. `tools/fuzz.sh` runs each target once:

    cargo +nightly fuzz run T <scratch corpus> -- -runs=R -seed=1
      -max_len=L -max_total_time=S -timeout=10 -rss_limit_mb=2048
      -malloc_limit_mb=512

Every target fast enough to reach 1e6 executions in under an hour gets
that many. Under the sanitizer the demodulators, the slower FEC
decoders, the transmit path and the configuration parser run 20 to 330
inputs a second, so each gets about twenty minutes of runs, 25,000 to
300,000, and a budget near twice the time that took when measured. The
whole check takes about four hours.

A target is clean when libFuzzer exits 0 having done its R runs. It
blocks on a crash (a panic is one), a hang (one input over ten seconds),
memory over 2048 MB, one allocation over 512 MB, or a run that ends at
its time budget short of R. The check also blocks when
`timberwolf/fuzz/` has a target that `tools/fuzz.json` does not name, or
`tools/fuzz.json` names one that does not exist. `FUZZ_RUNS` replaces
every target's R for a short run, as the aggregate check does. The
script emits JSON and exits 0 when clean, 2 when blocked.

`tools/fuzz.jq` reduces the runs to a report. `tools/fuzz.sh --compare`
reads the budgets, the targets listed and each run's status and log as
one JSON object on standard input, and reports on them without building
or running anything. `tools/fuzz-test.sh` uses it to specify the report
over recorded libFuzzer logs, and `tools/verify-build.sh` runs that
test. The fuzzing itself runs separately, as `tools/channel.sh` does,
because it needs nightly and takes hours.

A crash leaves its input in `timberwolf/fuzz/artifacts/<target>/`. The
input becomes a regression test in the crate that owns the decoder,
failing before the fix, with a bead.
