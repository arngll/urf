# ABTP Session Wiring

## Status

Inbound and outbound mail end to end over an SRP-6a session key
(usrv-ruv, usrv-ruv.8).

## Overview

The ABTP protocol layer (`protocol/src/abtp/`) provides a sans-IO
state machine (`AbtpSession`), COBS framing (`CobsFrameDecoder`),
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

`AbtpMode` is an ephemeral session mode.  Entry via:

- **SID detection** — BBS mode detects an ABTP handshake token in the
  first line from a connecting station, transitions via
  `Next::Abtp`.
- **Dedicated TCP port** — an `abtp` service, which the session router
  starts in `Next::Abtp`.
- **Node command** — `ABTP` command from node mode.

`Maker::abtp(state)` asks the forward task whether the caller is a
partner (`ForwardHandle::is_partner`); a caller no block names is
disconnected.  A radio session that starts in `Next::Abtp` has its
TTY raw from the first byte, so nothing cooks the caller's frames
before the mode runs.

`AbtpMode::run`:
1. `io.set_raw(true)` — raw binary transport.
2. The SRP-6a exchange above; then `mail::abtp::Inbound` with the
   session key.
3. Loop: read raw bytes → COBS decode → `inbound.on_frame()` →
   perform the steps: send frames via `io.send_raw()`, and for each
   complete message call `ForwardHandle::receive_message`, then
   `inbound.stored(..)` with the outcome — a message stored or
   already known is acknowledged, one the store cannot keep is
   refused with the reason — and send what it answers.
4. On disconnect, a frame under another key, or a protocol error,
   `io.set_raw(false)` and end the session.

### Outbound: ABTP Forward Task

The forward task spawns `apps::forward::abtp::run_abtp_session`
instead of the FBB runner when the partner's block has `abtp`,
dialling `abtp.call` or the partner's own callsign the way `via`
says.  A partner with `send_new` gets a session the moment a message
is routed to it; every partner gets one on its `fwd_interval`.

`run_abtp_session` mirrors `forward/session.rs`:
1. `connector.connect(endpoint)` to the partner, then the SRP-6a
   exchange as the caller, with the block's password.
2. Build `mail::abtp::Outbound` from the transmit queue with the
   session key.
3. Send its steps: frames to the circuit, `MarkForwarded` to
   `ForwardHandle::confirm_sent`, a refusal to the log.
4. Read the circuit, COBS-decode, `outbound.on_frame()`, perform the
   steps, until `Done`.  A partner silent for `ANSWER_WAIT` (five
   minutes), a reset or a hang-up ends the session with what is still
   unanswered logged; those messages stay queued.
5. Disconnect.

### Message Framing over ABTP

Each mail message is one ABTP transfer (type = `TransferType::Mail`)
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

### Acknowledgement

The receiver answers every transfer.  Once the message is in the
store, or the store already knew its BID, it sends a frame flagged
`ACK` whose payload is the CRC-32 of what it kept; when it cannot keep
the message (a transfer of another type, a CRC that is not the one
announced, a payload that is not an envelope, a store error) it sends
`NAK` with the reason.  The sender marks a message forwarded only on
an `ACK` naming the CRC it sent; a refused message stays queued.

### Sequencers

`mail::abtp::Outbound` takes the transmit queue and sends one message
at a time, moving to the next on `ACK` or `NAK`; it yields
`Step::Send` (a frame to write), `Step::MarkForwarded`, `Step::Refused`
and `Step::Done`.  `mail::abtp::Inbound` accepts `Mail` transfers and
yields `Step::Send` and `Step::Store { envelope, body }`; the shell
answers `stored(Ok(()))` or `stored(Err(reason))` and sends what comes
back.  Both are sans-IO over `AbtpSession`; the shells only move bytes
and call handles, as `apps::forward::session` does over
`mail::session`.

### SRP-6a Key Exchange

The exchange (`protocol::abtp::handshake`, sans-IO over
`types::crypto::srp`) happens on the raw circuit, COBS-framed, before
the first ABTP frame:

1. `0x01` the caller's callsign.
2. `0x02` the salt and `B`: the answerer looks the caller's SRP
   verifier up in its profile store, the one the BBS `PASSWORD`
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

## Implementation Order

1. Add `Next::Abtp` variant, `mode::Initial::Abtp`, maker factory.
2. Create `AbtpMode` skeleton (raw mode, PSK, basic send/receive loop).
3. Wire inbound message delivery (receive transfer → ForwardHandle).
4. Wire outbound message sending (build TX queue → send transfers).
5. SRP-6a key exchange (replace PSK).
6. Config: ABTP port/SSID, PSK/SRP credentials.

## Configuration

ABTP answers at a callsign of its own, the ax25d model every other
service follows, so no banner, prompt or line discipline touches the
binary stream:

```kdl
services {
    mail {
        abtp {
            address ax25 "N7LEM-3"
            address netrom "LEMABT" quality=200
        }
    }
}
```

`Destinations` answers `Service::Abtp` for those callsigns and the
router starts the session in `Next::Abtp`.

The caller's block names the password it proves at that partner and,
when it is not the partner's own callsign, the callsign to dial:

```kdl
mail {
    forward_remote {
        id "VK2DOT"
        abtp password="…" call="VK2DOT-3"
    }
}
```

On the answering station the caller is a BBS user who has set a
password (`PASSWORD` in the BBS, or the sysop in the mail admin) and
is named by a `forward_remote` block of its own, which is what
`ForwardHandle::is_partner` checks; a caller no block names is
disconnected before the handshake.  `types::abtp::Password` and
`types::abtp::Key` never print their contents.
