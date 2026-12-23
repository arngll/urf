# Turbo code

## The code

The encoder sends each data bit as it is, with a parity bit from each of
two identical recursive encoders.  The second encoder reads the data
through an interleaver, a pseudo-random permutation that depends only on
the length of the block.  Each encoder has three memory elements, so
eight states, and its parity is the data multiplied by
(1 + D + D³)/(1 + D² + D³).  These polynomials are 15 and 13 in octal,
read with the newest bit first, and are those of the constituent
encoders in 3GPP TS 25.212.  Nothing else of that standard's turbo code
is used: the interleaver is timberwolf's own, and the encoders are not
returned to zero at the end of a block, so the decoder treats every
final state as equally likely.

## Decoder input boundary

`turbo_decode` receives a systematic stream and two parity streams that
describe the same sequence of bit times, so all three must have the same
length. It returns `Result<Vec<bool>, LengthMismatch>`, so that
malformed input is an error rather than a panic. The error reports the
systematic, first parity and second parity lengths. Shorter and longer
parity streams are both rejected, including a mismatch against an empty
systematic stream, even when the requested iteration count is zero.

The constructor of the private type `Streams` checks the three lengths,
and is the only way to build a value of that type. The iterative
algorithm is its `decode` method, which therefore does not repeat the
checks. `thiserror` supplies the standard error traits.

Three empty streams decode to an empty result. With zero iterations the
result is the hard decisions from the systematic stream.
