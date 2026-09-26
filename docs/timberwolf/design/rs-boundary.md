# RS correction boundary

twl2's Reed-Solomon decoder (`l2/src/rs.rs`) serves IL2P and FX.25. Both
send shortened codes over GF(2^8) with polynomial 0x11d: IL2P with first
consecutive root 0, 2 parity symbols for the header and 16 for payload
blocks of 1 to 239 data symbols, the zero fill leading the data; FX.25
with first root 1 and the 16, 32 and 64 parity symbols of its eleven
tags, the zero fill between data and parity.

A code with 2t parity symbols corrects any t symbol errors. With t+1 the
decoder must report failure or reach another codeword; it can never reach
the codeword that was sent. For a shortened code the fill is part of the
codeword, so a candidate that differs from zero there is not a codeword
the sender could have sent. `RsCodec::decode` takes the fill and its
Chien search skips it, so such a block is uncorrectable. IL2P checked its
leading fill after decoding; FX.25 did not, and accepted a corrected
block with nonzero fill as a success.

## Properties

`l2/tests/rs_boundary.rs` states three theorems over every IL2P and
FX.25 code, 1024 cases each, with errors of random nonzero value at
distinct sent positions:

- t errors decode to the sent codeword, reporting t corrections.
- t+1 errors fail, or reach a different codeword with zero fill,
  reporting as corrections exactly the symbols changed, at most t.
- t+1 errors placed on the support of a minimum-weight codeword (a
  scaled shift of the generator polynomial, weight 2t+1) lie t symbols
  from the sent codeword plus that one. The decoder reaches it with t
  corrections when its fill is zero and fails otherwise.

The third property is how the FX.25 fill defect shows: random t+1 errors
reach another codeword rarely at t=8 or more, but a minimum-weight
codeword that straddles the fill makes the case certain.
`l2/tests/fx25_frames.rs` has the worked example through `Fx25Decoder`.

## Differential test against rs-test

`tools/rs.sh` builds rs-test's decoder
(<https://github.com/ninocarrillo/rs-test>, at commit 2a8ba24) from the
reference tree (`RS_TEST`, never vendored) behind `tools/rs-reference.c`,
a line protocol that decodes one block. The `rs-differential` binary
sends it seeded blocks of each code, at every error count from zero to
the parity count, `RS_RUNS` blocks per count (1000 by default, seed
`RS_SEED`, 0 by default), and compares its answer with timberwolf's:
both fail, or both correct the same number of symbols to the same block.

rs-test's decoder takes at most 16 parity symbols (`MAX_GENPOLY_ROOTS`),
so the FX.25 tags with 32 and 64 are left to the properties. rs-test
shortens a code by reading the block from its first sent symbol, as IL2P
places its fill; FX.25's blocks go to it whole, fill in place, and a
correction it makes in the fill counts as its failure.

With the defaults the two decoders agree on all 88000 blocks. A decoder
that ignores the fill disagrees on 96 of 300 IL2P header blocks at seed 0
and 100 runs.

`tools/verify-build.sh` runs `rs.sh` and blocks on its verdict, which
`tools/rs.jq` computes from the report. `rs.sh --compare` applies that
verdict to a report on stdin; `testutil/tests/rs_gate.rs` specifies it.
