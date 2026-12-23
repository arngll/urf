# RS correction boundary

The Reed-Solomon decoder of `twl2`, timberwolf's link-layer crate
(`timberwolf/l2/src/rs.rs`), serves IL2P and FX.25. Both send shortened
codes over GF(2^8) with polynomial 0x11d. IL2P's have first consecutive
root 0, with 2 parity symbols for the header and 16 for payload blocks
of 1 to 239 data symbols, and the zero fill comes before the data.
FX.25's have first root 1 and the 16, 32 and 64 parity symbols of its
eleven tags, and the zero fill lies between data and parity.

A code with 2t parity symbols corrects any t symbol errors. With t+1 the
decoder must report failure or reach another codeword; it can never
reach the codeword that was sent. In a shortened code the fill is part
of the codeword, so the sender could not have sent a candidate that
differs from zero there. `RsCodec::decode` therefore takes the position
of the fill, and its Chien search skips it, which makes such a block
uncorrectable.

## Properties

`timberwolf/l2/tests/rs_boundary.rs` states three theorems over every
IL2P and FX.25 code, 1024 cases each, with errors of random nonzero
value at distinct sent positions:

- t errors decode to the sent codeword, reporting t corrections.
- t+1 errors fail, or reach a different codeword with zero fill. In the
  second case the corrections reported are exactly the symbols changed,
  at most t.
- t+1 errors placed on the support of a minimum-weight codeword (a
  scaled shift of the generator polynomial, weight 2t+1) lie t symbols
  from the sum of the sent codeword and that one. The decoder reaches
  the sum with t corrections when its fill is zero and fails otherwise.

The third property is the one that catches a decoder that ignores the
fill. Random t+1 errors rarely reach another codeword at t=8 or more,
but a minimum-weight codeword that straddles the fill makes the case
certain. `timberwolf/l2/tests/fx25_frames.rs` has the worked example
through `Fx25Decoder`.

## Differential test against rs-test

`tools/rs.sh` compares timberwolf's decoder with rs-test's
(<https://github.com/ninocarrillo/rs-test>, at commit 2a8ba24). It
builds rs-test from the reference tree (`RS_TEST`, never vendored)
behind `tools/rs-reference.c`, a line protocol that decodes one block.
The `rs-differential` binary sends it seeded blocks of each code, at
every error count from zero to the parity count, `RS_RUNS` blocks per
count (1000 by default, seed `RS_SEED`, 0 by default). The two decoders
agree when both fail, or when both correct the same number of symbols to
the same block.

rs-test's decoder accepts at most 16 parity symbols
(`MAX_GENPOLY_ROOTS`), so only the properties cover the FX.25 tags with
32 and 64. rs-test shortens a code by reading the block from its first
sent symbol, which matches where IL2P places its fill. FX.25's blocks
are sent to it whole, with the fill in place, and a correction it makes
in the fill counts as a failure to decode.

With the defaults the two decoders agree on all 88000 blocks. A decoder
that ignores the fill disagrees on 96 of 300 IL2P header blocks at seed
0 and 100 runs.

`tools/daily.sh` runs `rs.sh` once a day.  The script blocks on the
verdict that `tools/rs.jq` computes from the report. `rs.sh --compare`
applies that verdict to a report on stdin, and
`timberwolf/testutil/tests/rs_gate.rs` specifies it.
