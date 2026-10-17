# ABTP Session Wiring

## Status

Inbound and outbound mail end to end over an SRP-6a session key
(usrv-ruv, usrv-ruv.8).

## Overview

The ABTP protocol layer (`urf/src/mail/abtp/`) provides a sans-IO
state machine (`AbtpSession`), COBS framing (`framing::frames`),
and HMAC-SHA256 authenticated frames.  This document covers the
wiring needed to connect the protocol to the session mode
architecture and the message store.

## Architecture

### Two Paths

Like FBB forwarding, ABTP has two entry paths:

1. **Inbound** — remote connects to us, enters ABTP mode.
   Uses the `Mode` trait, entered via `Next::Abtp`.

2. **Outbound** — we connect to a remote ABTP endpoint.
   Standalone task (like `forward/session.rs`), no `Mode` trait.

### Inbound: AbtpMode

`AbtpMode` is an ephemeral session mode.  A call to one of the
addresses of the `abtp` service reaches `Service::Abtp`, which the
session router starts in `Next::Abtp`; nothing else enters it.

`Maker::abtp(state)` asks the forward task whether the caller is a
partner (`ForwardHandle::is_partner`); a caller no block names is
disconnected.  A radio session that starts in `Next::Abtp` has its
TTY raw from the first byte, so nothing cooks the caller's frames
before the mode runs.

`AbtpMode::run`:
1. `tty.set_raw(true)` — raw binary transport.
2. The SRP-6a exchange above; then `mail::abtp::Inbound` with the
   session key.
3. Loop: read raw bytes → COBS decode → `inbound.on_frame()` →
   perform the steps: send frames via `tty.send_raw()`, and for each
   complete message call `ForwardHandle::receive_message`, then
   `inbound.stored(..)` with the outcome — a message stored or
   already known is acknowledged, one the store cannot keep is
   refused with the reason — and send what it answers.
4. On disconnect, a frame under another key, or a protocol error,
   `tty.set_raw(false)` and end the session.

### Outbound: ABTP Forward Task

The forward task spawns `stationd::forward::abtp::run_abtp_session`
instead of the FBB runner when the partner's block has `abtp`,
dialling `abtp.id` or the partner's own callsign the way `via`
says.  A partner with `send_new` gets a session the moment a message
is routed to it; every partner gets one on its `fwd_interval`.

`run_abtp_session` mirrors `forward/session.rs`:
1. `forward::dial`, which the FBB runner uses too, opens the
   session's `Ledger` and connects to the partner; then the SRP-6a
   exchange as the caller, with the block's password.
2. Build `mail::abtp::Outbound` from the transmit queue with the
   session key.
3. Send its steps: frames to the circuit, `MarkForwarded` to
   `ForwardHandle::confirm_sent`, a refusal to the log.
4. Read the circuit, COBS-decode, `outbound.on_frame()`, perform the
   steps, until `Done`.  Each `RETRANSMIT_WAIT` (one minute) the
   partner is silent, `outbound.on_timeout()` sends the transfer in
   flight again (see Retransmission).  A partner silent for
   `ANSWER_WAIT` (five minutes), a reset or a hang-up ends the session
   with what is still unanswered logged; those messages stay queued.
5. `forward::disconnect` hangs up and closes the `Ledger`.

### Message Framing over ABTP

Each mail message is one ABTP transfer (every frame's type byte is 3, mail)
whose INIT names the BID as the filename and the CRC-32 of the whole
payload.  The payload is a structured envelope:

```text
[envelope header: JSON metadata]
\0
[message body bytes]
```

Envelope header fields: `from`, `to`, `at`, `bid`, `subject`,
`msg_type` (`P`, `B` or `T`).  The body's length is the payload's
minus the header and the NUL; nothing repeats it.  A NUL cannot occur
inside JSON, so the first NUL is the separator (`mail::abtp::Envelope`).

### Acknowledgment

The receiver answers every transfer.  Once the message is in the
store, or the store already knew its BID, or the filters refused it
(`ForwardHandle::store`, as the FBB answerer settles it), it sends a
frame flagged `ACK` whose payload is the CRC-32 of what it kept; when
it cannot keep the message (a CRC that is not the one announced, a
payload that is not an envelope, a store error) it sends `NAK` with
the reason.  The sender marks a message forwarded only on
an `ACK` naming the CRC it sent; a refused message stays queued.

The sender numbers its transfers from 0 in a session: the INIT
carries the number in its sequence field, and the receiver's `ACK` or
`NAK` carries the number of the transfer it answers.  The sender takes
only the first answer naming the transfer in flight; an answer to an
earlier transfer, or a second answer to this one, is dropped.

### Retransmission

A transfer's data frames are numbered from 0, and the receiver asks
for those it is missing when a frame arrives out of order: a frame
past a gap, or the last frame (`EOT`) with frames before it unheard.
A lost frame that nothing follows, a lost INIT, a lost request and a
lost answer leave the receiver nothing to ask on, so the sender keeps
a retransmit timer.  From the last frame of a transfer until its
answer, each `RETRANSMIT_WAIT` the partner is silent the sender sends
the INIT and the last frame again (`AbtpSession::on_timeout`):

- A receiver that never heard the INIT takes the transfer now, and
  asks for the frames before the last.
- A receiver part way through the transfer ignores the INIT it already
  has; the last frame completes the transfer or asks again for what is
  missing.
- A receiver that has answered the transfer answers the repeated INIT
  again with the answer it gave; one that has the transfer but has not
  answered yet ignores it.  A data frame with no transfer begun is
  dropped.

The timer is a minute because a partner silent for `ANSWER_WAIT` is
given up on: it is asked four times before then.  Over a circuit that
carries every frame the timer fires only on a partner slower than a
minute to answer, and costs the INIT and one frame.

### Flow control

The sender keeps what it has sent for retransmission, and the receiver
buffers at most `WINDOW` (64) frames ahead of the next it expects.
Without flow control a transfer longer than the sender's cache could
lose an early frame for good.  So the sender has at most `WINDOW`
frames past the receiver's progress on the air; the rest of a transfer
waits in the session, and goes as the receiver reports progress.

- **Progress.** The receiver reports the next sequence it expects every
  `WINDOW / 2` frames delivered in order, and whenever a frame it has
  already delivered arrives again.  The report is a retransmit request
  with no sequence numbers in it: its `retx_index` already carries the
  next expected sequence.  A sender that did not hold anything back
  resends nothing for it.
- **The window.** A frame goes on the air only while it is fewer than
  `WINDOW` past the receiver's progress; the frames after it are held
  and go, in order, as reports move the progress on.  A retransmit
  request that asks for frames moves the progress too.
- **The cache.** The sender keeps every frame it has sent from the
  receiver's progress on, and forgets a frame once the progress passes
  it, so a request can always be met.
- **A full window.** When the window is full and the partner falls
  silent for `RETRANSMIT_WAIT`, the sender sends the INIT and its last
  frame on the air again (`AbtpSession::on_timeout`).  A receiver that
  never heard the INIT takes the transfer now; one that has delivered
  the frame reports its progress; one that holds it past a gap asks for
  the frames before it.

A transfer over a link that carries every frame never waits for the
timer: a report comes back every half window, before the window
fills.

### Sequencers

`mail::abtp::Outbound` takes the transmit queue and sends one message
at a time, moving to the next on `ACK` or `NAK`; it yields
`Step::Send` (a frame to write), `Step::MarkForwarded`, `Step::Refused`
and `Step::Done`.  `mail::abtp::Inbound` accepts the transfers and
yields `Step::Send` and `Step::Store(delivery)`, the message as a
`mail::Delivery`; the shell
answers `stored(Ok(()))` or `stored(Err(reason))` and sends what comes
back.  Both are sans-IO over `AbtpSession`; the shells only move bytes
and call handles, as `apps::forward::session` does over
`mail::session`.

### SRP-6a Key Exchange

The exchange (`mail::abtp::handshake`, sans-IO over
`types::crypto::srp`) happens on the raw circuit, COBS-framed, before
the first ABTP frame:

1. `0x01` the caller's callsign.
2. `0x02` the salt and `B`: the answerer looks the caller's SRP
   verifier up in its identity store, the one the BBS `PASSWORD`
   command and the sysop's mail admin write.
3. `0x03` `A` and the caller's proof `M1`.
4. `0x04` the answerer's proof `M2`; or `0x05` a refusal with its
   reason, at any step.

The session key is SHA-256 of the premaster secret, on both sides.
The answerer refuses a hello that does not name the session's caller,
a caller no `forward_remote` block names, and a caller with no
password here; a wrong password is a bad proof.  No shared secret is
configured anywhere: the caller holds a password, the answerer a
verifier.

## Configuration

ABTP answers at a callsign of its own, the ax25d model every other
service follows, so no banner, prompt or line discipline touches the
binary stream:

```kdl
services {
    bbs {
        abtp {
            address ax25 "N7LEM-3"
            address netrom "LEMABT" quality=200
        }
    }
}
station { id "N7LEM" }
```

`Destinations` answers `Service::Abtp` for those callsigns and the
router starts the session in `Next::Abtp`.

The caller's block names the password it proves at that partner and,
when it is not the partner's own callsign, the callsign to dial:

```kdl
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp password="s3cret" id="VK2DOT-3"
        }
    }
}
station { id "N7LEM" }
```

On the answering station the caller is a BBS user who has set a
password (`PASSWORD` in the BBS, or the sysop in the mail admin) and
is named by a `forward_remote` block of its own, which is what
`ForwardHandle::is_partner` checks; a caller no block names is
disconnected before the handshake.  `types::abtp::Password` and
`types::abtp::Key` never print their contents.
