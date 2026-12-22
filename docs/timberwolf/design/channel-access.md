# Channel access

This document describes how a channel of timberwolf, the software modem,
decides when to key its transmitter: carrier detect, p-persistent CSMA,
PTT with TXDELAY and TXTAIL, full duplex, and the collisions that
remain.  It is also the rationale for the TLA+ specification,
[docs/timberwolf/formal/channel_access.tla](../formal/channel_access.tla).

## Problem

A station that keys on top of a transmission it can hear destroys both,
so timberwolf must not key PTT as soon as a transmit request arrives.
Nothing upstream arbitrates for it: packetd reads the DCD stream only to
pause its link timers.

## Decision

Channel access belongs to the channel's TX thread, which is the only
owner of the channel's PTT and audio output.  The standards and the
other implementations also put it in the modem:

* KISS section 4: with the AX.25 protocol moved to the host, "the TNC
  is still responsible for keying the transmitter's PTT line and
  deferring to other activity on the radio channel."  Section 6 gives
  the algorithm and asks that it be in every TNC.
* AX.25 2.2 section 2.8 and Appendix C2a place CSMA/p-persistence in
  the Physical State Machine, below the Link Multiplexer: a PH-SEIZE
  Request is confirmed "when that opportunity has been identified
  (according to the CSMA/p-persistence algorithm included within)".
  The same machine issues HW-TON and HW-TOFF.
* LinBPQ, as a KISS host, sends TXDELAY, P, SlotTime, TXtail and
  FullDuplex to the TNC (kiss.c, the PARAMTIMER block) and leaves the
  decision to it.
* Dire Wolf decides in its transmit thread (xmit.c
  `wait_for_clear_channel`).

A client on the far side of the gRPC Transmit call could not decide slot
by slot, because the frame keys whenever the TX thread dequeues it.
Clients do receive a stream of DCD ([dcd-streaming](dcd-streaming.md)),
but that does not make them responsible for channel access.

## The algorithm, from its sources

KISS section 6: "Whenever the host queues data for transmission, the
TNC begins monitoring the carrier detect signal from the modem.  It
waits indefinitely for this signal to go inactive.  When the channel
clears, the TNC generates a random number between 0 and 1.  If this
number is less than or equal to the parameter p, the TNC keys the
transmitter, waits .01 * TXDELAY seconds, and transmits all queued
frames.  The TNC then unkeys the transmitter and goes back to the idle
state.  If the random number is greater than p, the TNC delays .01 *
SlotTime seconds and repeats the procedure beginning with the sampling
of the carrier detect signal."

The parameters are KISS section 4's commands: TXDELAY (1) and SlotTime
(3) in 10 ms units, P (2) with P = p * 256 - 1, TXtail (4), "the time
to hold up the TX after the FCS has been sent", and FullDuplex (5).
AX.25 2.2 names the same things as timers: T102 slot time
(p-persistence), T103 transmitter startup (TXDELAY), T106 the ten
minute transmission limit and T107 the anti-hogging limit (section
6.7.1).

Dire Wolf differs in one respect.  After the channel clears it waits a
slot and senses again before its first draw, and then draws once per
slot (xmit.c `wait_for_clear_channel`).  The specification checks both
orders.

A keying sends its frames in one burst: TXDELAY of the framing's idle
octet, the encoded frames back to back with nothing between them,
TXTAIL, and zeros to a whole octet at the very end
(`timberwolf/modem/src/framing.rs` `burst`).  Dire Wolf does the same:
hdlc_send.c `ax25_only_hdlc_send_frame` sends a flag to start each frame
(line 131) and another to end it (line 149), and xmit.c
`xmit_ax25_frames` sends each bundled frame with `send_one_frame`
directly after the last, so two HDLC frames are separated by two flags.
FX.25 and IL2P frames follow each other the same way.

The idle octet is the flag for HDLC and FX.25.  For IL2P it is 0x55,
except that it is 0x1b on uncoded and LDPC-coded coherent QPSK and
O-QPSK, and 0xdd on PSK under the K=7 code (see the [QPSK modem
design](qpsk-iq-modem.md)).  For IEEE 802.15.4 it is the zero octet, its
preamble symbol (IEEE Std 802.15.4-2003 6.3.1.1).

## Model

Time passes in slots.  At each slot boundary, a station latches carrier
detect from which stations were keyed at the end of the slot before, and
holds it for DcdHold slots after the carrier drops, as `DcdTracker`
does.  TXDELAY, TXTAIL and a frame's airtime are whole slots.

Stations run the algorithm.  Foreign stations key and unkey at will, a
bounded number of times.  The constant Deaf names pairs of stations that
do not hear each other.

Assumptions:

* A keyed station's receiver is muted, so it never hears its own
  carrier.  The reader thread mutes `DcdTracker` while the channel's PTT
  is keyed, as Dire Wolf mutes its demodulator input (demod.c
  `demod_mute_input`).  A carrier heard before key-up still runs out its
  hold.  The mute has a flag of its own, which the TX thread sets before
  the radio keys and clears only once it has unkeyed.  A radio that
  fails to unkey therefore stays muted, and one that fails to key does
  not.  The reported PTT flag works the other way round: it is set once
  the radio has keyed and cleared before it unkeys.  If the mute read
  that flag, carrier detect would listen between key-up and the flag
  being set.  The loom models
  `carrier_detect_is_muted_whenever_the_radio_is_keyed` and
  `ptt_is_reported_on_only_while_the_radio_is_keyed` check the two
  flags.
* The persistence draw is not a probability.  A station that loses the
  draw does not key in that slot, and strong fairness on Key says every
  draw may win.  KISS's P = p * 256 - 1 makes p at least 1/256, so every
  draw can.
* A station acts within the slot in which its next step falls due.  Only
  the channel and the draw take time.

## What is checked

| Name | Kind | Statement | Seeded bug that must violate it |
|------|------|-----------|---------------------------------|
| KeysOnlyOnAClearChannel | action property | A station keys only with DCD clear, unless full duplex. | `channel_access_ignores_dcd.cfg` |
| FramesWaitForTxDelay | action property | No frame goes to the output before TXDELAY has passed since key-up. | `channel_access_no_tx_delay.cfg` |
| KeyedUntilDrained | action property | A keying sends every queued frame, up to the burst limit, before its tail. | `channel_access_one_frame_per_key.cfg` |
| UnkeysOnlyAfterTheTail | action property | PTT goes off only after the whole TXTAIL has played, unless the transmission limit ends the keying. | `channel_access_skips_tail.cfg` |
| NothingPlaysUnkeyed | invariant | Audio handed to the output plays only with PTT on. | `channel_access_unkeys_on_handoff.cfg` |
| KeyTimeIsBounded | invariant | PTT is never on longer than the transmission limit. | `channel_access_no_key_limit.cfg` |
| SentInQueueOrder | invariant | Frames go out in the order queued. | `channel_access_takes_any_frame.cfg` |
| EveryQueuedFrameIsSent | liveness | Under fairness every queued frame is sent. | `channel_access_edge_triggered.cfg` |
| CollisionsStartTogether | invariant | Stations that hear each other collide only by keying in the same slot. | `channel_access_hidden.cfg` (not a bug: see below) |

`channel_access.cfg`, `channel_access_direwolf.cfg`,
`channel_access_foreign.cfg` and `channel_access_full_duplex.cfg` check
the safety invariants and action properties, each with an audio output
that may stall.  `channel_access_sent.cfg` checks the liveness property
with a foreign station on the channel.

No separate property says that PTT is eventually released, because
KeyTimeIsBounded with weak fairness on the slot boundary implies it.

## Collisions

The algorithm prevents a station from keying on top of a carrier it has
heard for a slot.  Among stations that all hear each other, every
collision therefore starts with two stations keying in the same slot.

These collisions are not prevented, and are shown by a configuration TLC
finds violated:

* Two stations that see the channel clear in the same slot may both key.
  p-persistence makes this less likely but cannot rule it out
  (`channel_access_collides.cfg`, CollisionFree).
* Hidden terminals: a station that cannot hear another keys on top of
  it where a third hears both (`channel_access_hidden.cfg`,
  CollisionsStartTogether).
* Foreign stations that ignore the channel, and full duplex, which
  KISS and Dire Wolf intend for a channel whose transmit and receive
  frequencies differ.

`timberwolf/src/collision.rs` only counts collisions after the fact, on
receive.

## timberwolf's code against the model

| Action | Code | Agrees? |
|--------|------|---------|
| Tick (DCD latch and hold) | `dcd.rs` `DcdTracker::update`, `signal_meter.rs` `process_with_dcd`, `rx_thread.rs` reader thread | Yes; hold_samples is DcdHold |
| Defer, Key | `channel_access.rs` `contend`; `tx_thread.rs` `Transmitter::wait_for_clear_channel` senses DCD once a slot, KISS order; `persist`, `slot-time` and `full-duplex` channel config | Yes, as `channel_access.cfg`; `channel_access_ignores_dcd.cfg` shows a transmitter that ignores DCD |
| StartFrame | `tx_thread.rs` audio write loop; TXDELAY as idle octets in `timberwolf/modem/src/framing.rs`: HDLC and FX.25 flags, IL2P 0x55 (0x1b on uncoded and LDPC-coded coherent QPSK and O-QPSK, 0xdd on K=7-coded PSK), IEEE 802.15.4 zero octets, its preamble symbol (IEEE Std 802.15.4-2003 6.3.1.1: the preamble field "shall be composed of 32 binary zeros") | Yes, as `channel_access.cfg`; `channel_access_no_tx_delay.cfg` shows a transmitter without TXDELAY |
| EnterTail | `tx_thread.rs` `Burst::gather`: once the channel clears, every queued frame in the first one's modulation and framing joins the keying while the burst's airtime stays within `ANTI_HOGGING_LIMIT` (MaxBurst); TXTAIL follows the last frame (`timberwolf/modem/src/framing.rs` `burst`).  A frame queued once the burst is modulated waits for the next keying. | Yes, as `channel_access.cfg`; `channel_access_one_frame_per_key.cfg` shows a transmitter that keys once per frame |
| Unkey | `PttGuard` drop in `tx_thread.rs` `Transmitter::play`, after `wait_until_played` finds `AudioOutput::unplayed` zero; the cpal output counts its queue and the device's playback latency | Yes, as `channel_access.cfg`; `channel_access_unkeys_on_handoff.cfg` shows a transmitter that unkeys once the output has the audio |
| LimitReached | `ANTI_HOGGING_LIMIT` (T107), 5 s from key-up, bounds the audio write and the wait for it to play in `tx_thread.rs`; a frame it cuts off is refused.  A frame that with its preamble and tail needs more air than the limit is refused unsent, which matches the model's assumption that every frame fits: TxDelay + MaxBurst * FrameSlots + TxTail <= KeyLimit | Yes |
| Queue order | one `std::sync::mpsc` channel per TX thread; a request that ends a burst is held and begins the next | Yes |

Carrier detect in timberwolf is an energy squelch, whereas AX.25 2.2 and
Dire Wolf define busy as HDLC or modem synchronization.  The model
abstracts over the choice, which [dcd-streaming](dcd-streaming.md)
explains.

## Out of scope

* Collision probability as a function of p and SlotTime.
* The priority queue and T101 PRIACK; timberwolf has no expedited
  frames.
* Repeater timers T100 and T104, T105, and anti-hogging across
  keyings.
* Dire Wolf's DWAIT, its 60 s clear-channel timeout that discards the
  frame, and its lock on a shared stereo output.
* KISS parameter commands; timberwolf has no KISS interface.
* `DcdTracker`'s per-sample squelch, abstracted to hold slots.
* PTT backend errors, audio underruns, scheduling jitter, and the gRPC
  reply.

## Running it

`tools/tla.sh --run` runs TLC on every configuration without a current
result and records the results in `docs/timberwolf/formal/results.json`.
`tools/tla.sh` checks that record against
`docs/timberwolf/formal/manifest.json`.  Set TLA_WORKERS to change TLC's
thread count (default 8).
