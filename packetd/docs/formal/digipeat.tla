---- MODULE digipeat ----
\* AX.25 digipeat routing decision model.
\*
\* Models the route_frame logic for a single AX.25 frame arriving
\* at the switch.  The frame has a destination, a digipeater path
\* (each entry has an ID and an H-bit), and arrives on an input port.
\*
\* The switch owns multiple ports, each with a set of station IDs.
\* The routing decision: consume consecutive hops that match our IDs
\* (setting H-bits), then either deliver locally or retransmit.
\*
\* To check: tlc -deadlock -config digipeat.cfg digipeat

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    NumPorts,       \* Number of ports (each has its own IDs)
    PathLen,        \* Length of the digipeater path
    NumIds          \* Total station IDs across all ports

ASSUME NumPorts >= 1
ASSUME PathLen >= 0
ASSUME NumIds >= 1

\* Port IDs: 1..NumPorts.  Station IDs: 1..NumIds.
Ports == 1..NumPorts
Ids == 1..NumIds

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    path,           \* Sequence of records: [id: Ids, h: BOOLEAN]
    dst,            \* Destination station ID
    id_to_port,     \* Function: Ids -> Ports (partial — only "our" IDs)
    our_ids,        \* Set of IDs we own (domain of id_to_port)
    input_port,     \* Port the frame arrived on
    output_port,    \* Tracks last consumed hop's port (for retransmit)
    digipeated,     \* TRUE if we consumed at least one hop
    done,           \* Routing decision complete
    delivered,      \* Frame delivered to local link
    retransmitted   \* Frame retransmitted on output_port

vars == <<path, dst, id_to_port, our_ids, input_port, output_port,
          digipeated, done, delivered, retransmitted>>

\* ================================================================
\* Helpers
\* ================================================================

\* Index of first unrepeated hop, or 0 if all repeated.
FirstUnrepeated ==
    LET unrep == {i \in 1..Len(path) : ~path[i].h}
    IN IF unrep = {} THEN 0 ELSE CHOOSE i \in unrep : \A j \in unrep : i <= j

\* All hops have H-bit set.
PathComplete == \A i \in 1..Len(path) : path[i].h

\* Destination is one of our station IDs.
DstIsOurs == dst \in our_ids

\* ================================================================
\* Init
\* ================================================================

\* Non-deterministic: any path, any dst, any port mapping.
\* The model checker explores all combinations.
Init ==
    /\ path \in [1..PathLen -> [id: Ids, h: BOOLEAN]]
    /\ dst \in Ids
    /\ id_to_port \in [Ids -> Ports]
    /\ our_ids \in SUBSET Ids
    /\ our_ids # {}
    /\ input_port \in Ports
    /\ output_port = input_port
    /\ digipeated = FALSE
    /\ done = FALSE
    /\ delivered = FALSE
    /\ retransmitted = FALSE

\* ================================================================
\* Actions
\* ================================================================

\* Consume the next unrepeated hop if it's ours.
\* This is one iteration of the `while digipeat()` loop.
ConsumeHop ==
    /\ ~done
    /\ FirstUnrepeated # 0
    /\ LET i == FirstUnrepeated
       IN
       /\ path[i].id \in our_ids
       /\ path' = [path EXCEPT ![i].h = TRUE]
       /\ output_port' = id_to_port[path[i].id]
       /\ digipeated' = TRUE
       /\ UNCHANGED <<dst, id_to_port, our_ids, input_port,
                       done, delivered, retransmitted>>

\* The next unrepeated hop is NOT ours (or no unrepeated hops).
\* Finalize: decide retransmit vs deliver.
CannotConsumeMore ==
    \/ FirstUnrepeated = 0
    \/ FirstUnrepeated > 0 /\ path[FirstUnrepeated].id \notin our_ids

Finalize ==
    /\ ~done
    /\ CannotConsumeMore
    /\ done' = TRUE
    /\ delivered' = (DstIsOurs /\ PathComplete)
    /\ retransmitted' = (digipeated /\ ~(DstIsOurs /\ PathComplete))
    /\ UNCHANGED <<path, dst, id_to_port, our_ids, input_port,
                    output_port, digipeated>>

Next == ConsumeHop \/ Finalize

\* ================================================================
\* Safety invariants
\* ================================================================

\* H-bits are monotonic: once set, never cleared.
HBitMonotonic ==
    \A i \in 1..Len(path) :
        path[i].h => path'[i].h

\* No frame is both delivered and retransmitted.
MutualExclusion ==
    ~(delivered /\ retransmitted)

\* If dst is ours and path is complete, frame must be delivered.
NoLostDelivery ==
    done => (DstIsOurs /\ PathComplete => delivered)

\* If delivered, no retransmission occurred.
NoSpuriousRetransmit ==
    delivered => ~retransmitted

\* If retransmitted, we must have digipeated at least one hop.
RetransmitImpliesDigipeat ==
    retransmitted => digipeated

\* Output port is always a valid port.
OutputPortValid ==
    output_port \in Ports

\* Once done, the decision is final.
DoneIsTerminal ==
    done => done'

SafetyInvariant ==
    /\ MutualExclusion
    /\ NoLostDelivery
    /\ NoSpuriousRetransmit
    /\ RetransmitImpliesDigipeat
    /\ OutputPortValid

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
