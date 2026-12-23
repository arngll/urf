# Sequence numbers and send windows

## Problem

AX.25, ROSE and NET/ROM all number their frames and limit how many may
be unacknowledged at once.  AX.25 numbers modulo 8 or 128, as the link
negotiates, ROSE modulo 8, and NET/ROM modulo 256.

The arithmetic is the same in each: the next number, the distance
between two numbers, and whether an acknowledgment falls between V(A)
and V(S), all modulo the size of the space.  So is the send window's
bookkeeping: V(A), V(S), the pieces between them, how many of them an
acknowledgment covers, and whether it is valid at all.  Written
separately for each protocol, that would be three copies of the wrap
arithmetic and three of the window.

## Decision

The sequence number is defined once, in `urf_protocol::seq`, and the
windows once, in `protocol::seq`.

`Seq<M: Modulo>` is a sequence number together with its modulus, and its
methods `next`, `advance`, `distance_from` and `in_window` do the
arithmetic.  The modulus is a type.  `Mod8` and `Mod256` are unit types,
so a ROSE or NET/ROM sequence number takes one byte.  AX.25's `Modulus`,
which is 8 or 128 and is negotiated at run time, implements `Modulo`
too, and AX.25's own `Seq` is an alias for `seq::Seq<Modulus>`.
`Seq<M>::at(u8)` is the constructor for a modulus that has only one
value, and returns nothing if the number is out of range.  Every byte is
a valid number modulo 256, so for NET/ROM `wire(u8)` makes a
`Seq<Mod256>` from any byte.  `SequenceNumbers` holds V(S), V(R) and
V(A) as plain numbers, for the figures that a circuit reports.

`Unacknowledged<M, T>` is the send window: V(A), V(S), the pieces sent
between them, oldest first, and the limit on how many may be outstanding
at once.  Its operations are:

- `send(piece)` returns the number the piece is sent with, or gives the
  piece back if the window is full.
- `acknowledge(nr)` drops the pieces that `nr` acknowledges and returns
  how many there were.  If `nr` is not between V(A) and V(S) it returns
  an error and changes nothing.
- `held()` iterates over the outstanding pieces with their numbers, for
  retransmission.
- `withdraw()` takes every outstanding piece back, so that they can be
  sent again from V(A).
- `restart()` empties the window and sets both numbers to zero, for a
  reset.

A window as wide as the modulus is refused at construction, because one
number could then refer to two different pieces.

AX.25's `TransmitWindow` keeps its unacknowledged pieces in an
`Unacknowledged` and adds what only AX.25 needs: an output queue,
S-frame suppression and the frame-lifetime guard (`transmit-window.md`).
It is checked by `ax25_tx_window.tla`, `ax25_outbox.tla` and
`ax25_frame_lifetime.tla`.

The receive window is `seq::ReceiveWindow`, which is generic over the
modulus and over what a slot holds.  AX.25 stores `(Pid, Bytes)` at
modulo 8 or 128, and the session's read cursor falls behind V(R) when
the session has not caught up.  NET/ROM stores its frames at modulo 256.
It takes each frame as it arrives, so its read cursor is always at V(R).
The variable `reseq` in `netrom_circuit.tla` is the set of frames that
the ring holds ahead of V(R).

ROSE does not use `ReceiveWindow`.  It accepts frames only in order, so
all it needs is V(R), the last N(R) it sent, and a comparison of the
distance between them, which `Seq` provides.

## Correctness

`netrom_circuit.tla` and `rose_call.tla` count with natural numbers and
reduce them modulo the size of the space only on the wire.  What they
check of the window is that it is never exceeded, that a piece waits
only when the window is full, and that an acknowledgment past V(S) is
refused.  `Unacknowledged` makes the same guarantees, and a proptest in
`seq.rs` checks them: after any sequence of sends and acknowledgments,
the outstanding pieces are exactly those from V(A) to V(S), there are
never more of them than the window allows, and each still has the number
it was sent with.

The AX.25 connected-link configurations at modulus 8 and 128 do not run
long enough for V(S) and V(R) to act across the wrap.  They therefore
cannot find a comparison that is not taken modulo M, ring slots that
alias, or a mistake in the rules that are written in terms of half the
modulus: the RR supersession, the stale-copy test, and N(R) validity
across 0.  `ax25_connected_mod4.cfg`, `ax25_combined_mod4.cfg`,
`ax25_outbox_mod4.cfg` and `ax25_tx_window_mod4.cfg` check those by
running the same models at modulus 4, which the code never uses.  Their
window is 2, or 3 for the transmit window, which has no receive side.
Their event bounds are those of the modulus-8 configurations, except that
`ax25_combined_mod4.cfg` runs to 10 events where `ax25_combined.cfg`
runs to 8.  With these bounds they reach the wrap with events to spare.
`netrom_circuit.cfg` and `ax25_frame_lifetime.cfg` use modulus 4 for the
same reason.

None of the connected-link configurations reaches the ambiguous band, at
any modulus.  The band is empty when the window is at most half the
modulus, and theirs is never more than 4 at modulus 8, nor more than 2
at modulus 4 or 128.

These configurations check the models.  They check the code only through
trace validation, although all of the code's arithmetic goes through
`seq::Seq`.
