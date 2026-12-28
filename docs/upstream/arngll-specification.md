# Security of relayed frames: two changes, and some questions

**Version:** `n6drc-arngll.md`, dated 2021-06-23.

urf, which implements the protocol, departs from the text in two places, both
about secured frames that go through a relay.  This says what they are and why,
and then asks some questions about relays, acknowledgments and beacons.

In the examples N6DRC sends to N6NFI through the relay VK3XX.

## A relay passes a frame on unaltered but for `D`

The text calls a relay "a station that will digitally repeat a packet".  In urf,
a relay sets the `D` bit in the `FCF` and changes nothing else.  The security
header, the payload and the MIC are those of N6DRC, and VK3XX needs no key.  As
written, two definitions stand in the way of this.

**The MIC is computed with `D` as 0.**  "*a* data and *m* data" says of the
fields that "these fields are used as they appear in the packet", and `D` is a
bit of the `FCF`.  The MIC that N6DRC computed with `D` clear would not check once
VK3XX had set `D`.  In urf, the sender and the receiver both compute the MIC with
`D` taken as 0, whatever it is in the packet.  The other bits of the `FCF`, `R`
among them, are used as they appear.

**With `KIM` 0, the key is that of `SRCADDR` and `DSTADDR`.**  The table gives
`SRCADDR` and `RLYADDR` for `R=1;D=0`, and `RLYADDR` and `DSTADDR` for `R=1;D=1`.
A frame that is passed on unaltered has one MIC under one key, so it cannot be
under both.  In urf, the key is the one that N6DRC and N6NFI share, with or
without a relay.

Frames without a relay keep the format and the MIC that they have now.

A relay that sealed the frame again, as the table suggests, would have to use a
counter of its own.  The text would then need two more changes:

- The nonce is `FULL_SRCADDR`, `SCF` and `FCNT`.  With N6DRC's address and VK3XX's
  counter in it, it can be the same as the nonce of one of N6DRC's own frames
  under a shared index key, and RFC 7253 (section 5.1) requires that a nonce is
  not used twice with one key.
- The receiver would have to compare the counter with VK3XX's, but `RLYADDR` is
  not in *a* data.  A recorded frame with another `RLYADDR` still opens, and would
  be compared with another station's counter, or with none.

With one seal, both the counter and the address in the nonce are N6DRC's, and
neither problem exists.

`RLYADDR` could also be added to *a* data, since a relay does not change it.
Without that, somebody who changes it in a recorded frame cannot have the frame
taken again, but can misdirect an answer that goes back through the relay.  urf
does not do this.

## Questions: acknowledgments through a relay

Suppose that N6DRC sends a frame to N6NFI through VK3XX with the ACK bit set.
The text says that a relay will "digitally repeat a packet", and it gives the
retry mechanism, but it does not say how the two work together.  For each
question we say what packetd does now.

1. **Does VK3XX leave the ACK bit set in the frame that it sends on?**
   packetd's relay does.

2. **Does VK3XX itself acknowledge the frame from N6DRC?**  "ACK packets are
   sent immediately in response to unicast packets which have the ACK bit set"
   could be read that way.  But if VK3XX does, and N6NFI does not hear the
   relayed frame, N6DRC stops trying and nobody has the frame but the relay.
   packetd's relay sends no Ack of its own.  N6NFI acknowledges the relayed
   frame, with N6NFI in `SRCADDR`.

3. **Who sends again when the frame is lost between VK3XX and N6NFI?**
   packetd's relay waits for N6NFI's Ack and retries as it would for a frame of
   its own.  When its tries run out, it drops the frame.  A secured frame has the
   same counter in each of these tries.  If only the Ack was lost, N6NFI has to
   drop the second copy as a replay.  packetd acknowledges it again, if it
   acknowledged the first, and does not deliver it.

4. **May an Ack be relayed?**  N6DRC may not be able to hear N6NFI.  The text
   does not forbid relaying an Ack, but an Ack leaves out the second octet of
   the `FCF`, so it has no `R` or `D` bit and no `RLYADDR`, and cannot ask for a
   relay or say that it has been through one.  packetd's relay repeats the Ack
   that it was waiting for, once and unchanged.

5. **How does N6DRC recognize that Ack?**  The ACS is calculated from "the
   contents of the packet being acknowledged", which is the relayed frame, with
   `D` set.  packetd's source calculates the ACS of its own frame with `D` set and
   waits for an Ack from N6NFI with that ACS.  This works only if a relay changes
   nothing else.

6. **How long does N6DRC wait?**  "Exact timing requirements are TBD".
   packetd's source waits long enough for the relay to finish all of its tries,
   so that the two do not retry at the same time.

## Questions: what does a relay send on?

1. **Does a relay send on every type of frame?**  The description of `RLYADDR`
   speaks of "the frame" and of "packets" and names no type.  packetd's relay
   sends on beacons and MAC commands as well as data.

2. **May a relay add its `TSA` to a beacon?**  The description of `TSA` says
   that it "may be appended by a relay".  In a secured beacon that would make the
   MIC fail.  packetd's relay does not add it.

3. **Does a relay leave `NETID` out if it was missing?**  A missing `NETID` in an
   unsecured, broadcast beacon request asks all networks.  If the relay wrote its
   own `NETID` there, the request would ask only one.  packetd's relay leaves the
   field as it came.

4. **Does a station answer a beacon request through the relay that it came
   through?**  A station that has no counter for N6DRC, and has heard it only
   through VK3XX, cannot expect N6DRC to hear a request that it sends directly.
   packetd sends the request through VK3XX, and answers one to a single station
   through the relay that it came through.  It answers a request to all nodes
   directly.

## Question: is an Ack meant to be unauthenticated?

An Ack has no security header, so it proves nothing about who sent it.  Anybody
who hears a secured frame can calculate its ACS and send an Ack in N6NFI's name,
and N6DRC stops retrying a frame that N6NFI may not have.  packetd takes an Ack
only as a reason to stop retrying.  If that is what is meant, "Security
Considerations" could say so.

## Question: how does a receiver recognize a retry?

An Ack can be lost.  The sender then sends the frame again, and the receiver
has it twice:

1. N6DRC sends a frame to N6NFI with the ACK bit set.
2. N6NFI receives it and sends an Ack, which N6DRC does not hear.
3. N6DRC sends the frame again, and N6NFI receives it again.

The text does not say what N6NFI should do with the second copy, and the frame
does not help it.  Without security, a retry has the same octets as a new
frame with the same content.  With security, N6DRC's retry is sealed with a
new counter, or it would be dropped as a replay, and so it looks like any
other new frame.  A relay that hears a retry cannot recognize it either, and
sends it on again.

packetd accepts both copies, unless they are a relay's tries of one secured
frame, which have one counter (question 3 above).  A station that hears a frame
on its way to a relay and again from the relay can tell the two apart by the `D`
bit, and packetd takes only the second.  The text could say that too.

802.15.4 has a sequence number in each frame for this purpose, and the Ack
repeats it.  Is a duplicate meant to be left to the protocol above?  If so, a
sentence saying that a frame may be delivered more than once would settle it.
If not, a one-octet sequence number that a retry and a relay both leave
unchanged would let the receiver acknowledge the second copy and drop it.

---

Internal references: urf-knn.68.542, .543, .544, .546, .559.  Draft, not sent.
