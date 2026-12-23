# HDLC reception

`twl2::hdlc::HdlcDecoder` takes one bit at a time and returns each frame
whose frame check sequence is right.  It looks only at the last eight
bits it was given.  This document records the rules it applies and the
two places where a choice had to be made.  The section numbers are those
of AX.25 2.2.

## The rules

A flag is `01111110` at any bit position (3.1).  A flag closes the frame
that was open, if there was one, and opens the next, so one flag between
two frames serves both.  Several flags in a row open nothing in between.

Inside a frame, a zero that follows five ones was inserted by the sender
and is dropped (3.6).  Seven ones in a row abort the frame: what was
assembled is discarded and the caller is told (3.7).

A frame is checked only if it is a whole number of octets between its
flags and at least fifteen octets long with its FCS.  3.9 calls a frame
that is not a whole number of octets invalid, and the receiver discards
one without a word to the caller, as it does a frame whose FCS is wrong.
A random bit pattern between two flags is the wrong length seven times
in eight, so the rule also keeps most noise away from the FCS check and
from the error correction that follows a failed check.

When the caller gives a confidence with each bit, a frame whose FCS
fails is handed to the bit-flipping correction in `twl2::chase` with the
confidences of its data bits.

## Six ones and a zero after an abort

After an abort the receiver forgets the ones that made it.  The next six
ones followed by a zero are then a flag, although no zero stands in
front of them on the line.  Seven or more ones followed by a zero are
not.

The standard does not ask for this.  By 3.1 a flag has its leading zero,
and thirteen ones and a zero hold one abort and no flag.  The receiver
accepts the pattern because transmitters produce it.  In the 1200 baud
recording `afsk_1200_ax25_07dB` of the modem test set, one frame is
preceded by a zero, thirteen ones and a zero, and every bit of the frame
and of its FCS is right.  A receiver that held to 3.1 loses that frame.
The owner chose to accept it on 22 December 2026.

The rule applies only after an abort, which needs an open frame.  A
receiver that has just started treats the line as idle, and the first
flag it sees needs its own leading zero.

For the rule to hold in the modem, the code that feeds the decoder must
keep it after an error.  `twmodem`'s `Frames`, the `decode` tool and the
`Receiver` that the other tools and tests in `testutil` share all go on
with the same decoder; a new decoder would have forgotten the abort and
would wait for a whole flag.

## Where it is tested

`timberwolf/l2/tests/hdlc_wire.rs` and the tests in `hdlc.rs` write the
bits out: the frame of Figure 3.4 bit for bit, runs of one to five ones
at every bit of an octet, the flag after each such run, a frame that is
not a whole number of octets, and the three cases around an abort.
`tools/decode.sh` counts the frames decoded from the recordings, and its
baseline holds the count for the recording named above.
