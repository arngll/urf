# Relayed frames: the relay address is not authenticated, and the nonce can repeat

**Version:** `n6drc-arngll.md`, dated 2021-06-23.

This describes two faults in the security suite, both in frames that go
through a relay, and then asks some questions about acknowledgments.  We found
them while implementing the protocol.  One change to two definitions would
close both faults.

In the examples N6DRC sends to N6NFI through the relay VK3XX, and all three
stations hold the same key, named by index (`KIM` 1).

## The relay address can be changed

"*a* data and *m* data" lists what the MIC covers: `FCF`, `NETID`, `DSTADDR`,
`SRCADDR`, `SCF` and `PAYLOAD`.  `RLYADDR` is not in the list, so a station
without the key can put another address there and the MIC still checks.  (The
new address has to be as long as the old one, because `RLYLN` is in the
`FCF`.)

This matters because a receiver compares the frame counter with "the peer
frame counter".  The counter in a relayed frame is the relay's, since the
relay is the station that sent the frame, so the receiver has to keep it under
the relay's address.  A frame can then be replayed:

1. VK3XX sends on a frame from N6DRC to N6NFI, with `D` set and counter 500.
   N6NFI accepts it and expects 501 or more from VK3XX.
2. A third station has recorded the frame.  It sends it again with `RLYADDR`
   changed to VK3YY.  Everything else is the same.
3. The MIC checks.  N6NFI has no counter for VK3YY, so there is nothing to
   compare 500 with.  If it accepts a first frame from a station it does not
   know, it accepts the payload a second time.

The third station can repeat this with as many addresses as it likes.  With
`KIM` 0 it does not work, because the key is then found by the relay's
address.

A receiver can protect itself in part by accepting nothing from a station whose
counter it has not learned with a beacon request, which packetd does and the
text does not ask for.  This stops an address that belongs to nobody.  It does
not stop the address of another real station that holds the key and whose
counter is below 500.  The receiver then accepts the payload a second time, and
expects 501 from that station too, whose own next frames it drops as replays.

## A relay can repeat a nonce

"Nonce" defines the nonce as `FULL_SRCADDR`, `SCF` and `FCNT`.  A relay does
not change `SRCADDR`, but it seals the frame again, because the `D` bit in the
`FCF` has changed, and it uses a counter of its own.  Two stations then seal
frames with the same source address, each with its own counter:

1. N6DRC seals a frame of its own with counter 500.  The nonce is
   (N6DRC, `SCF`, 500).
2. VK3XX, whose counter happens to stand at 500, relays some other frame from
   N6DRC.  The nonce is again (N6DRC, `SCF`, 500), under the same key.

Each station has kept the rule that a counter value is never used twice.  The
rule does not help, because the key is shared and the nonce does not say whose
counter it is.  Two relays that serve the same source repeat each other's
nonces in the same way.

RFC 7253 (section 5.1) requires that a nonce is not used twice with one key.
The result is easy to see for frames that are only authenticated.  *m* is
empty, so the OCB tag is a value that depends on the key and the nonce, XORed
with a hash of *a* that depends on the key and *a*.  With two frames under one
nonce, the XOR of their MICs is the XOR of the two hashes, and the nonce drops
out.  Whenever a frame with the first *a* is sent again under a new counter,
anyone can XOR that difference into its MIC and has a valid MIC for the second
*a* under the new counter.  When the payload is encrypted, a repeated nonce
gives away information about the payloads as well.

## What would close both

1. In the nonce, use the address of the station whose counter it is: `RLYADDR`
   padded to 8 octets when `R` and `D` are both set, and `SRCADDR` otherwise.
2. In *a*, add `RLYADDR` after `SRCADDR` when `R` is set.

The first makes the nonce unique for as long as each station keeps to its own
counter.  The second means that a changed relay address fails the MIC, on the
way to the relay as well as from it.  Frames without a relay keep the format
and the MIC that they have now.  Secured frames that go through a relay change
their MIC, so stations would have to change together.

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
   its own.  When its tries run out, it drops the frame.

4. **May an Ack be relayed?**  N6DRC may not be able to hear N6NFI.  The text
   does not forbid relaying an Ack, but an Ack leaves out the second octet of
   the `FCF`, so it has no `R` or `D` bit and no `RLYADDR`, and cannot ask for a
   relay or say that it has been through one.  packetd's relay repeats the Ack
   that it was waiting for, once and unchanged.

5. **How does N6DRC recognize that Ack?**  The ACS is calculated from "the
   contents of the packet being acknowledged", which is the relayed frame.
   N6DRC sent different octets: `D` was clear, and with security the counter
   and the MIC were different, and perhaps the key.  packetd's source listens
   for VK3XX sending the frame on, calculates the ACS of what it hears, and
   waits for an Ack from N6NFI with that ACS.  If it does not hear VK3XX, it
   cannot recognize the Ack, and it sends the frame again.

6. **How long does N6DRC wait?**  "Exact timing requirements are TBD".
   packetd's source waits long enough for the relay to finish all of its tries,
   so that the two do not retry at the same time.

## Questions: what does a relay send on?

1. **Does a relay send on every type of frame?**  The description of `RLYADDR`
   speaks of "the frame" and of "packets" and names no type.  packetd's relay
   sends on beacons and MAC commands as well as data.

2. **May a relay change anything besides the `D` bit and the security header?**
   A missing `NETID` in an unsecured, broadcast beacon request asks all
   networks.  If the relay wrote its own `NETID` there, the request would ask
   only one.  packetd's relay leaves `NETID` as it came, present or not.

3. **What does a relay with keys do with a frame that has no security header?**
   Beacons and beacon requests may come so.  If the relay secured one, the next
   station would take a frame that anybody could have sent for one that the
   relay had verified.  packetd's relay sends it on without a security header.
   The other way round, it does not send on a secured frame when it has no key
   for the next station.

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
frame with the same content.  With security, a retry has to be sealed with a
new counter, or it would be dropped as a replay, and so it looks like any
other new frame.  A relay that hears a retry cannot recognize it either, and
sends it on again.

packetd accepts both copies.  A station that hears a frame on its way to a relay
and again from the relay can tell the two apart by the `D` bit, and packetd
takes only the second.  The text could say that too.

802.15.4 has a sequence number in each frame for this purpose, and the Ack
repeats it.  Is a duplicate meant to be left to the protocol above?  If so, a
sentence saying that a frame may be delivered more than once would settle it.
If not, a one-octet sequence number that a retry and a relay both leave
unchanged would let the receiver acknowledge the second copy and drop it.

---

Internal references: urf-knn.68.542, .543, .544, .546.  Draft, not sent.
