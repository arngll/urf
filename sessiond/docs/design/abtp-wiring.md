# ABTP Session Wiring

## Status

Phase 1: Mode scaffolding and inbound session support.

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
- **Dedicated TCP port** — `SessionPolicy::Abtp` starts directly in
  ABTP mode.
- **Node command** — `ABTP` command from node mode.

`AbtpMode::run`:
1. `io.set_raw(true)` — raw binary transport.
2. SRP-6a key exchange (derive 32-byte session key).
3. Create `AbtpSession::new(session_key)`.
4. Loop: read raw bytes → COBS decode → `session.receive_frame()` →
   process actions (deliver payloads to store, send frames via
   `io.send_raw()`).
5. On disconnect or close, `io.set_raw(false)`.

### Outbound: ABTP Forward Task

Mirrors `forward/session.rs`:
1. `handle::connect()` to remote.
2. SRP-6a key exchange over the L4 session.
3. Build TX queue from message store.
4. Drive `AbtpSession` in sender mode.

### Message Framing over ABTP

Each mail message is one ABTP transfer (type = `TransferType::Mail`).
The payload is a structured envelope:

```text
[envelope header: JSON metadata]
\0
[message body bytes]
```

Envelope header fields: `from`, `to`, `at`, `bid`, `subject`,
`msg_type`, `body_length`.

### SRP-6a Key Exchange

The `srp` crate is already in the workspace.  The exchange happens
before `AbtpSession` is created:

1. **Client** sends username (callsign) + SRP `A` value.
2. **Server** looks up verifier, sends `salt` + `B` value.
3. Both sides compute the shared secret.
4. Session key = first 32 bytes of shared secret.

For Phase 1, SRP exchange is deferred — a test-mode PSK (pre-shared
key) is used for development.

## Implementation Order

1. Add `Next::Abtp` variant, `SessionPolicy::Abtp`, maker factory.
2. Create `AbtpMode` skeleton (raw mode, PSK, basic send/receive loop).
3. Wire inbound message delivery (receive transfer → ForwardHandle).
4. Wire outbound message sending (build TX queue → send transfers).
5. SRP-6a key exchange (replace PSK).
6. Config: ABTP port/SSID, PSK/SRP credentials.
