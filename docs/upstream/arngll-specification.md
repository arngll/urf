# Relayed frames: the relay address is not authenticated, and the nonce can repeat

**Version:** `n6drc-arngll.md`, dated 2021-06-23.

This describes two faults in the security suite, both in frames that go
through a relay, and then asks two questions about acknowledgments.  We found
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

A receiver could protect itself by accepting nothing from a relay whose
counter it has not learned with a beacon request.  The text does not ask for
that.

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

## Question: whose address is in an Ack for a relayed frame?

"Acknowledgement Frames" says that `SRCADDR` in an Ack is "the address of the
sender of the acknowledgement".  Read literally, VK3XX acknowledges N6DRC's
frame as VK3XX, and N6NFI acknowledges the relayed one as N6NFI.

We understand that the reference implementation does the opposite.  An Ack
for a frame on its way to the relay has the destination's address, and an Ack
for the relayed frame has the relay's.  The two readings do not work together,
because a sender that waits for one address ignores an Ack from the other.

They also tell the sender different things.  Suppose that VK3XX hears the
frame, acknowledges it and sends it on, and that N6NFI does not hear the
relayed frame.  By the text, N6DRC has an Ack from VK3XX and knows only that
the relay has the frame.  With the destination's address in the Ack, N6DRC is
told that N6NFI has a frame that it never heard.

Which is meant?  And is the relay to wait for N6NFI's Ack and send again when
none comes?  The text gives the retry mechanism without saying who retries on
the second hop.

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
other new frame.  The same happens at a station that hears both the sender and
the relay.

802.15.4 has a sequence number in each frame for this purpose, and the Ack
repeats it.  Is a duplicate meant to be left to the protocol above?  If so, a
sentence saying that a frame may be delivered more than once would settle it.
If not, a one-octet sequence number that a retry and a relay both leave
unchanged would let the receiver acknowledge the second copy and drop it.

---

Internal references: urf-knn.68.542, .543, .544, .546.  Draft, not sent.
