\* SPDX-License-Identifier: ISC
---- MODULE circuit_lifecycle ----
EXTENDS Integers, Sequences

CONSTANTS
    MaxCircuits,
    MaxWrite,
    MaxRead,
    Cap,
    UpCap,
    MaxFaults,
    BiasedGoodbye,
    GoodbyeWaits,
    CheckClosedOnSend,
    NotifyLoss,
    NotifyReset,
    ResetWaits,
    ReservedClose,
    KeepReasons,
    CloseKeepsNotices,
    ReadPastClose,
    DrainAfterClose,
    DiscDrains,
    DropCutsGoodbye,
    PlacedDropFirst,
    GoodbyeBounded

ASSUME MaxCircuits \in Nat \ {0}
ASSUME MaxWrite \in Nat \ {0}
ASSUME MaxRead \in Nat \ {0}
ASSUME Cap \in Nat \ {0}
ASSUME UpCap \in Nat \ {0}
ASSUME MaxFaults \in Nat
ASSUME \A f \in {BiasedGoodbye, GoodbyeWaits, CheckClosedOnSend, NotifyLoss,
                 NotifyReset, ResetWaits, ReservedClose, KeepReasons,
                 CloseKeepsNotices, ReadPastClose, DrainAfterClose, DiscDrains,
                 DropCutsGoodbye, PlacedDropFirst, GoodbyeBounded} : f \in BOOLEAN

C == 1..MaxCircuits

Closes == {"Normal", "Timeout", "LinkFailure", "EngineShutdown"}
Reasons == Closes \cup {"EngineFailure"}

Msg == [k : {"data", "reset", "loss"}] \cup [k : {"close"}, r : Closes]

VARIABLES
    eEpoch, nextId, listening, faults, placed,
    cst, sess, dir, cid, eEp, endedBy, ends,
    req, cancelled, byeOnWire, dropped, callDone,
    link, owed, win, stream, streamEnded, cut, eGone, goneSeen, gotBye,
    eReason, discBy, pendReset, pendLoss,
    written, farGot, farSent, readData, heardReset, heardLoss, unheard,
    resetOn, dataAfterClose

global == <<eEpoch, nextId, listening, faults, placed>>
client == <<cst, sess, dir, cid, eEp, endedBy, ends, req, cancelled, byeOnWire, dropped, callDone>>
engine == <<link, owed, win, stream, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
ghost == <<written, farGot, farSent, readData, heardReset, heardLoss, unheard, resetOn, dataAfterClose>>
vars == <<global, client, engine, ghost>>

closeVars == <<link, eReason, discBy, owed, win, pendReset, pendLoss, stream, streamEnded, cut>>

TypeOK ==
    /\ eEpoch \in 0..MaxFaults
    /\ nextId \in 1..(MaxCircuits + 1)
    /\ listening \in BOOLEAN
    /\ faults \in 0..MaxFaults
    /\ placed \in 0..MaxCircuits
    /\ cst \in [C -> {"none", "open", "failed", "dead"}]
    /\ sess \in [C -> {"none", "reading", "ended"}]
    /\ dir \in [C -> {"none", "in", "out"}]
    /\ cid \in [C -> 0..MaxCircuits]
    /\ eEp \in [C -> 0..MaxFaults]
    /\ endedBy \in [C -> {"none", "bye"} \cup Reasons]
    /\ ends \in [C -> 0..2]
    /\ req \in [C -> 0..Cap]
    /\ cancelled \in [C -> BOOLEAN]
    /\ byeOnWire \in [C -> BOOLEAN]
    /\ dropped \in [C -> BOOLEAN]
    /\ callDone \in [C -> BOOLEAN]
    /\ link \in [C -> {"none", "up", "goodbye", "closing", "down"}]
    /\ owed \in [C -> 0..MaxWrite]
    /\ win \in [C -> 0..Cap]
    /\ \A i \in C : stream[i] \in Seq(Msg)
    /\ streamEnded \in [C -> BOOLEAN]
    /\ cut \in [C -> {"none", "crash", "conn", "noclose"}]
    /\ eGone \in [C -> BOOLEAN]
    /\ goneSeen \in [C -> BOOLEAN]
    /\ gotBye \in [C -> BOOLEAN]
    /\ eReason \in [C -> {"none", "crash"} \cup Closes]
    /\ discBy \in [C -> {"none", "us", "far", "timeout", "failure", "shutdown", "crash"}]
    /\ pendReset \in [C -> BOOLEAN]
    /\ pendLoss \in [C -> BOOLEAN]
    /\ written \in [C -> 0..MaxWrite]
    /\ farGot \in [C -> 0..MaxWrite]
    /\ farSent \in [C -> 0..MaxRead]
    /\ readData \in [C -> 0..MaxRead]
    /\ heardReset \in [C -> BOOLEAN]
    /\ heardLoss \in [C -> BOOLEAN]
    /\ unheard \in [C -> BOOLEAN]
    /\ resetOn \in [C -> BOOLEAN]
    /\ dataAfterClose \in [C -> BOOLEAN]

Init ==
    /\ eEpoch = 0
    /\ nextId = 1
    /\ listening = FALSE
    /\ faults = 0
    /\ placed = 0
    /\ cst = [i \in C |-> "none"]
    /\ sess = [i \in C |-> "none"]
    /\ dir = [i \in C |-> "none"]
    /\ cid = [i \in C |-> 0]
    /\ eEp = [i \in C |-> 0]
    /\ endedBy = [i \in C |-> "none"]
    /\ ends = [i \in C |-> 0]
    /\ req = [i \in C |-> 0]
    /\ cancelled = [i \in C |-> FALSE]
    /\ byeOnWire = [i \in C |-> FALSE]
    /\ dropped = [i \in C |-> FALSE]
    /\ callDone = [i \in C |-> FALSE]
    /\ link = [i \in C |-> "none"]
    /\ owed = [i \in C |-> 0]
    /\ win = [i \in C |-> 0]
    /\ stream = [i \in C |-> <<>>]
    /\ streamEnded = [i \in C |-> FALSE]
    /\ cut = [i \in C |-> "none"]
    /\ eGone = [i \in C |-> FALSE]
    /\ goneSeen = [i \in C |-> FALSE]
    /\ gotBye = [i \in C |-> FALSE]
    /\ eReason = [i \in C |-> "none"]
    /\ discBy = [i \in C |-> "none"]
    /\ pendReset = [i \in C |-> FALSE]
    /\ pendLoss = [i \in C |-> FALSE]
    /\ written = [i \in C |-> 0]
    /\ farGot = [i \in C |-> 0]
    /\ farSent = [i \in C |-> 0]
    /\ readData = [i \in C |-> 0]
    /\ heardReset = [i \in C |-> FALSE]
    /\ heardLoss = [i \in C |-> FALSE]
    /\ unheard = [i \in C |-> FALSE]
    /\ resetOn = [i \in C |-> FALSE]
    /\ dataAfterClose = [i \in C |-> FALSE]

Live(i) == link[i] \in {"up", "goodbye", "closing"}

Room(i) == Len(stream[i]) < UpCap

Fits(i) == ReservedClose \/ Room(i)

Said(r) == IF KeepReasons THEN r ELSE "Normal"

Notes(i) ==
    IF CloseKeepsNotices
    THEN (IF pendReset[i] THEN <<[k |-> "reset"]>> ELSE <<>>)
         \o (IF pendLoss[i] THEN <<[k |-> "loss"]>> ELSE <<>>)
    ELSE <<>>

Handed(i) ==
    LET n == IF win[i] < UpCap - Len(stream[i]) THEN win[i] ELSE UpCap - Len(stream[i])
    IN [m \in 1..n |-> [k |-> "data"]]

CloseAll(S, r, by, keepWin, hand) ==
    /\ link' = [j \in C |-> IF j \in S THEN "down" ELSE link[j]]
    /\ eReason' = [j \in C |-> IF j \in S THEN r ELSE eReason[j]]
    /\ discBy' = [j \in C |-> IF j \in S THEN by ELSE discBy[j]]
    /\ owed' = [j \in C |-> IF j \in S THEN 0 ELSE owed[j]]
    /\ win' = [j \in C |-> IF j \in S /\ ~keepWin THEN 0 ELSE win[j]]
    /\ pendReset' = [j \in C |-> IF j \in S THEN FALSE ELSE pendReset[j]]
    /\ pendLoss' = [j \in C |-> IF j \in S THEN FALSE ELSE pendLoss[j]]
    /\ stream' = [j \in C |->
                    IF j \in S /\ ~eGone[j] /\ Fits(j)
                    THEN stream[j] \o (IF hand THEN Handed(j) ELSE <<>>) \o Notes(j) \o <<[k |-> "close", r |-> Said(r)]>>
                    ELSE stream[j]]
    /\ streamEnded' = [j \in C |-> IF j \in S THEN TRUE ELSE streamEnded[j]]
    /\ cut' = [j \in C |->
                 IF j \in S /\ ~eGone[j] /\ ~Fits(j) THEN "noclose" ELSE cut[j]]

Close(i, r, by) == CloseAll({i}, r, by, FALSE, FALSE)

Forget(i) ==
    IF placed # 0 /\ cid[placed] = cid[i] THEN 0 ELSE placed

EndCall(i) ==
    IF PlacedDropFirst /\ dir[i] = "out"
    THEN /\ placed' = Forget(i)
         /\ callDone' = [callDone EXCEPT ![i] = TRUE]
    ELSE UNCHANGED <<placed, callDone>>

SlotFree(i) ==
    /\ cst[i] = "none"
    /\ \A k \in 1..(i - 1) :
         /\ cst[k] # "none"
         /\ (cst[k] \in {"failed", "dead"} \/ sess[k] = "ended")

Open(i, d) ==
    /\ SlotFree(i)
    /\ nextId <= MaxCircuits
    /\ cst' = [cst EXCEPT ![i] = "open"]
    /\ sess' = [sess EXCEPT ![i] = "reading"]
    /\ dir' = [dir EXCEPT ![i] = d]
    /\ cid' = [cid EXCEPT ![i] = nextId]
    /\ eEp' = [eEp EXCEPT ![i] = eEpoch]
    /\ nextId' = nextId + 1
    /\ link' = [link EXCEPT ![i] = "up"]

Listen ==
    /\ ~listening
    /\ listening' = TRUE
    /\ UNCHANGED <<eEpoch, nextId, faults, placed, client, engine, ghost>>

Dial(i) ==
    /\ Open(i, "out")
    /\ placed' = i
    /\ UNCHANGED <<eEpoch, listening, faults>>
    /\ UNCHANGED <<endedBy, ends, req, cancelled, byeOnWire, dropped, callDone>>
    /\ UNCHANGED <<owed, win, stream, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED ghost

Accept(i) ==
    /\ listening
    /\ Open(i, "in")
    /\ UNCHANGED <<eEpoch, listening, faults, placed>>
    /\ UNCHANGED <<endedBy, ends, req, cancelled, byeOnWire, dropped, callDone>>
    /\ UNCHANGED <<owed, win, stream, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED ghost

Fail(i) ==
    /\ SlotFree(i)
    /\ cst' = [cst EXCEPT ![i] = "failed"]
    /\ UNCHANGED <<global, sess, dir, cid, eEp, endedBy, ends, req, cancelled, byeOnWire, dropped, callDone, engine, ghost>>

SessionWrites(i) ==
    /\ cst[i] = "open"
    /\ \/ sess[i] = "reading"
       \/ ~CheckClosedOnSend /\ endedBy[i] = "bye"
    /\ written[i] < MaxWrite
    /\ req[i] < Cap
    /\ written' = [written EXCEPT ![i] = @ + 1]
    /\ req' = [req EXCEPT ![i] = @ + 1]
    /\ UNCHANGED <<global, cst, sess, dir, cid, eEp, endedBy, ends, cancelled, byeOnWire, dropped, callDone>>
    /\ UNCHANGED engine
    /\ UNCHANGED <<farGot, farSent, readData, heardReset, heardLoss, unheard, resetOn, dataAfterClose>>

ClientForward(i) ==
    /\ cst[i] = "open"
    /\ req[i] > 0
    /\ ~byeOnWire[i]
    /\ req' = [req EXCEPT ![i] = @ - 1]
    /\ owed' = IF link[i] = "up" /\ ~eGone[i] THEN [owed EXCEPT ![i] = @ + 1] ELSE owed
    /\ UNCHANGED <<global, cst, sess, dir, cid, eEp, endedBy, ends, cancelled, byeOnWire, dropped, callDone>>
    /\ UNCHANGED <<link, win, stream, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED ghost

SessionHangsUp(i) ==
    /\ cst[i] = "open"
    /\ sess[i] = "reading"
    /\ endedBy[i] = "none"
    /\ sess' = [sess EXCEPT ![i] = "ended"]
    /\ endedBy' = [endedBy EXCEPT ![i] = "bye"]
    /\ ends' = [ends EXCEPT ![i] = @ + 1]
    /\ cancelled' = [cancelled EXCEPT ![i] = TRUE]
    /\ EndCall(i)
    /\ UNCHANGED <<eEpoch, nextId, listening, faults, cst, dir, cid, eEp, req, byeOnWire, dropped>>
    /\ UNCHANGED engine
    /\ UNCHANGED ghost

ClientEmitBye(i) ==
    /\ cst[i] = "open"
    /\ cancelled[i]
    /\ ~byeOnWire[i]
    /\ ~eGone[i]
    /\ BiasedGoodbye => req[i] = 0
    /\ byeOnWire' = [byeOnWire EXCEPT ![i] = TRUE]
    /\ req' = [req EXCEPT ![i] = 0]
    /\ UNCHANGED <<global, cst, sess, dir, cid, eEp, endedBy, ends, cancelled, dropped, callDone>>
    /\ UNCHANGED engine
    /\ UNCHANGED ghost

ClientDrops(i) ==
    /\ cst[i] = "open"
    /\ byeOnWire[i]
    /\ ~dropped[i]
    /\ dropped' = [dropped EXCEPT ![i] = TRUE]
    /\ eGone' = [eGone EXCEPT ![i] = TRUE]
    /\ UNCHANGED <<global, cst, sess, dir, cid, eEp, endedBy, ends, req, cancelled, byeOnWire, callDone>>
    /\ UNCHANGED <<link, owed, win, stream, streamEnded, cut, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED ghost

ReadOne(i) ==
    LET m == Head(stream[i]) IN
    /\ stream' = [stream EXCEPT ![i] = Tail(@)]
    /\ readData' = IF m.k = "data" THEN [readData EXCEPT ![i] = @ + 1] ELSE readData
    /\ heardReset' = IF m.k = "reset" THEN [heardReset EXCEPT ![i] = TRUE] ELSE heardReset
    /\ unheard' = IF m.k = "reset" THEN [unheard EXCEPT ![i] = FALSE] ELSE unheard
    /\ heardLoss' = IF m.k = "loss" THEN [heardLoss EXCEPT ![i] = TRUE] ELSE heardLoss
    /\ IF m.k = "close"
       THEN /\ ends' = [ends EXCEPT ![i] = @ + 1]
            /\ endedBy' = [endedBy EXCEPT ![i] = IF @ = "none" THEN m.r ELSE @]
            /\ IF ReadPastClose
               THEN UNCHANGED <<sess, placed, callDone>>
               ELSE /\ sess' = [sess EXCEPT ![i] = "ended"]
                    /\ EndCall(i)
       ELSE UNCHANGED <<ends, endedBy, sess, placed, callDone>>

ClientReads(i) ==
    /\ cst[i] = "open"
    /\ sess[i] = "reading"
    /\ stream[i] # <<>>
    /\ ReadOne(i)
    /\ UNCHANGED <<eEpoch, nextId, listening, faults, cst, dir, cid, eEp, req, cancelled, byeOnWire, dropped>>
    /\ UNCHANGED <<link, owed, win, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED <<written, farGot, farSent, resetOn, dataAfterClose>>

ClientReadsEnd(i) ==
    /\ cst[i] = "open"
    /\ sess[i] = "reading"
    /\ stream[i] = <<>>
    /\ streamEnded[i]
    /\ sess' = [sess EXCEPT ![i] = "ended"]
    /\ ends' = [ends EXCEPT ![i] = @ + 1]
    /\ endedBy' = [endedBy EXCEPT ![i] = IF @ = "none" THEN "EngineFailure" ELSE @]
    /\ EndCall(i)
    /\ UNCHANGED <<eEpoch, nextId, listening, faults, cst, dir, cid, eEp, req, cancelled, byeOnWire, dropped>>
    /\ UNCHANGED engine
    /\ UNCHANGED ghost

LateCallEnded(i) ==
    /\ ~PlacedDropFirst
    /\ dir[i] = "out"
    /\ sess[i] = "ended"
    /\ ~callDone[i]
    /\ placed' = Forget(i)
    /\ callDone' = [callDone EXCEPT ![i] = TRUE]
    /\ UNCHANGED <<eEpoch, nextId, listening, faults, cst, sess, dir, cid, eEp, endedBy, ends, req, cancelled, byeOnWire, dropped>>
    /\ UNCHANGED engine
    /\ UNCHANGED ghost

EngineGetsBye(i) ==
    /\ byeOnWire[i]
    /\ ~gotBye[i]
    /\ gotBye' = [gotBye EXCEPT ![i] = TRUE]
    /\ CASE link[i] = "up" /\ GoodbyeWaits ->
              /\ link' = [link EXCEPT ![i] = "goodbye"]
              /\ UNCHANGED <<eReason, discBy, owed, win, pendReset, pendLoss, stream, streamEnded, cut>>
         [] link[i] = "up" ->
              Close(i, "Normal", "us")
         [] link[i] = "closing" ->
              Close(i, "Normal", "far")
         [] OTHER ->
              UNCHANGED closeVars
    /\ UNCHANGED <<global, client, eGone, goneSeen>>
    /\ UNCHANGED ghost

LinkGoodbye(i) ==
    /\ link[i] = "goodbye"
    /\ owed[i] = 0
    /\ Close(i, "Normal", "us")
    /\ UNCHANGED <<global, client, eGone, goneSeen, gotBye>>
    /\ UNCHANGED ghost

SessionGone(i) ==
    /\ eGone[i]
    /\ ~goneSeen[i]
    /\ Live(i)
    /\ DropCutsGoodbye \/ ~byeOnWire[i] \/ gotBye[i]
    /\ goneSeen' = [goneSeen EXCEPT ![i] = TRUE]
    /\ IF gotBye[i] /\ ~DropCutsGoodbye
       THEN UNCHANGED closeVars
       ELSE Close(i, "Normal", "us")
    /\ UNCHANGED <<global, client, eGone, gotBye>>
    /\ UNCHANGED ghost

FarAcks(i) ==
    /\ link[i] \in {"up", "goodbye"}
    /\ owed[i] > 0
    /\ owed' = [owed EXCEPT ![i] = @ - 1]
    /\ farGot' = [farGot EXCEPT ![i] = @ + 1]
    /\ UNCHANGED <<global, client>>
    /\ UNCHANGED <<link, win, stream, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED <<written, farSent, readData, heardReset, heardLoss, unheard, resetOn, dataAfterClose>>

Direct(i) ==
    /\ Room(i)
    /\ ~eGone[i]
    /\ win[i] = 0
    /\ ~pendReset[i]
    /\ ~pendLoss[i]

FarSends(i) ==
    /\ link[i] \in {"up", "goodbye"}
    /\ farSent[i] < MaxRead
    /\ win[i] < Cap
    /\ farSent' = [farSent EXCEPT ![i] = @ + 1]
    /\ IF Direct(i)
       THEN /\ stream' = [stream EXCEPT ![i] = Append(@, [k |-> "data"])]
            /\ UNCHANGED win
       ELSE /\ win' = [win EXCEPT ![i] = @ + 1]
            /\ UNCHANGED stream
    /\ UNCHANGED <<global, client>>
    /\ UNCHANGED <<link, owed, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED <<written, farGot, readData, heardReset, heardLoss, unheard, resetOn, dataAfterClose>>

EngineLoses(i) ==
    /\ faults < MaxFaults
    /\ link[i] \in {"up", "goodbye"}
    /\ farSent[i] < MaxRead
    /\ faults' = faults + 1
    /\ farSent' = [farSent EXCEPT ![i] = @ + 1]
    /\ IF NotifyLoss /\ Direct(i)
       THEN /\ stream' = [stream EXCEPT ![i] = Append(@, [k |-> "loss"])]
            /\ UNCHANGED pendLoss
       ELSE /\ pendLoss' = IF NotifyLoss THEN [pendLoss EXCEPT ![i] = TRUE] ELSE pendLoss
            /\ UNCHANGED stream
    /\ UNCHANGED <<eEpoch, nextId, listening, placed, client>>
    /\ UNCHANGED <<link, owed, win, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendReset>>
    /\ UNCHANGED <<written, farGot, readData, heardReset, heardLoss, unheard, resetOn, dataAfterClose>>

FarResets(i) ==
    /\ faults < MaxFaults
    /\ link[i] \in {"up", "goodbye"}
    /\ faults' = faults + 1
    /\ owed' = [owed EXCEPT ![i] = 0]
    /\ win' = [win EXCEPT ![i] = 0]
    /\ resetOn' = [resetOn EXCEPT ![i] = TRUE]
    /\ unheard' = [unheard EXCEPT ![i] = TRUE]
    /\ IF ~NotifyReset
       THEN UNCHANGED <<pendReset, stream>>
       ELSE IF Room(i) /\ ~eGone[i]
            THEN /\ stream' = [stream EXCEPT ![i] = Append(@, [k |-> "reset"])]
                 /\ UNCHANGED pendReset
            ELSE /\ pendReset' = IF ResetWaits THEN [pendReset EXCEPT ![i] = TRUE] ELSE pendReset
                 /\ UNCHANGED stream
    /\ UNCHANGED <<eEpoch, nextId, listening, placed, client>>
    /\ UNCHANGED <<link, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy, pendLoss>>
    /\ UNCHANGED <<written, farGot, farSent, readData, heardReset, heardLoss, dataAfterClose>>

Deliver(i) ==
    /\ \/ Live(i)
       \/ DrainAfterClose /\ link[i] = "down" /\ eReason[i] # "crash"
    /\ ~eGone[i]
    /\ Room(i)
    /\ \/ pendReset[i]
       \/ pendLoss[i]
       \/ win[i] > 0
    /\ CASE pendReset[i] ->
              /\ stream' = [stream EXCEPT ![i] = Append(@, [k |-> "reset"])]
              /\ pendReset' = [pendReset EXCEPT ![i] = FALSE]
              /\ UNCHANGED <<pendLoss, win, dataAfterClose>>
         [] pendLoss[i] ->
              /\ stream' = [stream EXCEPT ![i] = Append(@, [k |-> "loss"])]
              /\ pendLoss' = [pendLoss EXCEPT ![i] = FALSE]
              /\ UNCHANGED <<pendReset, win, dataAfterClose>>
         [] OTHER ->
              /\ stream' = [stream EXCEPT ![i] = Append(@, [k |-> "data"])]
              /\ win' = [win EXCEPT ![i] = @ - 1]
              /\ dataAfterClose' = [dataAfterClose EXCEPT ![i] = @ \/ streamEnded[i]]
              /\ UNCHANGED <<pendReset, pendLoss>>
    /\ UNCHANGED <<global, client>>
    /\ UNCHANGED <<link, owed, streamEnded, cut, eGone, goneSeen, gotBye, eReason, discBy>>
    /\ UNCHANGED <<written, farGot, farSent, readData, heardReset, heardLoss, unheard, resetOn>>

FarDisconnects(i) ==
    /\ link[i] \in {"up", "goodbye"}
    /\ IF DiscDrains /\ ~DrainAfterClose
       THEN /\ link' = [link EXCEPT ![i] = "closing"]
            /\ owed' = [owed EXCEPT ![i] = 0]
            /\ discBy' = [discBy EXCEPT ![i] = "far"]
            /\ UNCHANGED <<eReason, win, pendReset, pendLoss, stream, streamEnded, cut>>
       ELSE CloseAll({i}, "Normal", "far", DrainAfterClose, ~DrainAfterClose)
    /\ UNCHANGED <<global, client, eGone, goneSeen, gotBye>>
    /\ UNCHANGED ghost

SayClosed(i) ==
    /\ link[i] = "closing"
    /\ \/ eGone[i]
       \/ gotBye[i]
       \/ win[i] = 0 /\ ~pendReset[i] /\ ~pendLoss[i]
    /\ Close(i, "Normal", "far")
    /\ UNCHANGED <<global, client, eGone, goneSeen, gotBye>>
    /\ UNCHANGED ghost

Timeout(i) ==
    /\ owed[i] > 0
    /\ \/ link[i] = "up"
       \/ link[i] = "goodbye" /\ GoodbyeBounded
    /\ Close(i, "Timeout", "timeout")
    /\ UNCHANGED <<global, client, eGone, goneSeen, gotBye>>
    /\ UNCHANGED ghost

LinkFails(i) ==
    /\ faults < MaxFaults
    /\ link[i] \in {"up", "goodbye"}
    /\ faults' = faults + 1
    /\ Close(i, "LinkFailure", "failure")
    /\ UNCHANGED <<eEpoch, nextId, listening, placed, client, eGone, goneSeen, gotBye>>
    /\ UNCHANGED ghost

EngineStops ==
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ eEpoch' = eEpoch + 1
    /\ nextId' = 1
    /\ listening' = FALSE
    /\ CloseAll({j \in C : Live(j)}, "EngineShutdown", "shutdown", FALSE, FALSE)
    /\ UNCHANGED <<placed, client, eGone, goneSeen, gotBye>>
    /\ UNCHANGED ghost

EngineCrash ==
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ eEpoch' = eEpoch + 1
    /\ nextId' = 1
    /\ listening' = FALSE
    /\ LET S == {j \in C : Live(j)} IN
       /\ link' = [j \in C |-> IF j \in S THEN "down" ELSE link[j]]
       /\ eReason' = [j \in C |-> IF j \in S THEN "crash" ELSE eReason[j]]
       /\ discBy' = [j \in C |-> IF j \in S THEN "crash" ELSE discBy[j]]
       /\ owed' = [j \in C |-> IF j \in S THEN 0 ELSE owed[j]]
       /\ win' = [j \in C |-> IF j \in S THEN 0 ELSE win[j]]
       /\ pendReset' = [j \in C |-> IF j \in S THEN FALSE ELSE pendReset[j]]
       /\ pendLoss' = [j \in C |-> IF j \in S THEN FALSE ELSE pendLoss[j]]
       /\ cut' = [j \in C |-> IF j \in S /\ ~streamEnded[j] THEN "crash" ELSE cut[j]]
       /\ streamEnded' = [j \in C |-> IF j \in S THEN TRUE ELSE streamEnded[j]]
    /\ UNCHANGED <<placed, client, stream, eGone, goneSeen, gotBye>>
    /\ UNCHANGED ghost

ConnectionDrops ==
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ listening' = FALSE
    /\ LET S == {j \in C : cst[j] = "open"} IN
       /\ eGone' = [j \in C |-> IF j \in S THEN TRUE ELSE eGone[j]]
       /\ cut' = [j \in C |-> IF j \in S /\ ~streamEnded[j] THEN "conn" ELSE cut[j]]
       /\ streamEnded' = [j \in C |-> IF j \in S THEN TRUE ELSE streamEnded[j]]
    /\ UNCHANGED <<eEpoch, nextId, placed, client>>
    /\ UNCHANGED <<link, owed, win, stream, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED ghost

ClientCrash ==
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ listening' = FALSE
    /\ placed' = 0
    /\ LET S == {j \in C : cst[j] = "open"} IN
       /\ cst' = [j \in C |-> IF j \in S THEN "dead" ELSE cst[j]]
       /\ req' = [j \in C |-> IF j \in S THEN 0 ELSE req[j]]
       /\ eGone' = [j \in C |-> IF j \in S THEN TRUE ELSE eGone[j]]
    /\ UNCHANGED <<eEpoch, nextId, sess, dir, cid, eEp, endedBy, ends, cancelled, byeOnWire, dropped, callDone>>
    /\ UNCHANGED <<link, owed, win, stream, streamEnded, cut, goneSeen, gotBye, eReason, discBy, pendReset, pendLoss>>
    /\ UNCHANGED ghost

Fair(i) ==
    \/ ClientForward(i)
    \/ ClientEmitBye(i)
    \/ SessionHangsUp(i)
    \/ ClientReads(i)
    \/ ClientReadsEnd(i)
    \/ EngineGetsBye(i)
    \/ LinkGoodbye(i)
    \/ SessionGone(i)
    \/ Deliver(i)
    \/ SayClosed(i)
    \/ Timeout(i)

Unfair(i) ==
    \/ Dial(i)
    \/ Accept(i)
    \/ Fail(i)
    \/ SessionWrites(i)
    \/ ClientDrops(i)
    \/ LateCallEnded(i)
    \/ FarAcks(i)
    \/ FarSends(i)
    \/ EngineLoses(i)
    \/ FarResets(i)
    \/ FarDisconnects(i)
    \/ LinkFails(i)

Next ==
    \/ Listen
    \/ EngineStops
    \/ EngineCrash
    \/ ConnectionDrops
    \/ ClientCrash
    \/ \E i \in C : Fair(i) \/ Unfair(i)

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ \A i \in C :
         /\ WF_vars(ClientForward(i))
         /\ WF_vars(ClientEmitBye(i))
         /\ WF_vars(SessionHangsUp(i))
         /\ WF_vars(ClientReads(i))
         /\ WF_vars(ClientReadsEnd(i))
         /\ WF_vars(EngineGetsBye(i))
         /\ WF_vars(LinkGoodbye(i))
         /\ WF_vars(SessionGone(i))
         /\ WF_vars(Deliver(i))
         /\ WF_vars(SayClosed(i))
         /\ WF_vars(Timeout(i))

EndsOnce == \A i \in C : ends[i] <= 1

NoDataAfterClosed == \A i \in C : ~dataAfterClose[i]

GoodbyeLosesNothing ==
    \A i \in C :
        (byeOnWire[i] /\ link[i] = "down" /\ discBy[i] = "us" /\ ~resetOn[i])
            => farGot[i] = written[i]

NothingLostUnsaid ==
    \A i \in C :
        (endedBy[i] = "Normal" /\ ~heardReset[i] /\ ~heardLoss[i])
            => readData[i] = farSent[i]

BothSidesAgree ==
    \A i \in C :
        /\ endedBy[i] = "EngineFailure" => cut[i] \in {"crash", "conn"}
        /\ endedBy[i] \in Closes => endedBy[i] = eReason[i]

IdsNeverConfused ==
    /\ \A i, j \in C :
         (i # j /\ cst[i] \in {"open", "dead"} /\ cst[j] \in {"open", "dead"} /\ eEp[i] = eEp[j])
             => cid[i] # cid[j]
    /\ \A i \in C :
         (dir[i] = "out" /\ cst[i] = "open" /\ sess[i] = "reading") => placed = i

ResetHeard ==
    \A i \in C : endedBy[i] \in Closes => ~unheard[i]

SafetyInvariant ==
    /\ TypeOK
    /\ EndsOnce
    /\ NoDataAfterClosed
    /\ GoodbyeLosesNothing
    /\ NothingLostUnsaid
    /\ BothSidesAgree
    /\ IdsNeverConfused
    /\ ResetHeard

EveryCircuitEnds ==
    \A i \in C :
        (cst[i] = "open")
            ~> ((cst[i] = "dead" \/ sess[i] = "ended") /\ link[i] \in {"none", "down"})

====
