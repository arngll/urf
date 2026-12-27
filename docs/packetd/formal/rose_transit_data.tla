---- MODULE rose_transit_data ----
\* What passes between the two calls of a switched call once both are up:
\* data, an interrupt, resets, RNR, and the clear that ends them.
\* Matches the call machine in packetd's protocol crate (rose::state) and
\* the part of rose.rs that does to one call what the other was told; the
\* design is rose-x25-interfaces.md, "A switched call".  How the two
\* calls are set up, moved to another neighbor and lost is in
\* rose_transit.tla.
\*
\* L and R are the ends, neighbors that keep to X.25.  L sends data and
\* interrupts and may clear, R takes them, and either may reset.  This node
\* runs one half with each: FromL takes what L sends, and ToR sends it on.
\* The other direction is the same with the ends exchanged, and only
\* multiplies the states.  The links deliver in order and lose nothing.
\*
\* Sequence numbers are counted modulo W + 1, as ROSE's window of seven is
\* one less than its modulus.  A message is a number, given in the order L
\* sends, so a message lost, repeated or out of order shows in what R has.
\*
\* A half that is reset discards what it had sent and not seen
\* acknowledged and what it holds unsent, and so does its partner.  What L
\* sends after its own reset is complete waits in ToR until R's is.  Two
\* resets that cross on one half complete each other, and neither goes
\* further.
\*
\* FromL says RNR once ToR holds a window's worth unsent, and RR once ToR
\* holds nothing.  L may have had a window in flight.
\*
\* A clear from L is confirmed at once, and ToR's own clear follows what
\* ToR still holds.  Its confirmations are not modeled.
\*
\* Left out: REJ and the resend after a reset, which concern one half and
\* one neighbor; RNR from R, which to ToR is an acknowledgment that is
\* late; the timers T2 and the goodbye's, which end a call, and
\* the ends of a call are rose_transit.tla's; and ends that break the
\* rules, which rose_call.tla has.
\*
\* To check: tlc -deadlock -config rose_transit_data.cfg rose_transit_data

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    W,                  \* the window
    Messages,           \* how many messages L has to send
    Interrupts,         \* how many interrupts
    Resets,             \* how many resets the ends start between them
    Clears,             \* whether L may clear
    DiscardsUnsent,     \* whether a reset discards what is held unsent
    PassesConfirmation, \* whether L's interrupt waits for R's confirmation
    SaysRnr             \* whether FromL says RNR while ToR holds a window

ASSUME W >= 1 /\ {Messages, Interrupts, Resets} \subseteq Nat
ASSUME {Clears, DiscardsUnsent, PassesConfirmation, SaysRnr} \subseteq BOOLEAN

VARIABLES
    l,          \* the end that sends
    r,          \* the end that takes
    fromL,      \* this node's half with L
    toR,        \* this node's half with R
    lOut, lIn,  \* the link with L, away from L and toward it
    rOut, rIn,  \* the link with R, the same way
    got,        \* what R has, in order: a ghost
    owed,       \* the messages no reset excuses the loss of: a ghost
    confirmed,  \* the interrupts R has confirmed: a ghost
    resets,     \* resets the ends have left to start
    fault       \* whether anyone saw a number out of place

vars == <<l, r, fromL, toR, lOut, lIn, rOut, rIn, got, owed, confirmed, resets, fault>>

Mod == W + 1
Next1(n) == (n + 1) % Mod
Ahead(a, b) == (Mod + a - b) % Mod

\* A message carries whether L had been through a reset when it sent it.
Item == [n: 1..Messages, after: BOOLEAN]
Items(s) == {s[i] : i \in 1..Len(s)}

Pkt(t, x) == [t |-> t, x |-> x, item |-> <<>>]
Data(ns, item) == [t |-> "DATA", x |-> ns, item |-> <<item>>]
Reset == Pkt("RESET", 0)
ResetConfirmation == Pkt("RESET CONFIRMATION", 0)

Init ==
    /\ l = [resetting |-> FALSE, va |-> 0, vs |-> 0, stopped |-> FALSE,
            next |-> 1, interrupt |-> 0, nextInterrupt |-> 1,
            reset |-> FALSE, cleared |-> FALSE]
    /\ r = [resetting |-> FALSE, vr |-> 0, vl |-> 0, reset |-> FALSE, cleared |-> FALSE]
    /\ fromL = [resetting |-> FALSE, vr |-> 0, vl |-> 0, busy |-> FALSE,
                interrupt |-> 0, over |-> FALSE]
    /\ toR = [resetting |-> FALSE, va |-> 0, unacknowledged |-> <<>>, unsent |-> <<>>,
              interrupt |-> 0, interrupts |-> <<>>, goodbye |-> FALSE, over |-> FALSE]
    /\ lOut = <<>> /\ lIn = <<>> /\ rOut = <<>> /\ rIn = <<>>
    /\ got = <<>> /\ owed = {} /\ confirmed = {}
    /\ resets = Resets
    /\ fault = FALSE

\* --- what this node does ----------------------------------------------

\* What a step of this node comes to: the two halves and what each sends.
State(f, t, toL, toRight) == [f |-> f, t |-> t, toL |-> toL, toR |-> toRight]
Now == State(fromL, toR, <<>>, <<>>)

\* ToR sends what the window has room for.
SendsData(s) ==
    LET t == s.t
        room == W - Len(t.unacknowledged)
        n == IF t.resetting \/ t.over THEN 0
             ELSE IF Len(t.unsent) < room THEN Len(t.unsent) ELSE room
        first == t.va + Len(t.unacknowledged)
    IN [s EXCEPT
          !.t.unacknowledged = @ \o SubSeq(t.unsent, 1, n),
          !.t.unsent = SubSeq(@, n + 1, Len(@)),
          !.toR = @ \o [i \in 1..n |-> Data((first + i - 1) % Mod, t.unsent[i])]]

\* ToR sends the next interrupt when none is out.
SendsInterrupt(s) ==
    IF s.t.resetting \/ s.t.over \/ s.t.interrupt # 0 \/ s.t.interrupts = <<>> THEN s
    ELSE [s EXCEPT !.t.interrupt = Head(s.t.interrupts),
                   !.t.interrupts = Tail(@),
                   !.toR = Append(@, Pkt("INTERRUPT", Head(s.t.interrupts)))]

Holds(t) ==
    \/ t.unacknowledged # <<>> \/ t.unsent # <<>>
    \/ t.interrupt # 0 \/ t.interrupts # <<>>

\* ToR clears once it holds nothing, when L has cleared.
SaysGoodbye(s) ==
    IF ~s.t.goodbye \/ s.t.over \/ Holds(s.t) THEN s
    ELSE [s EXCEPT !.t.over = TRUE, !.toR = Append(@, Pkt("CLEAR", 0))]

\* FromL tells L whether there is room (tell_neighbors_of_room).
SaysRoom(s) ==
    LET busy == IF Len(s.t.unsent) >= W THEN TRUE
                ELSE IF s.t.unsent = <<>> THEN FALSE ELSE s.f.busy
    IN IF s.f.over \/ s.f.resetting \/ busy = s.f.busy \/ ~SaysRnr THEN s
       ELSE [s EXCEPT !.f.busy = busy, !.f.vl = s.f.vr,
                      !.toL = Append(@, Pkt(IF busy THEN "RNR" ELSE "RR", s.f.vr))]

ResetFromL(f) ==
    [f EXCEPT !.vr = 0, !.vl = 0, !.busy = FALSE, !.interrupt = 0]
DiscardUnsent(t) ==
    IF DiscardsUnsent THEN [t EXCEPT !.unsent = <<>>, !.interrupts = <<>>] ELSE t
ResetToR(t) ==
    [DiscardUnsent(t) EXCEPT !.va = 0, !.unacknowledged = <<>>, !.interrupt = 0]

\* ToR is reset because FromL was (reset_with_partner).
PassesResetOn(s) ==
    IF s.t.over \/ s.t.goodbye THEN s
    ELSE IF s.t.resetting THEN [s EXCEPT !.t = DiscardUnsent(@)]
    ELSE [s EXCEPT !.t = [ResetToR(@) EXCEPT !.resetting = TRUE],
                   !.toR = Append(@, Reset)]

\* FromL is reset because ToR was.
PassesResetBack(s) ==
    IF s.f.over \/ s.f.resetting THEN s
    ELSE [s EXCEPT !.f = [ResetFromL(@) EXCEPT !.resetting = TRUE],
                   !.toL = Append(@, Reset)]

\* A packet from L: what the step comes to, and whether it was at fault.
Good(s) == [s |-> s, fault |-> FALSE]
Bad(s) == [s |-> s, fault |-> TRUE]

DataFromL(p) ==
    IF p.x # fromL.vr THEN Bad(Now)
    ELSE LET vr == Next1(fromL.vr)
             full == Ahead(vr, fromL.vl) = W
             taken == [Now EXCEPT !.f.vr = vr, !.t.unsent = Append(@, p.item[1])]
         IN Good(IF full
                   THEN [taken EXCEPT !.f.vl = vr,
                                      !.toL = Append(@, Pkt(IF fromL.busy THEN "RNR" ELSE "RR", vr))]
                   ELSE taken)

InterruptFromL(p) ==
    IF fromL.interrupt # 0 THEN Bad(Now)
    ELSE Good([Now EXCEPT
                 !.f.interrupt = IF PassesConfirmation THEN p.x ELSE 0,
                 !.t.interrupts = Append(@, p.x),
                 !.toL = IF PassesConfirmation THEN @
                         ELSE Append(@, Pkt("INTERRUPT CONFIRMATION", p.x))])

PacketFromL(p) ==
    CASE fromL.over -> Good(Now)
      [] p.t = "CLEAR" ->
           Good([Now EXCEPT !.f.over = TRUE, !.t.goodbye = TRUE])
      [] p.t = "RESET" /\ fromL.resetting -> Good([Now EXCEPT !.f.resetting = FALSE])
      [] p.t = "RESET" /\ ~fromL.resetting ->
           Good(PassesResetOn([Now EXCEPT !.f = ResetFromL(@),
                                          !.toL = Append(@, ResetConfirmation)]))
      [] p.t = "RESET CONFIRMATION" ->
           IF fromL.resetting THEN Good([Now EXCEPT !.f.resetting = FALSE]) ELSE Bad(Now)
      [] p.t \in {"DATA", "INTERRUPT"} /\ fromL.resetting -> Good(Now)
      [] p.t = "DATA" /\ ~fromL.resetting -> DataFromL(p)
      [] p.t = "INTERRUPT" /\ ~fromL.resetting -> InterruptFromL(p)

RrFromR(p) ==
    LET n == Ahead(p.x, toR.va) IN
    IF n > Len(toR.unacknowledged) THEN Bad(Now)
    ELSE Good([Now EXCEPT !.t.va = p.x,
                          !.t.unacknowledged = SubSeq(@, n + 1, Len(@))])

ConfirmationFromR(p) ==
    IF toR.interrupt = 0 THEN Bad(Now)
    ELSE Good([Now EXCEPT
                 !.t.interrupt = 0,
                 !.f.interrupt = 0,
                 !.toL = IF fromL.interrupt = 0 \/ fromL.over THEN @
                         ELSE Append(@, Pkt("INTERRUPT CONFIRMATION", fromL.interrupt))])

PacketFromR(p) ==
    CASE toR.over -> Good(Now)
      [] p.t = "RESET" /\ toR.resetting -> Good([Now EXCEPT !.t.resetting = FALSE])
      [] p.t = "RESET" /\ ~toR.resetting ->
           Good(PassesResetBack([Now EXCEPT !.t = ResetToR(@),
                                            !.toR = Append(@, ResetConfirmation)]))
      [] p.t = "RESET CONFIRMATION" ->
           IF toR.resetting THEN Good([Now EXCEPT !.t.resetting = FALSE]) ELSE Bad(Now)
      [] p.t \in {"RR", "INTERRUPT CONFIRMATION"} /\ toR.resetting -> Good(Now)
      [] p.t = "RR" /\ ~toR.resetting -> RrFromR(p)
      [] p.t = "INTERRUPT CONFIRMATION" /\ ~toR.resetting -> ConfirmationFromR(p)

\* What a packet comes to, and then what this node sends for it: the next
\* interrupt, data, the goodbye, and whether there is room.  Each stage is
\* bound to its value by a set of one.  TLC evaluates an operator's
\* argument again at each use, and with the stages nested as arguments the
\* first was evaluated many times over for one step.
Does(result) ==
    \E taken \in {result} :
    \E interrupted \in {SendsInterrupt(taken.s)} :
    \E sent \in {SendsData(interrupted)} :
    \E parted \in {SaysGoodbye(sent)} :
    \E s \in {SaysRoom(parted)} :
        /\ fromL' = s.f
        /\ toR' = s.t
        /\ lIn' = lIn \o s.toL
        /\ rIn' = rIn \o s.toR
        /\ fault' = (fault \/ taken.fault)
        /\ UNCHANGED <<l, r, got, owed, confirmed, resets>>

ReadsFromL == lOut # <<>> /\ lOut' = Tail(lOut) /\ UNCHANGED rOut /\ Does(PacketFromL(Head(lOut)))
ReadsFromR == rOut # <<>> /\ rOut' = Tail(rOut) /\ UNCHANGED lOut /\ Does(PacketFromR(Head(rOut)))

\* The acknowledgment held back goes.
AcknowledgesL ==
    /\ ~fromL.over /\ ~fromL.resetting /\ fromL.vr # fromL.vl
    /\ fromL' = [fromL EXCEPT !.vl = fromL.vr]
    /\ lIn' = Append(lIn, Pkt(IF fromL.busy THEN "RNR" ELSE "RR", fromL.vr))
    /\ UNCHANGED <<l, r, toR, lOut, rOut, rIn, got, owed, confirmed, resets, fault>>

\* --- the end that sends -----------------------------------------------

LSends(p) == lOut' = Append(lOut, p) /\ UNCHANGED <<r, fromL, toR, lIn, rOut, rIn, got, confirmed, fault>>

\* A reset R started is on its way to L, and discards what L sends before
\* it arrives.
ResetComes == Reset \in Items(lIn) \cup Items(rOut)

LSendsData ==
    /\ ~l.resetting /\ ~l.cleared /\ ~l.stopped
    /\ l.next <= Messages /\ Ahead(l.vs, l.va) < W
    /\ LSends(Data(l.vs, [n |-> l.next, after |-> l.reset]))
    /\ l' = [l EXCEPT !.vs = Next1(@), !.next = @ + 1]
    /\ owed' = IF ResetComes THEN owed ELSE owed \cup {l.next}
    /\ UNCHANGED resets

LInterrupts ==
    /\ ~l.resetting /\ ~l.cleared /\ l.interrupt = 0 /\ l.nextInterrupt <= Interrupts
    /\ LSends(Pkt("INTERRUPT", l.nextInterrupt))
    /\ l' = [l EXCEPT !.interrupt = l.nextInterrupt, !.nextInterrupt = @ + 1]
    /\ UNCHANGED <<owed, resets>>

LClears ==
    /\ Clears /\ ~l.cleared
    /\ LSends(Pkt("CLEAR", 0))
    /\ l' = [l EXCEPT !.cleared = TRUE]
    /\ UNCHANGED <<owed, resets>>

ResetL(e) == [e EXCEPT !.va = 0, !.vs = 0, !.stopped = FALSE, !.interrupt = 0, !.reset = TRUE]

LResets ==
    /\ ~l.resetting /\ ~l.cleared /\ resets > 0
    /\ LSends(Reset)
    /\ l' = [ResetL(l) EXCEPT !.resetting = TRUE]
    /\ owed' = {}
    /\ resets' = resets - 1

LReads ==
    /\ lIn # <<>>
    /\ lIn' = Tail(lIn)
    /\ UNCHANGED <<r, fromL, toR, rOut, rIn, got, owed, confirmed, resets>>
    /\ LET p == Head(lIn) IN
       CASE l.cleared -> UNCHANGED <<l, lOut, fault>>
         [] p.t = "RESET" /\ ~l.cleared /\ l.resetting ->
              l' = [l EXCEPT !.resetting = FALSE] /\ UNCHANGED <<lOut, fault>>
         [] p.t = "RESET" /\ ~l.cleared /\ ~l.resetting ->
              /\ l' = ResetL(l)
              /\ lOut' = Append(lOut, ResetConfirmation)
              /\ UNCHANGED fault
         [] p.t = "RESET CONFIRMATION" /\ ~l.cleared ->
              /\ l' = [l EXCEPT !.resetting = FALSE]
              /\ fault' = (fault \/ ~l.resetting)
              /\ UNCHANGED lOut
         [] p.t \in {"RR", "RNR", "INTERRUPT CONFIRMATION"} /\ ~l.cleared /\ l.resetting ->
              UNCHANGED <<l, lOut, fault>>
         [] p.t \in {"RR", "RNR"} /\ ~l.cleared /\ ~l.resetting ->
              /\ l' = [l EXCEPT !.va = p.x, !.stopped = (p.t = "RNR")]
              /\ fault' = (fault \/ Ahead(p.x, l.va) > Ahead(l.vs, l.va))
              /\ UNCHANGED lOut
         [] p.t = "INTERRUPT CONFIRMATION" /\ ~l.cleared /\ ~l.resetting ->
              /\ l' = [l EXCEPT !.interrupt = 0]
              /\ fault' = (fault \/ l.interrupt # p.x)
              /\ UNCHANGED lOut

\* --- the end that takes -----------------------------------------------

ResetR(e) == [e EXCEPT !.vr = 0, !.vl = 0, !.reset = TRUE]

RResets ==
    /\ ~r.resetting /\ ~r.cleared /\ resets > 0
    /\ r' = [ResetR(r) EXCEPT !.resetting = TRUE]
    /\ rOut' = Append(rOut, Reset)
    /\ owed' = {}
    /\ resets' = resets - 1
    /\ UNCHANGED <<l, fromL, toR, lOut, lIn, rIn, got, confirmed, fault>>

RAcknowledges ==
    /\ ~r.resetting /\ ~r.cleared /\ r.vr # r.vl
    /\ r' = [r EXCEPT !.vl = r.vr]
    /\ rOut' = Append(rOut, Pkt("RR", r.vr))
    /\ UNCHANGED <<l, fromL, toR, lOut, lIn, rIn, got, owed, confirmed, resets, fault>>

RReads ==
    /\ rIn # <<>>
    /\ rIn' = Tail(rIn)
    /\ UNCHANGED <<l, fromL, toR, lOut, lIn, owed, resets>>
    /\ LET p == Head(rIn) IN
       CASE p.t = "CLEAR" ->
              r' = [r EXCEPT !.cleared = TRUE] /\ UNCHANGED <<rOut, got, confirmed, fault>>
         [] p.t = "RESET" /\ r.resetting ->
              r' = [r EXCEPT !.resetting = FALSE] /\ UNCHANGED <<rOut, got, confirmed, fault>>
         [] p.t = "RESET" /\ ~r.resetting ->
              /\ r' = ResetR(r)
              /\ rOut' = Append(rOut, ResetConfirmation)
              /\ UNCHANGED <<got, confirmed, fault>>
         [] p.t = "RESET CONFIRMATION" ->
              /\ r' = [r EXCEPT !.resetting = FALSE]
              /\ fault' = (fault \/ ~r.resetting)
              /\ UNCHANGED <<rOut, got, confirmed>>
         [] p.t \in {"DATA", "INTERRUPT"} /\ r.resetting ->
              UNCHANGED <<r, rOut, got, confirmed, fault>>
         [] p.t = "DATA" /\ ~r.resetting ->
              /\ r' = [r EXCEPT !.vr = Next1(@)]
              /\ got' = Append(got, [n |-> p.item[1].n, sentAfter |-> p.item[1].after,
                                     takenAfter |-> r.reset])
              /\ fault' = (fault \/ p.x # r.vr)
              /\ UNCHANGED <<rOut, confirmed>>
         [] p.t = "INTERRUPT" /\ ~r.resetting ->
              /\ rOut' = Append(rOut, Pkt("INTERRUPT CONFIRMATION", p.x))
              /\ confirmed' = confirmed \cup {p.x}
              /\ UNCHANGED <<r, got, fault>>

\* --- the whole --------------------------------------------------------

Next ==
    \/ ReadsFromL \/ ReadsFromR \/ AcknowledgesL
    \/ LSendsData \/ LInterrupts \/ LClears \/ LResets \/ LReads
    \/ RResets \/ RAcknowledges \/ RReads

\* What must go on happening: every packet sent is read and every
\* acknowledgment held back goes.  The ends start a bounded number of
\* things, and each comes to a bounded number of steps, so a behavior
\* stops changing in the end, and fairness says only that it does not stop
\* while one of these can happen.  One condition for all of them therefore
\* says the same as one for each, and gives TLC less to check.
Proceeds ==
    \/ ReadsFromL \/ ReadsFromR \/ AcknowledgesL
    \/ LReads \/ RReads \/ RAcknowledges

Spec == Init /\ [][Next]_vars /\ WF_vars(Proceeds)

\* --- what is checked --------------------------------------------------

Taken == {got[i].n : i \in 1..Len(got)}

TypeOK ==
    /\ fromL.vr \in 0..W /\ fromL.vl \in 0..W
    /\ toR.va \in 0..W /\ Len(toR.unacknowledged) <= W
    /\ Items(toR.unsent) \subseteq Item
    /\ Items(toR.unacknowledged) \subseteq Item
    /\ owed \subseteq 1..Messages
    /\ confirmed \subseteq 1..Interrupts
    /\ resets \in 0..Resets
    /\ fault \in BOOLEAN

\* No end and no half sees a packet its state has no place for: every half
\* numbers by itself, and stays in step with its own neighbor through every
\* reset.
InStep == ~fault

\* R has each message at most once and in order.
InOrder == \A i, j \in 1..Len(got) : i < j => got[i].n < got[j].n

\* Without a reset R has them all, up to the last it has.
NoneMissing ==
    (~l.reset /\ ~r.reset /\ resets = Resets) => \A i \in 1..Len(got) : got[i].n = i

\* X.25 4.5: what L sent before its reset R takes before its own or not at
\* all, and what L sent after, R takes after.
ResetSeparates == \A i \in 1..Len(got) : got[i].sentAfter = got[i].takenAfter

\* ToR holds at most a window and what L had in flight when it was told RNR.
HeldIsBounded == Len(toR.unsent) <= 2 * W

\* L has its interrupt confirmed only after R confirmed it.
ConfirmedByTheFarEnd ==
    \A i \in 1..Len(lIn) :
        lIn[i].t = "INTERRUPT CONFIRMATION" => lIn[i].x \in confirmed

\* When R is cleared it has everything L sent that no reset discarded.
ClearComesLast == r.cleared => owed \subseteq Taken

\* A message no reset excuses the loss of arrives, while R's end is there.
OwedArrives ==
    \A n \in 1..Messages : [](n \in owed => <>(n \in Taken \/ n \notin owed))

ResetsEnd ==
    /\ [](fromL.resetting => <>(~fromL.resetting \/ fromL.over))
    /\ [](toR.resetting => <>(~toR.resetting \/ toR.over))

ClearArrives == [](l.cleared => <>r.cleared)

====
