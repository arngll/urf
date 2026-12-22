# Turbo decoder input boundary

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
