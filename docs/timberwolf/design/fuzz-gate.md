# Fuzz gate

Every decoder that takes input from outside the process has a libFuzzer
target that feeds it arbitrary input.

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
has no KISS, and ukza fuzzes AX.25.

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
