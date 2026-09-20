---- MODULE ax25_collision ----
\* Two stations calling each other at once, over a channel that loses.
\*
\* ax25_negotiation models one station's negotiation against an
\* unconstrained peer, which cannot say what a collision costs: the
\* peer there is not running the state machine.  Here both stations
\* are, so the question the audit asks (ukza-7fy.9.31) can be put to
\* the model instead of argued.
\*
\* Matches protocol/src/ax25/state.rs and link.rs: on_connect_request,
\* and on_peer_same, on_peer_other, on_ua, on_dm, on_t1_expired on
\* SabmSent and SabmeSent (Asking<Sabm> and Asking<Sabme>); on_sabm /
\* on_sabme (Disconnected),
\* on_sabm_while_connected, Connected::on_peer_dm.  The code says with
\* two types what this says with the state AwaitingConnection and the
\* variable attempt: which request is out.  Both stations are Auto, which is what two
\* ukza are, so SABME goes first and SABM follows a fallback.  XID is
\* ax25_negotiation's subject and is left to it: what matters here is
\* that a reset happens, not what it destroys.
\*
\* Policy names the behaviour under test when a station in
\* AwaitingConnection hears the peer's SABM(E) at the modulus it asked
\* for.  All three answer it with UA, per the SDL:
\*
\*   "Sdl"        our request stays out and T1 sends it again.  This is
\*                the code today.
\*   "Adopt"      the request we answered is the link: connect at once
\*                and stop retransmitting ours.  What LinBPQ appears
\*                to do, and what the audit suggested.
\*   "AdoptOnT1"  our request stays out, and T1 takes the request we
\*                answered as the link instead of sending ours again.
\*
\* Policy says nothing about a collision at another modulus, section
\* 6.3.6.2 leaving no choice there: sent and received the same, both
\* send UA and enter the indicated state, and different, both enter the
\* disconnected state and send DM.  So a station that asked for 128 and
\* is asked for 8 answers DM and gives up its own request, under every
\* policy.
\*
\* Counters make the cost visible: t1s is every T1 expiry, resets is
\* every SABM(E) that arrived at a connected station, losses is every
\* frame the channel dropped.
\*
\* What the model said, at MaxRetries 3, SabmeMaxRetries 2,
\* MaxEvents 14, MaxAir 2:
\*
\*                                        Sdl   Adopt  AdoptOnT1
\*   both up, no T1, no reset              yes    yes     yes
\*   a reset is reachable                  yes    yes     yes
\*   a reset with nothing lost             yes    yes     yes
\*   a reset with nothing lost and no T1   no     no      no
\*   after a loss, both up with no T1      no     yes     no
\*   after a loss, up with no T1, no reset no     yes     no
\*
\* So adopting is the only one that recovers a lost SABM(E) without a
\* T1, and it invents no reset: under all three, every reset follows
\* a loss or a T1.  That is what decided ukza-7fy.9.31 in favour of
\* Adopt.
\*
\* Raising MaxAir to 3 breaks AgreeOnModulus under all three, by a
\* hazard that is none of their doing: a UA left over from an attempt
\* that gave up completes a later SABM(E), and the ends run at
\* different moduli.  That is ukza-7fy.13, and MaxDelay and StaleGuard
\* are what the model gained to answer it.
\*
\* MaxDelay is how many T1 expiries a frame may outlive before the
\* channel is out of the question: every expiry ages what is in
\* flight, and a frame at MaxDelay can only be lost.  0 is a channel
\* that may hold a frame for ever, which is what the model had.
\*
\* StaleGuard is the guard the bug proposed, put to the model rather
\* than argued: a station refuses an answer to a request it abandoned
\* -- one a fallback or a give-up left unanswered -- and asks again at
\* once, since a peer that came up on the request we abandoned is
\* reset by the request we do want.  The doubt is discharged by the
\* next T1 expiry, T1 being longer than the round trip.
\*
\* At MaxRetries 3, SabmeMaxRetries 2, MaxEvents 18, MaxAir 3, Policy
\* Adopt, AgreeOnModulus says:
\*
\*   MaxDelay      0    2    3    4    5
\*   guard off    no    no   no   no   no
\*   guard on     no    no   no   no   no
\*
\* The guard changes nothing, so it does not earn a place in the code.
\* Nor does the channel: bounding how long it holds a frame bought
\* agreement at MaxDelay 2 while a mismatched collision left our own
\* request outstanding, and buys nothing once section 6.3.6.2 is
\* obeyed.  Two stations that asked each other for different things
\* both enter the disconnected state, and a station there may call
\* again at a modulus whose earlier answer is still in the channel:
\* the fallback's stale UA completes the new request, and the ends run
\* at different widths one round trip later.  Agreement is not an
\* invariant at any delay, which is why NoFrameIsReadAtTheWrongWidth
\* is the one this module ends on.
\*
\* Fallback is that fallback, made a knob so this module keeps the
\* evidence for taking it out of the code.  FALSE is negotiating before
\* the connection is made: what the XID exchange settled is what the
\* station asks for, it asks for one thing only, and no second modulus
\* is ever in the session for a stale answer to complete.  At
\* MaxRetries 2, SabmeMaxRetries 1, MaxEvents 18, MaxAir 3, MaxDelay 3,
\* Policy Adopt, with the guard off, confirmation off and an N(R) we
\* cannot account for let by -- every knob at its least helpful --
\* SafetyInvariant and NoFrameIsReadAtTheWrongWidth both hold
\* (ax25_collision_negotiated.cfg, ukza-uug).  So it is not the guard,
\* not the channel and not confirming the modulus that closes this.  It
\* is not asking two questions.
\*
\* All of which is downstream of the fallback, which no edition of the
\* specification prescribes.  Agreement is mutual and positive there:
\* the UA to a SABME is acceptance of modulo 128 (4.3.3.2).  Opening
\* with SABME and falling back to SABM is what puts two moduli in one
\* session for a stale answer to choose between, and it is what this
\* module has in it because it is what the code does.
\*
\* When to negotiate is not the contradiction it first looks like.
\* 1998 says parameter negotiation occurs at any time; 2017 says only
\* before the connection is made, which reads against appendix C5.3
\* until one takes it to mean before the connection is in use rather
\* than before the UA.  On that reading the XID after the UA and before
\* any data is within it, which is what the code and Direwolf do, and
\* LinBPQ's XID before its SABM is the unusual one (owner, 2026-09-09).
\*
\* A duplicate is not an inconsistency.  A UA on a link that is already
\* the answer to a request is reported, error C being exactly
\* "unexpected UA in states 3, 4 or 5" in both editions, and nothing
\* else follows from it: the link is not renumbered and nothing is
\* established twice.  This module said error C where the code said
\* nothing at all, and the code was the one that was wrong.
\*
\* What the code does instead, since no guard closes it: a station does
\* not trust the modulus its SABM(E) settled until a sequenced frame
\* from the far end reads at it, or the XID exchange says so.  Until
\* then an N(R) outside the window is not tolerated, which is what a
\* mod-8 peer's frame looks like on a mod-128 link.
\*
\* Data, shown, misread, Confirm and Tolerant are what let this module
\* say whether that works.  A station with a link may send a sequenced
\* frame, written at the modulus its own link runs; the far end reads
\* it at the modulus its link runs, and taking one written at another
\* is the harm.  Confirm was the code's rule until negotiating first
\* made it unnecessary, and is kept here as the record of what was
\* tried: the negotiated configuration has it FALSE.  Tolerant is
\* whether an
\* N(R) it cannot account for is let by once the modulus is settled,
\* which LinBPQ needs.  NoFrameIsReadAtTheWrongWidth is the invariant
\* AgreeOnModulus cannot be, at MaxRetries 2, SabmeMaxRetries 1,
\* MaxEvents 18, MaxAir 3, MaxDelay 3, Policy Adopt:
\*
\*   Confirm  Tolerant   no frame read at the wrong width
\*   off      on         no
\*   on       on         no
\*   on       off        yes
\*
\* So confirming closes the hazard this bug named, where a station
\* comes up alone and the first thing it hears is written at another
\* width.  What it does not close is a peer whose modulus moves after
\* the confirmation: a stale SABM we abandoned arrives at the far end
\* and resets it, we never hear that, and our confirmation is now of
\* something that has changed.  The counterexample is that and nothing
\* else.  The residue is exactly what is let by: with nothing let by
\* the invariant holds, so the price of tolerating an N(R) we cannot
\* account for is stated here rather than guessed at (ukza-gbq).
\*
\* It is not only an answer that goes stale: a station that abandons a SABME and
\* falls back to SABM leaves the SABME on the air, and a station with
\* no link takes it -- correctly, that being how every connection
\* starts -- and comes up at 128 while the sender is at 8.  Nothing
\* the receiver knows tells a request its sender has given up on from
\* one it still wants, and AX.25 gives a U frame no identifier and a
\* connection no incarnation number.  So no guard at either end closes
\* this; what closes it is confirming the modulus after coming up, at
\* the cost of an exchange on every connection, which is what
\* ukza-7fy.13 now holds.
\*
\* To check: tlc -deadlock -config ax25_collision_sdl.cfg ax25_collision
\*           (and the adopt, adopt_on_t1, timely, stale, unconfirmed,
\*           confirmed, strict and negotiated configs; sdl, adopt,
\*           adopt_on_t1, strict and negotiated hold, and the other four
\*           are the counterexamples this header reads.  The first eight
\*           all set Fallback TRUE: they are what the code did, kept as
\*           the evidence for what it does now.)

EXTENDS Integers, Sequences

CONSTANTS
    MaxRetries,         \* N2: attempts before giving up
    SabmeMaxRetries,    \* unanswered SABMEs before falling back to SABM
    MaxEvents,          \* bound on total events, for a finite model
    MaxAir,             \* frames one station may have in flight
    MaxDelay,           \* T1 expiries a frame in flight may outlive, 0 for
                        \* a channel that may hold one for ever
    StaleGuard,         \* whether a station refuses an answer to a request
                        \* it abandoned, a guard this refuted
    Confirm,            \* whether a station reads a sequenced frame at the
                        \* modulus its link runs before it trusts one
    Tolerant,           \* whether an N(R) it cannot account for is let by on
                        \* a link whose modulus is settled, as LinBPQ needs
    Fallback,           \* whether a station that gives up on SABME asks with
                        \* SABM instead, which is what puts two moduli in one
                        \* session; FALSE is negotiating before connecting
    Policy

Policies == {"Sdl", "Adopt", "AdoptOnT1"}

ASSUME MaxRetries >= 1
ASSUME SabmeMaxRetries >= 1
ASSUME MaxEvents >= 1
ASSUME MaxAir >= 1
ASSUME MaxDelay >= 0
ASSUME StaleGuard \in BOOLEAN
ASSUME Confirm \in BOOLEAN
ASSUME Tolerant \in BOOLEAN
ASSUME Fallback \in BOOLEAN
ASSUME Policy \in Policies

Stations == {"A", "B"}
Moduli == {8, 128}
States == {"Disconnected", "AwaitingConnection", "Connected"}
Kinds == {"Sabm", "Ua", "Dm", "Data"}
Frames == [kind: Kinds, m: Moduli, age: 0..MaxDelay]

VARIABLES
    state,      \* per station: link state
    attempt,    \* per station: modulus of the SABM(E) out, in AwaitingConnection
    modulus,    \* per station: the link's modulus, in Connected
    agreed,     \* per station: the modulus the far end agreed to
    retries,    \* per station: T1 retries of the outstanding SABM(E)
    fell_back,  \* per station: a SABME was given up on
    answered,   \* per station: modulus of a peer SABM(E) we answered with UA, 0 for none
    shown,      \* per station: a sequenced frame has been read at the modulus
                \* this link runs, so the far end is known to be at it
    misread,    \* sequenced frames taken at a width they were not written at
    doubt,      \* per station: a request of ours went unanswered and we stopped
                \* standing behind it, so an answer may still arrive for it
    air,        \* per station: what it has sent and the far end has not taken, in order
    resets,     \* SABM(E)s that arrived at a connected station
    t1s,        \* T1 expiries
    losses,     \* frames the channel dropped
    events

vars == <<state, attempt, modulus, agreed, retries, fell_back, answered, doubt,
          shown, air, resets, t1s, losses, misread, events>>

Other(x) == IF x = "A" THEN "B" ELSE "A"

Sabm(m) == [kind |-> "Sabm", m |-> m, age |-> 0]
Ua(m) == [kind |-> "Ua", m |-> m, age |-> 0]
Dm(m) == [kind |-> "Dm", m |-> m, age |-> 0]

\* A sequenced frame, written at the modulus the sender's link runs.
\* What it is read as depends on the modulus the far end's link runs,
\* which is the whole point: an I-frame written at one width and read
\* at another is the harm a stale request or answer leads to.
Data(m) == [kind |-> "Data", m |-> m, age |-> 0]

\* A T1 expiry ages everything in flight.  A frame at MaxDelay has
\* outlived what the channel may hold it for and can only be lost,
\* which is what lets the model say how long an answer must survive
\* for a station to take it for one it is waiting on.
Older(f) == IF f.age < MaxDelay THEN [f EXCEPT !.age = @ + 1] ELSE f
Aged(a) == [y \in Stations |-> [i \in 1..Len(a[y]) |-> Older(a[y][i])]]
Timely(f) == MaxDelay = 0 \/ f.age < MaxDelay

Init ==
    /\ state = [x \in Stations |-> "Disconnected"]
    /\ attempt = [x \in Stations |-> 128]
    /\ modulus = [x \in Stations |-> 8]
    /\ agreed = [x \in Stations |-> 8]
    /\ retries = [x \in Stations |-> 0]
    /\ fell_back = [x \in Stations |-> FALSE]
    /\ answered = [x \in Stations |-> 0]
    /\ doubt = [x \in Stations |-> FALSE]
    /\ shown = [x \in Stations |-> FALSE]
    /\ misread = 0
    /\ air = [x \in Stations |-> << >>]
    /\ resets = 0
    /\ t1s = 0
    /\ losses = 0
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* on_connect_request: SABME first, both stations being Auto.
Call(x) ==
    /\ state[x] = "Disconnected"
    /\ Len(air[x]) < MaxAir
    /\ Tick
    /\ state' = [state EXCEPT ![x] = "AwaitingConnection"]
    /\ attempt' = [attempt EXCEPT ![x] = 128]
    /\ retries' = [retries EXCEPT ![x] = 0]
    /\ fell_back' = [fell_back EXCEPT ![x] = FALSE]
    /\ answered' = [answered EXCEPT ![x] = 0]
    /\ air' = [air EXCEPT ![x] = Append(@, Sabm(128))]
    /\ shown' = [shown EXCEPT ![x] = FALSE]
    \* doubt is not cleared here: a request abandoned before this call
    \* may still be answered, which is what the guard is about.
    /\ UNCHANGED <<modulus, agreed, doubt, resets, t1s, losses, misread>>

\* The channel drops what a station sent.
Lose(x) ==
    /\ Len(air[x]) > 0
    /\ Tick
    /\ air' = [air EXCEPT ![x] = Tail(@)]
    /\ losses' = losses + 1
    /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back, answered, doubt,
                   shown, resets, t1s, misread>>

\* A station with a link sends on it, at the modulus its own link runs.
Send(x) ==
    /\ state[x] = "Connected"
    /\ Len(air[x]) < MaxAir
    /\ Tick
    /\ air' = [air EXCEPT ![x] = Append(@, Data(modulus[x]))]
    /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back, answered, doubt,
                   shown, resets, t1s, losses, misread>>

\* The far end takes the oldest frame in flight.
Deliver(x) ==
    LET y == Other(x)
        f == Head(air[x])
        taken == [air EXCEPT ![x] = Tail(@)]
        answer(g) == [taken EXCEPT ![y] = Append(@, g)]
    IN
    /\ Len(air[x]) > 0
    /\ Timely(f)
    /\ Tick
    /\ \/ \* on_sabm / on_sabme: a station with no link takes the request.
          /\ state[y] = "Disconnected" /\ f.kind = "Sabm"
          /\ Len(air[y]) < MaxAir
          /\ state' = [state EXCEPT ![y] = "Connected"]
          /\ modulus' = [modulus EXCEPT ![y] = f.m]
          /\ agreed' = [agreed EXCEPT ![y] = f.m]
          /\ air' = answer(Ua(f.m))
          /\ doubt' = [doubt EXCEPT ![y] = FALSE]
          /\ shown' = [shown EXCEPT ![y] = FALSE]
          /\ UNCHANGED <<attempt, retries, fell_back, answered, resets, t1s, losses,
                         misread>>
       \/ \* An answer to a request this station no longer has.
          /\ state[y] = "Disconnected" /\ f.kind \in {"Ua", "Dm"}
          /\ air' = taken
          /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back,
                         answered, doubt, resets, t1s, losses>>
          /\ UNCHANGED <<shown, misread>>
       \/ \* on_peer_same, the peer asking at the modulus we asked for: UA, and what
          \* becomes of our own request is the Policy's answer.
          /\ state[y] = "AwaitingConnection" /\ f.kind = "Sabm" /\ f.m = attempt[y]
          /\ Len(air[y]) < MaxAir
          /\ answered' = [answered EXCEPT ![y] = f.m]
          /\ air' = answer(Ua(f.m))
          /\ IF Policy = "Adopt"
             THEN /\ state' = [state EXCEPT ![y] = "Connected"]
                  /\ modulus' = [modulus EXCEPT ![y] = f.m]
                  /\ agreed' = [agreed EXCEPT ![y] = f.m]
                  /\ doubt' = [doubt EXCEPT ![y] = FALSE]
             ELSE UNCHANGED <<state, modulus, agreed, doubt>>
          /\ shown' =
              IF Policy = "Adopt" THEN [shown EXCEPT ![y] = FALSE] ELSE shown
          /\ UNCHANGED <<attempt, retries, fell_back, resets, t1s, losses, misread>>
       \/ \* on_peer_other, the peer asking at another modulus: section 6.3.6.2 has both
          \* ends enter the disconnected state and send DM, so our own
          \* request goes with it.  An answer to it may still arrive,
          \* which is what doubt records.
          /\ state[y] = "AwaitingConnection" /\ f.kind = "Sabm" /\ f.m # attempt[y]
          /\ Len(air[y]) < MaxAir
          /\ air' = answer(Dm(f.m))
          /\ state' = [state EXCEPT ![y] = "Disconnected"]
          /\ doubt' = [doubt EXCEPT ![y] = TRUE]
          /\ UNCHANGED <<attempt, modulus, agreed, retries, fell_back,
                         answered, resets, t1s, losses>>
          /\ UNCHANGED <<shown, misread>>
       \/ \* An answer to a request we abandoned says nothing about what
          \* the peer is doing now, and AX.25 gives a U frame no
          \* identifier to tell one from the answer we wait on.  The
          \* guard discards it and asks again at once: a peer that came
          \* up on the request we abandoned is reset by the request we
          \* do want, and so ends at the modulus we ask for.
          /\ state[y] = "AwaitingConnection" /\ f.kind \in {"Ua", "Dm"}
          /\ StaleGuard /\ doubt[y]
          /\ Len(air[y]) < MaxAir
          /\ air' = [taken EXCEPT ![y] = Append(@, Sabm(attempt[y]))]
          /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back,
                         answered, doubt, resets, t1s, losses>>
          /\ UNCHANGED <<shown, misread>>
       \/ \* on_ua: our request was taken.
          /\ state[y] = "AwaitingConnection" /\ f.kind = "Ua" /\ f.m = attempt[y]
          /\ ~(StaleGuard /\ doubt[y])
          /\ state' = [state EXCEPT ![y] = "Connected"]
          /\ modulus' = [modulus EXCEPT ![y] = attempt[y]]
          /\ agreed' = [agreed EXCEPT ![y] = attempt[y]]
          /\ air' = taken
          /\ doubt' = [doubt EXCEPT ![y] = FALSE]
          /\ shown' = [shown EXCEPT ![y] = FALSE]
          /\ UNCHANGED <<attempt, retries, fell_back, answered, resets, t1s, losses,
                         misread>>
       \/ \* A UA for something else: nothing to do with the request out.
          /\ state[y] = "AwaitingConnection" /\ f.kind = "Ua" /\ f.m # attempt[y]
          /\ ~(StaleGuard /\ doubt[y])
          /\ air' = taken
          /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back,
                         answered, doubt, resets, t1s, losses>>
          /\ UNCHANGED <<shown, misread>>
       \/ \* on_dm: a refused SABME falls back to SABM, a refused SABM gives up.
          /\ state[y] = "AwaitingConnection" /\ f.kind = "Dm"
          /\ ~(StaleGuard /\ doubt[y])
          /\ IF Fallback /\ attempt[y] = 128
             THEN /\ attempt' = [attempt EXCEPT ![y] = 8]
                  /\ retries' = [retries EXCEPT ![y] = 0]
                  /\ fell_back' = [fell_back EXCEPT ![y] = TRUE]
                  /\ doubt' = [doubt EXCEPT ![y] = retries[y] > 0]
                  /\ UNCHANGED state
             ELSE /\ state' = [state EXCEPT ![y] = "Disconnected"]
                  /\ doubt' = [doubt EXCEPT ![y] = retries[y] > 0]
                  /\ UNCHANGED <<attempt, retries, fell_back>>
          /\ air' = taken
          /\ UNCHANGED <<modulus, agreed, answered, shown, resets, t1s, losses, misread>>
       \/ \* on_sabm_while_connected: the link starts over at the
          \* modulus asked for, and is answered UA.
          /\ state[y] = "Connected" /\ f.kind = "Sabm"
          /\ Len(air[y]) < MaxAir
          /\ modulus' = [modulus EXCEPT ![y] = f.m]
          /\ agreed' = [agreed EXCEPT ![y] = f.m]
          /\ air' = answer(Ua(f.m))
          /\ resets' = resets + 1
          /\ shown' = [shown EXCEPT ![y] = FALSE]
          /\ UNCHANGED <<state, attempt, retries, fell_back, answered, doubt, t1s, losses,
                         misread>>
       \/ \* An unexpected UA on a link that is up: error C, reported
          \* and nothing else.  A packet-switched network duplicates
          \* and reorders, so the link is not renumbered and nothing is
          \* established that is established already, which is what
          \* takes JNOS2 into the firestorm its own lapb.c describes.
          /\ state[y] = "Connected" /\ f.kind = "Ua"
          /\ air' = taken
          /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back,
                         answered, doubt, shown, resets, t1s, losses, misread>>
       \/ \* Connected::on_peer_dm: the link comes down.
          /\ state[y] = "Connected" /\ f.kind = "Dm"
          /\ state' = [state EXCEPT ![y] = "Disconnected"]
          /\ air' = taken
          /\ UNCHANGED <<attempt, modulus, agreed, retries, fell_back, answered, doubt,
                         shown, resets, t1s, losses, misread>>
       \/ \* A sequenced frame at the modulus this link runs: read, and
          \* the far end is known to be at it from here on.
          /\ state[y] = "Connected" /\ f.kind = "Data" /\ f.m = modulus[y]
          /\ air' = taken
          /\ shown' = [shown EXCEPT ![y] = TRUE]
          /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back, answered,
                         doubt, resets, t1s, losses, misread>>
       \/ \* A sequenced frame at another modulus, which is the harm a
          \* stale request or answer leads to.  Confirm refuses it while
          \* the far end has not been shown to be at this modulus, which
          \* is what not tolerating an impossible N(R) comes to; without
          \* that it is taken, and taken at the wrong width.
          /\ state[y] = "Connected" /\ f.kind = "Data" /\ f.m # modulus[y]
          /\ air' = taken
          \* Seen for what it is when nothing is let by, or while the
          \* far end has not been shown to be at this modulus; taken
          \* otherwise, which is the harm.
          /\ IF ~Tolerant \/ (Confirm /\ ~shown[y])
             THEN UNCHANGED misread
             ELSE misread' = misread + 1
          /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back, answered,
                         doubt, shown, resets, t1s, losses>>
       \/ \* A sequenced frame for a station with no link: nothing takes it.
          /\ state[y] # "Connected" /\ f.kind = "Data"
          /\ air' = taken
          /\ UNCHANGED <<state, attempt, modulus, agreed, retries, fell_back, answered,
                         doubt, shown, resets, t1s, losses, misread>>

\* on_t1_expired in AwaitingConnection: give up at N2, fall back to
\* SABM after SabmeMaxRetries unanswered SABMEs, or send the same
\* request again.  Under AdoptOnT1 a station that has answered the
\* peer's request takes that as the link instead.
\*
\* Every T1 expiry ages what is in flight, and doubt moves with the
\* request: a fallback and a give-up both leave a request of ours
\* unanswered and no longer asked for, and the next expiry discharges
\* the doubt, T1 being longer than the round trip.
T1(x) ==
    /\ state[x] = "AwaitingConnection"
    /\ Tick
    /\ t1s' = t1s + 1
    /\ IF Policy = "AdoptOnT1" /\ answered[x] # 0
       THEN /\ state' = [state EXCEPT ![x] = "Connected"]
            /\ modulus' = [modulus EXCEPT ![x] = answered[x]]
            /\ agreed' = [agreed EXCEPT ![x] = answered[x]]
            /\ doubt' = [doubt EXCEPT ![x] = FALSE]
            /\ air' = Aged(air)
            /\ UNCHANGED <<attempt, retries, fell_back, answered>>
       ELSE IF retries[x] >= MaxRetries
       THEN /\ state' = [state EXCEPT ![x] = "Disconnected"]
            /\ doubt' = [doubt EXCEPT ![x] = TRUE]
            /\ air' = Aged(air)
            /\ UNCHANGED <<attempt, modulus, agreed, retries, fell_back, answered>>
       ELSE IF Fallback /\ attempt[x] = 128 /\ retries[x] >= SabmeMaxRetries
       THEN /\ attempt' = [attempt EXCEPT ![x] = 8]
            /\ retries' = [retries EXCEPT ![x] = 0]
            /\ fell_back' = [fell_back EXCEPT ![x] = TRUE]
            /\ doubt' = [doubt EXCEPT ![x] = TRUE]
            /\ Len(air[x]) < MaxAir
            /\ air' = [Aged(air) EXCEPT ![x] = Append(@, Sabm(8))]
            /\ UNCHANGED <<state, modulus, agreed, answered>>
       ELSE /\ retries' = [retries EXCEPT ![x] = retries[x] + 1]
            /\ doubt' = [doubt EXCEPT ![x] = FALSE]
            /\ Len(air[x]) < MaxAir
            /\ air' = [Aged(air) EXCEPT ![x] = Append(@, Sabm(attempt[x]))]
            /\ UNCHANGED <<state, attempt, modulus, agreed, fell_back, answered>>
    /\ shown' =
        IF Policy = "AdoptOnT1" /\ answered[x] # 0
        THEN [shown EXCEPT ![x] = FALSE]
        ELSE shown
    /\ UNCHANGED <<resets, losses, misread>>

Next ==
    \E x \in Stations :
        \/ Call(x)
        \/ Send(x)
        \/ Lose(x)
        \/ Deliver(x)
        \/ T1(x)

Spec == Init /\ [][Next]_vars

\* ================================================================
\* Safety
\* ================================================================

TypeOK ==
    /\ state \in [Stations -> States]
    /\ attempt \in [Stations -> Moduli]
    /\ modulus \in [Stations -> Moduli]
    /\ agreed \in [Stations -> Moduli]
    /\ retries \in [Stations -> 0..MaxRetries]
    /\ fell_back \in [Stations -> BOOLEAN]
    /\ answered \in [Stations -> {0} \cup Moduli]
    /\ doubt \in [Stations -> BOOLEAN]
    /\ shown \in [Stations -> BOOLEAN]
    /\ misread \in 0..MaxEvents
    /\ resets \in 0..MaxEvents
    /\ t1s \in 0..MaxEvents
    /\ losses \in 0..MaxEvents

BothUp == state["A"] = "Connected" /\ state["B"] = "Connected"

\* Neither station runs at a modulus the far end did not agree to.
ConnectedAtTheAgreedModulus ==
    \A x \in Stations : state[x] = "Connected" => modulus[x] = agreed[x]

\* Two stations that are both up are up at the same modulus.  A
\* collision that left them disagreeing would put an I-frame's control
\* field at one width on the air and read it at another.
AgreeOnModulus == BothUp => modulus["A"] = modulus["B"]

\* Refuted by the model, and worth keeping refuted: a station that
\* answered the peer's request with UA has not necessarily asked for
\* that modulus any more.  Answer B's SABME with UA, then fall back to
\* SABM after two unanswered SABMEs of our own, and what we answered
\* is 128 while what we ask is 8.  Anything that adopts what it
\* answered adopts a modulus its own outstanding request contradicts,
\* which is why AgreeOnModulus is the invariant that decides this.
AnsweredWhatWeAsked ==
    \A x \in Stations : answered[x] # 0 => answered[x] = attempt[x]

\* The harm, and the invariant that is achievable where AgreeOnModulus
\* is not: whatever the two ends believe, neither takes a sequenced
\* frame at a width it was not written at.
NoFrameIsReadAtTheWrongWidth == misread = 0

SafetyInvariant ==
    /\ TypeOK
    /\ ConnectedAtTheAgreedModulus
    /\ AgreeOnModulus

\* ================================================================
\* Questions, asked as invariants that a reachable answer breaks
\* ================================================================

\* Can the pair come up with no T1 expiry and no reset?
IdealIsUnreachable == ~(BothUp /\ t1s = 0 /\ resets = 0)

\* Can a reset happen at all?
NoResetHappens == resets = 0

\* Can a reset happen when the channel lost nothing?  This is the
\* cost of adopting a request whose answer is still on the air: our
\* own request arrives at a station that is already up.
NoResetWithoutLoss == ~(BothUp /\ losses = 0 /\ resets > 0)

\* Can the pair come up with no T1 expiry after the channel lost
\* something?  This is what adopting is meant to buy.
NoRecoveryWithoutT1 == ~(BothUp /\ losses > 0 /\ t1s = 0)

\* Can the pair come up after a loss without any reset?
NoRecoveryWithoutReset == ~(BothUp /\ losses > 0 /\ resets = 0)

\* Can a reset happen with nothing lost and no T1 expiry?  This
\* separates a reset that only a retransmission can cause from one
\* that adopting a request causes on its own.
NoResetWithoutLossOrT1 == ~(BothUp /\ losses = 0 /\ t1s = 0 /\ resets > 0)

\* Can the pair come up after a loss with neither a T1 expiry nor a
\* reset?  This is what adopting would have to buy to be worth it.
NoQuietRecovery == ~(BothUp /\ losses > 0 /\ t1s = 0 /\ resets = 0)

====
