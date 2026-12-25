---- MODULE channel_access ----
\* SPDX-License-Identifier: ISC
\*
\* Transmit arbitration on one radio channel (timberwolf-z1r.11): carrier
\* detect, p-persistent CSMA, PTT with TXDELAY and TXTAIL, full duplex,
\* and the collisions that remain.  Design:
\* docs/timberwolf/design/channel-access.md.
\*
\* Time passes in slots.  Every station latches its carrier detect at
\* the slot boundary (Tick) from who was keyed at the end of the slot
\* before, so a station that keys in a slot is heard from the next one
\* on.  Two stations that key in the same slot both saw a clear channel,
\* and that is the collision p-persistence makes less likely but cannot
\* prevent.  A keyed station's receiver is muted: it never hears its own
\* carrier.
\*
\* The persistence draw is not a probability here.  A station that
\* loses the draw simply does not key in that slot; strong fairness on
\* Key says that every draw may win, which is what KISS's P = p * 256 - 1
\* gives for every P, since p > 0.
\*
\* Stations run the algorithm.  Foreign stations key and unkey at will,
\* a bounded number of times: another TNC, a voice user, a station that
\* ignores the channel.  Deaf lists the pairs of stations that do not
\* hear each other.
\*
\* Bug seeds one defect per configuration, each of which an invariant
\* or property must catch; "none" is the algorithm as the sources give
\* it.  Order chooses between KISS's draw as soon as the channel clears
\* and Dire Wolf's draw after a slot of clear channel.
EXTENDS Naturals, Sequences

CONSTANTS
    Stations,
    Foreign,
    Deaf,
    TxDelay,
    TxTail,
    FrameSlots,
    DcdHold,
    MaxFrames,
    MaxBurst,
    KeyLimit,
    MaxForeign,
    FullDuplex,
    DeviceStalls,
    Order,
    Bug

Bugs == {"none", "ignores_dcd", "unkeys_on_handoff", "skips_tail",
         "one_frame_per_key", "no_tx_delay", "no_key_limit",
         "takes_any_frame", "edge_triggered"}

All == Stations \cup Foreign

ASSUME
    /\ Stations \cap Foreign = {}
    /\ Deaf \subseteq SUBSET All
    /\ {TxDelay, TxTail, DcdHold, MaxForeign} \subseteq Nat
    /\ {FrameSlots, MaxFrames, MaxBurst} \subseteq Nat \ {0}
    /\ TxDelay + MaxBurst * FrameSlots + TxTail <= KeyLimit
    /\ FullDuplex \in BOOLEAN
    /\ DeviceStalls \in BOOLEAN
    /\ Order \in {"kiss", "direwolf"}
    /\ Bug \in Bugs

VARIABLES
    queue,       \* frames waiting to go out, by number, oldest first
    sent,        \* frames handed to the output, in the order handed
    phase,       \* where each station is in its transmit cycle
    ptt,         \* whether each station's transmitter is keyed
    dcd,         \* each station's carrier detect, latched at the slot boundary
    hold,        \* slots DCD stays asserted after the carrier drops
    keyedFor,    \* slots since PTT went on
    burst,       \* frames sent in this keying
    unplayed,    \* slots of frame audio handed to the output but not played
    tailLeft,    \* slots of TXTAIL audio handed to the output but not played
    tailPlayed,  \* slots of TXTAIL played in this keying
    stalled,     \* whether the audio output has stopped playing
    waited,      \* Dire Wolf order: a slot of clear channel has passed
    sawClear,    \* the edge_triggered bug: a falling DCD edge was seen
    foreignLeft  \* how many more times each foreign station may key

vars == <<queue, sent, phase, ptt, dcd, hold, keyedFor, burst, unplayed,
          tailLeft, tailPlayed, stalled, waited, sawClear, foreignLeft>>

Phases == {"idle", "defer", "sending", "tail", "rxstart"}

Hears(r, s) == {r, s} \notin Deaf

Range(q) == {q[i] : i \in DOMAIN q}

\* Every frame a station was given, in the order it was given them.
Given(s) == [i \in 1..(Len(sent[s]) + Len(queue[s])) |-> i]

\* The delay the station keys up with before its first frame.
DelaySlots == IF Bug = "no_tx_delay" THEN 0 ELSE TxDelay

\* The tail the station hands to the output after its last frame.
TailSlots == IF Bug = "skips_tail" THEN 0 ELSE TxTail

\* A keying ends its run of frames when the queue is empty or the
\* burst is full.
Drained(s) == queue[s] = <<>> \/ burst[s] = MaxBurst

LimitDue(s) == ptt[s] /\ keyedFor[s] >= KeyLimit /\ Bug # "no_key_limit"

TypeOK ==
    /\ queue \in [Stations -> Seq(1..MaxFrames)]
    /\ sent \in [Stations -> Seq(1..MaxFrames)]
    /\ phase \in [Stations -> Phases]
    /\ ptt \in [All -> BOOLEAN]
    /\ dcd \in [Stations -> BOOLEAN]
    /\ hold \in [Stations -> 0..DcdHold]
    /\ keyedFor \in [Stations -> 0..(KeyLimit + 1)]
    /\ burst \in [Stations -> 0..MaxBurst]
    /\ unplayed \in [Stations -> 0..FrameSlots]
    /\ tailLeft \in [Stations -> 0..TxTail]
    /\ tailPlayed \in [Stations -> 0..TxTail]
    /\ stalled \in [Stations -> BOOLEAN]
    /\ waited \in [Stations -> BOOLEAN]
    /\ sawClear \in [Stations -> BOOLEAN]
    /\ foreignLeft \in [Foreign -> 0..MaxForeign]

Init ==
    /\ queue = [s \in Stations |-> <<>>]
    /\ sent = [s \in Stations |-> <<>>]
    /\ phase = [s \in Stations |-> "idle"]
    /\ ptt = [a \in All |-> FALSE]
    /\ dcd = [s \in Stations |-> FALSE]
    /\ hold = [s \in Stations |-> 0]
    /\ keyedFor = [s \in Stations |-> 0]
    /\ burst = [s \in Stations |-> 0]
    /\ unplayed = [s \in Stations |-> 0]
    /\ tailLeft = [s \in Stations |-> 0]
    /\ tailPlayed = [s \in Stations |-> 0]
    /\ stalled = [s \in Stations |-> FALSE]
    /\ waited = [s \in Stations |-> FALSE]
    /\ sawClear = [s \in Stations |-> FALSE]
    /\ foreignLeft = [x \in Foreign |-> MaxForeign]

\* The host queues a frame (KISS section 4, command 0).
Enqueue(s) ==
    /\ Len(sent[s]) + Len(queue[s]) < MaxFrames
    /\ queue' = [queue EXCEPT ![s] = Append(@, Len(sent[s]) + Len(queue[s]) + 1)]
    /\ UNCHANGED <<sent, phase, ptt, dcd, hold, keyedFor, burst, unplayed,
                   tailLeft, tailPlayed, stalled, waited, sawClear, foreignLeft>>

\* With data queued, the station begins monitoring carrier detect
\* (KISS section 6).
Defer(s) ==
    /\ phase[s] = "idle"
    /\ queue[s] # <<>>
    /\ phase' = [phase EXCEPT ![s] = "defer"]
    /\ waited' = [waited EXCEPT ![s] = FALSE]
    /\ sawClear' = [sawClear EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<queue, sent, ptt, dcd, hold, keyedFor, burst, unplayed,
                   tailLeft, tailPlayed, stalled, foreignLeft>>

\* The channel is clear and the draw wins: key the transmitter (KISS
\* section 6; AX.25 2.2 section 6.7.1.6 and C2a.1).  Full duplex keys
\* without looking at the channel (KISS command 5).
Key(s) ==
    /\ phase[s] = "defer"
    /\ \/ FullDuplex
       \/ Bug = "ignores_dcd"
       \/ /\ ~dcd[s]
          /\ Order = "kiss" \/ waited[s]
          /\ Bug # "edge_triggered" \/ sawClear[s]
    /\ phase' = [phase EXCEPT ![s] = "sending"]
    /\ ptt' = [ptt EXCEPT ![s] = TRUE]
    /\ keyedFor' = [keyedFor EXCEPT ![s] = 0]
    /\ burst' = [burst EXCEPT ![s] = 0]
    /\ tailPlayed' = [tailPlayed EXCEPT ![s] = 0]
    /\ UNCHANGED <<queue, sent, dcd, hold, unplayed, tailLeft, stalled,
                   waited, sawClear, foreignLeft>>

\* Once TXDELAY has passed and the last frame has played, the next
\* queued frame goes to the output (KISS command 1; AX.25 2.2 section
\* 6.7.1.7).
StartFrame(s) ==
    /\ phase[s] = "sending"
    /\ keyedFor[s] >= DelaySlots
    /\ unplayed[s] = 0
    /\ ~Drained(s)
    /\ \E i \in IF Bug = "takes_any_frame" THEN DOMAIN queue[s] ELSE {1} :
          /\ sent' = [sent EXCEPT ![s] = Append(@, queue[s][i])]
          /\ queue' = [queue EXCEPT ![s] =
                          SubSeq(@, 1, i - 1) \o SubSeq(@, i + 1, Len(@))]
    /\ unplayed' = [unplayed EXCEPT ![s] = FrameSlots]
    /\ burst' = [burst EXCEPT ![s] = @ + 1]
    /\ UNCHANGED <<phase, ptt, dcd, hold, keyedFor, tailLeft, tailPlayed,
                   stalled, waited, sawClear, foreignLeft>>

\* With the queue drained, TXTAIL goes to the output after the last
\* frame (KISS command 4; Dire Wolf xmit.c post_flags).
EnterTail(s) ==
    /\ phase[s] = "sending"
    /\ keyedFor[s] >= DelaySlots
    /\ unplayed[s] = 0 \/ Bug = "unkeys_on_handoff"
    /\ Drained(s) \/ (Bug = "one_frame_per_key" /\ burst[s] = 1)
    /\ phase' = [phase EXCEPT ![s] = "tail"]
    /\ tailLeft' = [tailLeft EXCEPT ![s] = TailSlots]
    /\ UNCHANGED <<queue, sent, ptt, dcd, hold, keyedFor, burst, unplayed,
                   tailPlayed, stalled, waited, sawClear, foreignLeft>>

\* PTT goes off once everything handed to the output has played.
Unkey(s) ==
    /\ phase[s] = "tail"
    /\ (unplayed[s] = 0 /\ tailLeft[s] = 0) \/ Bug = "unkeys_on_handoff"
    /\ phase' = [phase EXCEPT ![s] = "rxstart"]
    /\ ptt' = [ptt EXCEPT ![s] = FALSE]
    /\ stalled' = [stalled EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<queue, sent, dcd, hold, keyedFor, burst, unplayed,
                   tailLeft, tailPlayed, waited, sawClear, foreignLeft>>

\* The audio output stops playing what it holds.
Stall(s) ==
    /\ DeviceStalls
    /\ ptt[s]
    /\ unplayed[s] + tailLeft[s] > 0
    /\ ~stalled[s]
    /\ stalled' = [stalled EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<queue, sent, phase, ptt, dcd, hold, keyedFor, burst,
                   unplayed, tailLeft, tailPlayed, waited, sawClear,
                   foreignLeft>>

\* The station abandons what the output holds and relinquishes the
\* channel.
Abandon(s) ==
    /\ phase' = [phase EXCEPT ![s] = "rxstart"]
    /\ ptt' = [ptt EXCEPT ![s] = FALSE]
    /\ unplayed' = [unplayed EXCEPT ![s] = 0]
    /\ tailLeft' = [tailLeft EXCEPT ![s] = 0]
    /\ stalled' = [stalled EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<queue, sent, dcd, hold, keyedFor, burst, tailPlayed,
                   waited, sawClear, foreignLeft>>

\* The station finds that its output has stopped playing.  How long that
\* takes is not modeled: it may be found in the slot in which it stops,
\* or not until the transmission limit is due.
StallFound(s) ==
    /\ stalled[s]
    /\ Abandon(s)

\* The transmission limit expires (AX.25 2.2 sections 6.7.1.10 and
\* 6.7.1.11, C2a.1).
LimitReached(s) ==
    /\ LimitDue(s)
    /\ Abandon(s)

ForeignKey(x) ==
    /\ ~ptt[x]
    /\ foreignLeft[x] > 0
    /\ ptt' = [ptt EXCEPT ![x] = TRUE]
    /\ foreignLeft' = [foreignLeft EXCEPT ![x] = @ - 1]
    /\ UNCHANGED <<queue, sent, phase, dcd, hold, keyedFor, burst, unplayed,
                   tailLeft, tailPlayed, stalled, waited, sawClear>>

ForeignUnkey(x) ==
    /\ ptt[x]
    /\ ptt' = [ptt EXCEPT ![x] = FALSE]
    /\ UNCHANGED <<queue, sent, phase, dcd, hold, keyedFor, burst, unplayed,
                   tailLeft, tailPlayed, stalled, waited, sawClear,
                   foreignLeft>>

\* A station acts on what it must do within the slot it falls due in;
\* only the channel and the persistence draw take time.
Urgent(s) ==
    \/ phase[s] = "idle" /\ queue[s] # <<>>
    \/ ENABLED StartFrame(s)
    \/ ENABLED EnterTail(s)
    \/ ENABLED Unkey(s)
    \/ LimitDue(s)

Heard(s) == \E o \in All \ {s} : ptt[o] /\ Hears(s, o)

\* The slot boundary: carrier detect latches what was on the air, held
\* for DcdHold slots after the carrier drops (DcdTracker), and the
\* output plays a slot of what it holds.
Tick ==
    /\ \A s \in Stations : ~Urgent(s)
    /\ dcd' = [s \in Stations |-> Heard(s) \/ hold[s] > 0]
    /\ hold' = [s \in Stations |->
                  IF Heard(s) THEN DcdHold ELSE IF hold[s] > 0 THEN hold[s] - 1 ELSE 0]
    /\ waited' = [s \in Stations |->
                    phase[s] = "defer" /\ ~dcd[s] /\ ~dcd'[s]]
    /\ sawClear' = [s \in Stations |-> sawClear[s] \/ (dcd[s] /\ ~dcd'[s])]
    /\ keyedFor' = [s \in Stations |->
                      IF ptt[s] THEN IF keyedFor[s] > KeyLimit THEN keyedFor[s]
                                     ELSE keyedFor[s] + 1
                      ELSE 0]
    /\ unplayed' = [s \in Stations |->
                      IF unplayed[s] > 0 /\ ~stalled[s] THEN unplayed[s] - 1
                      ELSE unplayed[s]]
    /\ tailLeft' = [s \in Stations |->
                      IF unplayed[s] = 0 /\ tailLeft[s] > 0 /\ ~stalled[s]
                      THEN tailLeft[s] - 1 ELSE tailLeft[s]]
    /\ tailPlayed' = [s \in Stations |->
                        IF unplayed[s] = 0 /\ tailLeft[s] > 0 /\ ~stalled[s]
                        THEN tailPlayed[s] + 1 ELSE tailPlayed[s]]
    /\ phase' = [s \in Stations |->
                   IF phase[s] = "rxstart" THEN "idle" ELSE phase[s]]
    /\ UNCHANGED <<queue, sent, ptt, burst, stalled, foreignLeft>>

StationNext(s) ==
    \/ Enqueue(s)
    \/ Defer(s)
    \/ Key(s)
    \/ StartFrame(s)
    \/ EnterTail(s)
    \/ Unkey(s)
    \/ Stall(s)
    \/ StallFound(s)
    \/ LimitReached(s)

Next ==
    \/ \E s \in Stations : StationNext(s)
    \/ \E x \in Foreign : ForeignKey(x) \/ ForeignUnkey(x)
    \/ Tick

Fairness ==
    /\ WF_vars(Tick)
    /\ \A s \in Stations :
          /\ WF_vars(Defer(s))
          /\ SF_vars(Key(s))
          /\ WF_vars(StartFrame(s))
          /\ WF_vars(EnterTail(s))
          /\ WF_vars(Unkey(s))
          /\ WF_vars(StallFound(s))
          /\ WF_vars(LimitReached(s))
    /\ \A x \in Foreign : WF_vars(ForeignUnkey(x))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Two stations' carriers overlap where either hears the other or a
\* third station hears both.
Overlap(s, o) ==
    /\ s # o
    /\ ptt[s]
    /\ ptt[o]
    /\ \/ Hears(s, o)
       \/ Hears(o, s)
       \/ \E r \in All \ {s, o} : Hears(r, s) /\ Hears(r, o)

\* A station never keys up while it hears a carrier, unless it runs
\* full duplex.
KeysOnlyOnAClearChannel ==
    [][\A s \in Stations : (~ptt[s] /\ ptt'[s]) => (FullDuplex \/ ~dcd[s])]_vars

\* No frame goes to the output before TXDELAY has passed since key-up.
FramesWaitForTxDelay ==
    [][\A s \in Stations :
          Len(sent'[s]) > Len(sent[s]) => keyedFor[s] >= TxDelay]_vars

\* A keying sends every queued frame, up to the burst limit, before it
\* begins its tail.
KeyedUntilDrained ==
    [][\A s \in Stations :
          (phase[s] = "sending" /\ phase'[s] = "tail") => Drained(s)]_vars

\* PTT goes off only after the whole TXTAIL has played, unless the
\* transmission limit or an output that has stopped ends the keying.
UnkeysOnlyAfterTheTail ==
    [][\A s \in Stations :
          (ptt[s] /\ ~ptt'[s]) =>
              (LimitDue(s) \/ stalled[s] \/ tailPlayed[s] = TxTail)]_vars

\* Nothing the station handed to the output plays with PTT off.
NothingPlaysUnkeyed ==
    \A s \in Stations : unplayed[s] + tailLeft[s] > 0 => ptt[s]

\* PTT never stays on longer than the transmission limit.
KeyTimeIsBounded ==
    \A s \in Stations : keyedFor[s] <= KeyLimit

\* Frames go out in the order they were queued.
SentInQueueOrder ==
    \A s \in Stations : sent[s] \o queue[s] = Given(s)

\* Stations that hear each other collide only by keying in the same slot.
CollisionsStartTogether ==
    \A s, o \in Stations : Overlap(s, o) => keyedFor[s] = keyedFor[o]

\* No two carriers ever overlap.  Nothing here prevents that; the
\* configuration that checks it expects TLC to find a collision.
CollisionFree ==
    \A s, o \in All : ~Overlap(s, o)

\* Every frame the host queues is eventually sent.
EveryQueuedFrameIsSent ==
    \A s \in Stations : \A f \in 1..MaxFrames :
        (Len(sent[s]) + Len(queue[s]) >= f) ~> (f \in Range(sent[s]))
====
