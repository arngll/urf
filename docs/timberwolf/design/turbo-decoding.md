# Turbo decoder input boundary

The systematic and two parity streams describe the same sequence of bit times.
Previously turbo_decode asserted that their lengths matched. A malformed input
could therefore panic before decoding.

The public function now returns Result<Vec<bool>, LengthMismatch>. An error
reports the systematic, first parity and second parity lengths. It rejects
both shorter and longer parity streams, including mismatches against an empty
systematic stream, even when the requested iteration count is zero.

A private Streams constructor checks the three lengths. Its decode method
receives the validated slices and retains the existing iterative algorithm.
The constructor is the only way to build this internal value; the algorithm
does not repeat input checks. thiserror supplies the standard error traits.

Three empty streams succeed with an empty result. Zero iterations retain
the existing hard decisions from the systematic stream. Matching nonempty
streams keep the existing clean and noisy decoding behavior. Callers explicitly
handle the Result; the daemon module visibility is unchanged.
