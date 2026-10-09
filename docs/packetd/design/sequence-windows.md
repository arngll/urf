# Sequence numbers and send windows

## Problem

Four protocols number their frames and keep a window of them
unacknowledged: AX.25 modulo 8 or 128 as the link negotiates, ROSE
modulo 8, NET/ROM modulo 256.  AX.25 had `frame::Seq`, a number
composed with its modulus, with `next`, `advance`, `distance_from`
and `in_window`, and its two ring-buffer windows on top of it
(`transmit-window.md`).  ROSE did the same arithmetic on a bare `u8`
with `% MODULUS` at every step, and NET/ROM with `wrapping_sub` and
`wrapping_add` on a `u8` whose modulus happened to be the byte's.
Three copies of the wrap arithmetic, and two more of the send
window's bookkeeping -- V(A), V(S), the pieces between them, the
count an acknowledgment covers, whether it names anything at all --
written inline in the ROSE call and the NET/ROM circuit (review
items A5, B2, B4, B12, B21; ukza-1nl.61 and .62).

## Decision

One `protocol::seq` module holds both.

`Seq<M: Modulo>` is a sequence number composed with its modulus.  The
modulus is a type: `Mod8` and `Mod256` are unit types, so ROSE's and
NET/ROM's numbers cost a byte, and AX.25's `Modulus` (8 or 128,
negotiated at run time) implements `Modulo` too, so `ax25::frame::Seq`
is `seq::Seq<Modulus>` and nothing in AX.25 changed.  `Seq<Mod256>`
has `wire(u8)` because every byte is a number in it; `Seq<M>::at(u8)`
is the constructor for a modulus with one value.

`Unacknowledged<M, T>` is the send window: V(A), V(S), the pieces
out between them oldest first, and how many may be out at once.
`send(piece)` gives the number it goes out with or the piece back
when the window is full; `acknowledge(nr)` drops what `nr` names and
says how many that was, or that `nr` names nothing between V(A) and
V(S); `held()` walks what is out with its numbers, for a resend;
`withdraw()` takes everything back to go again from V(A);
`restart()` is a reset.  A window as wide as the modulus is refused
at construction, since a number would then name two pieces.

AX.25's `TransmitWindow` stays as it is: a ring buffer indexed by
sequence number with an output queue, S-frame suppression and the
frame-lifetime guard on top, checked by `ax25_tx_window.tla`,
`ax25_outbox.tla` and `ax25_frame_lifetime.tla`; it shares the
number, not the buffer.  The receive window is `seq::ReceiveWindow`,
generic over the modulus and what a slot holds: AX.25 keeps
`(Pid, Bytes)` at modulo 8 or 128 with the session's read cursor
behind V(R) when it has not caught up, and NET/ROM keeps its frames
at modulo 256 with the read cursor at V(R), since it takes each frame
as it arrives (ukza-tqv.1); `netrom_circuit.tla`'s `reseq` is the set
the ring holds ahead of V(R).  ROSE keeps its receive side inline: it
takes frames in order only, a V(R), the last N(R) told, and a
comparison of distances, which `Seq` says.

## Correctness

The TLA+ models are unchanged.  `netrom_circuit.tla` and
`rose_call.tla` count with naturals and reduce modulo the space on
the wire; what they check of the window -- it holds, a piece waits
only when it is full, an acknowledgment past V(S) is refused -- is
what `Unacknowledged` promises.  `seq.rs` checks the promise as a
theorem under proptest: after any sequence of sends and
acknowledgments, what is out is exactly V(A) to V(S) and never more
than the window, and each piece carries the number it went out with.

No AX.25 connected-link configuration at modulus 8 or 128 lets V(S)
and V(R) travel far enough to act across the wrap, so comparisons not
taken modulo M, ring slots that alias, and the rules written in terms
of half the modulus (the RR supersession, the stale-copy test, the
ambiguous band, N(R) validity across 0) were never checked there.
`ax25_connected_mod4.cfg`, `ax25_combined_mod4.cfg`,
`ax25_outbox_mod4.cfg` and `ax25_tx_window_mod4.cfg` run the same
models at modulus 4, which the code never runs: a window of 2 (3 for
the transmit window, which has no receive side) and the same event
bounds reach the wrap with events to spare, as `netrom_circuit.cfg`
does at modulus 4 and `ax25_frame_lifetime.cfg` does on purpose
(ukza-831.96.85).  At a window of M/2 the ambiguous band is empty, as
at the modulus-8 configurations' window of 4.  The code funnels its
arithmetic through `seq::Seq`, so these check the models; they check
the code only through trace validation.
