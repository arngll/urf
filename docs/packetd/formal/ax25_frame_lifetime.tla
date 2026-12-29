---- MODULE ax25_frame_lifetime ----
\* A sender and a receiver of AX.25 I-frames across a channel that
\* reorders, duplicates and loses what crosses it, but holds no copy
\* longer than a lifetime.
\*
\* Sequence numbers are modular, so a copy of an acknowledgment that
\* outlives a cycle of the sequence space reads as a fresh one: an RR
\* whose N(R) has come round again inside [V(A), V(S)] acknowledges
\* frames the receiver never had, the sender moves on, and the next
\* frame it sends has the number the receiver is waiting for.  The
\* receiver takes it, and the frames between are lost without either
\* end knowing.  A stale I-frame does the same at the receiver, which
\* keeps a frame up to k - 1 ahead of V(R) until the gap before it
\* fills: a copy of an earlier use of a number it would keep is kept,
\* and handed up in a later frame's place.
\*
\* The guard: a new frame is sent only while the frames outstanding,
\* the window, and the frames acknowledged within one lifetime come to
\* less than the modulus.  A stale N(R) is then never inside the
\* window, and no number the receiver could keep has a copy of an
\* earlier use in flight.  The sender counts acknowledgments in two epochs of a
\* lifetime each, turned by a timer that starts with a new frame and
\* runs while anything is outstanding or counted, so an
\* acknowledgment is forgotten no sooner than a lifetime after it was
\* taken.  That is what the implementation does.
\*
\* The guard is the sender's, and it protects two things: the receiver
\* at the other end, which then never keeps a number that has a copy of
\* an earlier use in flight, and its own sender, which then never takes
\* a stale N(R) inside its window.  Nothing at a receiver can do it:
\* the only filter the code's receiver has is the ambiguous band
\* [M - k, k) (state.rs, on_i_ns), empty for k <= M/2, and a frame in
\* the window is kept whoever sent it.  So a link whose ends both guard
\* is protected both ways, and a link to a peer that does not -- LinBPQ
\* and Linux keep no frame lifetime -- is protected in what we send and
\* not in what we receive: a stale copy of the peer's I frame can still
\* be kept and handed up in a later frame's place.  Both ends must
\* guard.  The unguarded configuration is such a peer's sender, and
\* the receiver here is ours.
\*
\* The channel is a bag of copies: the same frame at the same age is
\* one entry with a count.  A copy nobody takes ages out, which is how
\* the channel loses one.
\*
\* To check:
\*   tlc -deadlock -config ax25_frame_lifetime.cfg ax25_frame_lifetime
\*   (Guard = TRUE: DeliveredInOrder holds)
\*   tlc -deadlock -config ax25_frame_lifetime_unguarded.cfg ax25_frame_lifetime
\*   (Guard = FALSE: a counterexample loses frames)

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,    \* the sequence space; small, so it wraps
    Window,     \* k: most frames outstanding
    Lifetime,   \* ticks a copy may spend in the channel
    MaxData,    \* frames the session has to send
    MaxCopies,  \* most copies of one frame at one age
    MaxTicks,   \* bound on time
    MaxSends,   \* bound on transmissions, first and again
    Guard       \* whether the sender keeps the lifetime guard

ASSUME Window \in 1..(Modulus - 1)
ASSUME Lifetime \in Nat \ {0}

ModSub(a, b) == (a - b + Modulus) % Modulus

\* N(R) is in [V(A), V(S)].
NrInWindow(nr, lo, hi) == ModSub(nr, lo) <= ModSub(hi, lo)

VARIABLES
    va, vs,         \* sender: V(A), V(S)
    buffer,         \* sender: [seq -> data id] for what is outstanding
    nextData,       \* the next data id the session gives
    epoch,          \* acknowledgments taken this epoch and the one before
    epochLeft,      \* ticks until the epoch turns; 0 when not running
    vr,             \* receiver: V(R)
    held,           \* receiver: [seq -> data id] kept ahead of V(R); 0 is none
    delivered,      \* receiver: data ids handed up, in order
    channel,        \* bag: [kind, seq, data, age] -> copies
    ticks, sends

vars == <<va, vs, buffer, nextData, epoch, epochLeft, vr, held, delivered,
          channel, ticks, sends>>

Outstanding == ModSub(vs, va)
Recent == epoch[1] + epoch[2]

Copy(kind, seq, data) == [kind |-> kind, seq |-> seq, data |-> data, age |-> 0]

\* One more copy of `m` in the channel, as far as MaxCopies allows.
Put(bag, m) ==
    IF m \in DOMAIN bag
      THEN [bag EXCEPT ![m] = IF @ < MaxCopies THEN @ + 1 ELSE @]
      ELSE [r \in DOMAIN bag \cup {m} |-> IF r = m THEN 1 ELSE bag[r]]

\* One copy of `m` gone from the channel.
Take(bag, m) ==
    IF bag[m] = 1
      THEN [r \in DOMAIN bag \ {m} |-> bag[r]]
      ELSE [bag EXCEPT ![m] = @ - 1]

Init ==
    /\ va = 0 /\ vs = 0
    /\ buffer = [s \in 0..(Modulus - 1) |-> 0]
    /\ nextData = 1
    /\ epoch = <<0, 0>>
    /\ epochLeft = 0
    /\ vr = 0
    /\ held = [s \in 0..(Modulus - 1) |-> 0]
    /\ delivered = <<>>
    /\ channel = [m \in {} |-> 0]
    /\ ticks = 0 /\ sends = 0

\* The session's next piece goes out as a new I-frame.
SendNew ==
    /\ nextData <= MaxData
    /\ sends < MaxSends
    /\ Outstanding < Window
    /\ Guard => Outstanding + Window + Recent < Modulus
    /\ buffer' = [buffer EXCEPT ![vs] = nextData]
    /\ channel' = Put(channel, Copy("I", vs, nextData))
    /\ vs' = (vs + 1) % Modulus
    /\ nextData' = nextData + 1
    /\ sends' = sends + 1
    /\ epochLeft' = IF Guard /\ epochLeft = 0 THEN Lifetime ELSE epochLeft
    /\ UNCHANGED <<va, epoch, vr, held, delivered, ticks>>

\* T1, REJ or SREJ: an outstanding frame goes again.
Retransmit ==
    /\ Outstanding > 0
    /\ sends < MaxSends
    /\ \E d \in 0..(Outstanding - 1) :
         LET s == (va + d) % Modulus IN
         channel' = Put(channel, Copy("I", s, buffer[s]))
    /\ sends' = sends + 1
    /\ UNCHANGED <<va, vs, buffer, nextData, epoch, epochLeft, vr, held, delivered, ticks>>

\* How many frames from V(R) the receiver holds with no gap between.
Run(kept) ==
    CHOOSE k \in 0..Window :
      /\ \A j \in 0..(k - 1) : kept[(vr + j) % Modulus] # 0
      /\ (k = Window \/ kept[(vr + k) % Modulus] = 0)

\* The receiver takes an I-frame: one up to k - 1 ahead of V(R) is kept
\* until the gap before it fills, the run from V(R) is handed up, and
\* the receiver says where it is.  One outside that window is discarded
\* and draws nothing (urf-knn.68.615).
ReceiveI ==
    \E m \in DOMAIN channel :
      /\ m.kind = "I"
      /\ LET kept == IF ModSub(m.seq, vr) < Window /\ held[m.seq] = 0
                       THEN [held EXCEPT ![m.seq] = m.data]
                       ELSE held
             run == Run(kept)
             vr2 == (vr + run) % Modulus
         IN /\ delivered' = delivered \o [i \in 1..run |-> kept[(vr + i - 1) % Modulus]]
            /\ held' = [s \in 0..(Modulus - 1) |->
                           IF ModSub(s, vr) < run THEN 0 ELSE kept[s]]
            /\ vr' = vr2
            /\ channel' = IF ModSub(m.seq, vr) < Window
                           THEN Put(Take(channel, m), Copy("RR", vr2, 0))
                           ELSE Take(channel, m)
      /\ UNCHANGED <<va, vs, buffer, nextData, epoch, epochLeft, ticks, sends>>

\* The sender takes an RR: an N(R) in the window acknowledges up to it.
ReceiveRR ==
    \E m \in DOMAIN channel :
      /\ m.kind = "RR"
      /\ channel' = Take(channel, m)
      /\ IF NrInWindow(m.seq, va, vs)
           THEN /\ va' = m.seq
                /\ epoch' = [epoch EXCEPT ![1] = @ + ModSub(m.seq, va)]
           ELSE UNCHANGED <<va, epoch>>
      /\ UNCHANGED <<vs, buffer, nextData, epochLeft, vr, held, delivered, ticks, sends>>

\* The channel copies something in it.
Duplicate ==
    \E m \in DOMAIN channel :
      /\ channel[m] < MaxCopies
      /\ channel' = Put(channel, m)
      /\ UNCHANGED <<va, vs, buffer, nextData, epoch, epochLeft, vr, held, delivered, ticks, sends>>

Older(m) == [m EXCEPT !.age = m.age + 1]

\* Time passes: every copy ages, and one a lifetime old is gone; the
\* sender's epoch turns when it is due, and its timer runs on while
\* anything is outstanding or counted.
Tick ==
    /\ ticks < MaxTicks
    /\ ticks' = ticks + 1
    /\ LET live == {m \in DOMAIN channel : m.age < Lifetime}
       IN channel' = [r \in {Older(m) : m \in live} |->
                        channel[CHOOSE m \in live : Older(m) = r]]
    /\ IF epochLeft = 1
         THEN /\ epoch' = <<0, epoch[1]>>
              /\ epochLeft' = IF epoch[1] > 0 \/ Outstanding > 0 THEN Lifetime ELSE 0
         ELSE /\ epochLeft' = IF epochLeft > 0 THEN epochLeft - 1 ELSE 0
              /\ UNCHANGED epoch
    /\ UNCHANGED <<va, vs, buffer, nextData, vr, held, delivered, sends>>

Next == SendNew \/ Retransmit \/ ReceiveI \/ ReceiveRR \/ Duplicate \/ Tick

Spec == Init /\ [][Next]_vars

\* What the receiver hands up is the session's data, once and in order.
DeliveredInOrder == \A i \in 1..Len(delivered) : delivered[i] = i

TypeOK ==
    /\ va \in 0..(Modulus - 1) /\ vs \in 0..(Modulus - 1) /\ vr \in 0..(Modulus - 1)
    /\ held \in [0..(Modulus - 1) -> 0..MaxData]
    /\ Outstanding <= Window

====
