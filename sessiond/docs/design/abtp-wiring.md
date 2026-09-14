# ABTP Session Wiring

## Status

Inbound and outbound mail over a shared key, end to end (usrv-ruv).
SRP-6a key exchange is usrv-ruv.8.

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
- **Dedicated TCP port** — `mode::Initial::Abtp` starts directly in
  ABTP mode.
- **Node command** — `ABTP` command from node mode.

`Maker::abtp(state)` asks the forward task for the caller's partner
block (`ForwardHandle::abtp_partner`); a caller no block names is
disconnected.  A radio session that starts in `Next::Abtp` has its
TTY raw from the first byte, so nothing cooks the caller's frames
before the mode runs.

`AbtpMode::run`:
1. `io.set_raw(true)` — raw binary transport.
2. Create `mail::abtp::Inbound` with the partner's key.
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
1. `connector.connect(endpoint)` to the partner.
2. Build `mail::abtp::Outbound` from the transmit queue with the
   partner's key.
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

The `srp` crate is already in the workspace.  The exchange happens
before `AbtpSession` is created:

1. **Client** sends username (callsign) + SRP `A` value.
2. **Server** looks up verifier, sends `salt` + `B` value.
3. Both sides compute the shared secret.
4. Session key = first 32 bytes of shared secret.

Until then the key is the partner's configured secret (see
Configuration below).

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
            address { ax25 "N7LEM-3"; netrom "LEMABT" quality=200 }
        }
    }
}
```

`Destinations` answers `Service::Abtp` for those callsigns and the
router starts the session in `Next::Abtp`.

The key is a per-partner secret, 32 bytes as 64 hex digits, written
beside the partner's callsign; `call` is the callsign to dial when it
is not the partner's own:

```kdl
mail {
    forward_remote {
        id "VK2DOT"
        abtp key="000102…1e1f" call="VK2DOT-3"
    }
}
```

Both stations name each other with the same key.  The answering side
finds the caller's key through `ForwardHandle::abtp_partner`; a caller
with no partner block is disconnected.  `types::abtp::Key` never
prints its bytes.  SRP-6a (usrv-ruv.8) will replace the shared key.
