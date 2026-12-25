# Multi-Protocol Packet Radio Node — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a multi-protocol (AX.25 + ARNGLL) packet radio infrastructure node that digipeats, bridges, and routes NET/ROM traffic, connecting to the timberwolf softmodem via gRPC.

**Architecture:** Two-crate workspace: `protocol` (pure, sync library — frame parsing, state machines, digipeat/relay) and `ukza` (async gRPC adapter + OS thread per port + NET/ROM router). Per-port protocol detection via frame classifier. Typestate pattern for AX.25 state machine.

**Tech Stack:** Rust (stable), tonic/prost (gRPC), tokio (contained to modem adapter), crossbeam (inter-thread channels), kdl (config), cargo-nextest (testing).

**Spec:** `docs/packetd/design/ax25-netrom-architecture.md`

**Conventions:**
- VCS: jj (colocated with git). `jj describe -m "msg"`, `jj bookmark set main -r @`, `jj new`.
- Issues: beads (`bd`). Create before coding, close after commit.
- Build: always use `tools/verify-build.sh` (or `tools/test.sh -p crate`). Never raw cargo.
- Test-first: write failing test (`#[ignore]`), commit, implement, un-ignore, verify, commit.

**Review discipline — after EVERY implementation step:**
1. Deep-dive review: check compliance against the design doc, CLAUDE.md
   guidelines, and overall architectural direction.
2. Check for: code quality, over-complexity, naming consistency, type
   honesty, unnecessary clones, pub minimization.
3. If tests suggest a design revision is needed, check with the user
   before changing the design.
4. The sequence is: design → tests → implementation → review → refinement.
   Never skip the review step.

**Test integrity:**
- Tests encode the SPEC, not the implementation.  Never change a test
  to match the implementation.
- Test vectors come from outside: spec byte sequences, captured packets,
  live interop exchanges.  These are non-negotiable ground truth.
- Full lifecycle tests (connect/transfer/disconnect) are more valuable
  than individual transition tests.

---

## Phase 1: Project Scaffolding

### Task 1: Initialize workspace and protocol crate

**Files:**
- Create: `Cargo.toml` (workspace root)
- Create: `protocol/Cargo.toml`
- Create: `protocol/src/lib.rs`

- [ ] **Step 1: Create beads issue**

```bash
bd create --title="Initialize workspace and protocol crate" \
  --description="Set up Cargo workspace with protocol library crate. Verify tools/verify-build.sh works." \
  --type=task --priority=1
```

- [ ] **Step 2: Create workspace root Cargo.toml**

```toml
[workspace]
members = ["protocol"]
resolver = "2"

[package]
name = "packetd"
version = "0.1.0"
edition = "2024"
license = "ISC"

[dependencies]
protocol = { path = "protocol" }
```

- [ ] **Step 3: Create protocol crate**

```toml
# protocol/Cargo.toml
[package]
name = "protocol"
version = "0.1.0"
edition = "2024"
license = "MIT"

[dependencies]
bytes = "1"
crc = "3"

[dev-dependencies]
```

```rust
// protocol/src/lib.rs
//! Protocol logic for AX.25, ARNGLL, and NET/ROM.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)
```

- [ ] **Step 4: Create minimal binary crate**

```rust
// src/main.rs
fn main() {
    println!("ukza");
}
```

- [ ] **Step 5: Verify build**

Run: `tools/verify-build.sh`
Expected: exit 0, JSON with `"blocked": false`, 0 tests.

- [ ] **Step 6: Commit**

```bash
jj describe -m "init: workspace with protocol library crate"
jj bookmark set main -r @
jj new
```

---

## Phase 2: Foundation Types

### Task 2: Callsign type

**Files:**
- Create: `protocol/src/callsign.rs`
- Modify: `protocol/src/lib.rs`

The `Callsign` is the fundamental atom.  Newtype over `[u8; 6]`,
uppercase ASCII alphanumeric + space (for padding).  `TryFrom<&str>`
validates: 1-6 chars, uppercase alpha/digit only, right-padded with
spaces.  `Display` strips trailing spaces.  `Eq`/`Hash` for use as
map keys.

Reference: AX.25 v2.2 spec section 3.12, figures 3.5/3.6 — callsign
chars are uppercase ASCII, padded with spaces to 6 chars.

- [ ] **Step 1: Write failing tests**

Test vectors from the AX.25 spec:
- `"N7LEM"` → `[b'N', b'7', b'L', b'E', b'M', b' ']`
- `"NJ7P"` → `[b'N', b'J', b'7', b'P', b' ', b' ']`
- `"N7OO"` → `[b'N', b'7', b'O', b'O', b' ', b' ']`
- `""` → error (empty)
- `"TOOLONG1"` → error (>6 chars)
- `"lower"` → error (lowercase)
- Display: `Callsign::try_from("NJ7P")?.to_string()` == `"NJ7P"`
- Equality: `Callsign::try_from("NJ7P") == Callsign::try_from("NJ7P")`

Mark tests `#[ignore]`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `tools/test.sh -p protocol`
Expected: exit 0 (ignored tests don't fail), ignored count > 0.

- [ ] **Step 3: Implement Callsign**

Key decisions:
- Store as `[u8; 6]` (already padded, ASCII bytes).
- `TryFrom<&str>`: validate length 1-6, all chars `A-Z` or `0-9`,
  pad with `b' '`.
- `Display`: write chars up to last non-space.
- Derive `Clone, Copy, PartialEq, Eq, Hash, Debug`.

- [ ] **Step 4: Un-ignore tests and verify**

Run: `tools/test.sh -p protocol`
Expected: all pass, exit 0.

- [ ] **Step 5: Verify full build**

Run: `tools/verify-build.sh`
Expected: exit 0, `"blocked": false`.

- [ ] **Step 6: Commit**

```bash
jj describe -m "protocol: add Callsign type with validation and display"
jj bookmark set main -r @
jj new
```

### Task 3: Ssid and station::Id

**Files:**
- Create: `protocol/src/station.rs`
- Modify: `protocol/src/lib.rs`

`Ssid` is a newtype over `u8`, range 0-15.  `station::Id` is
`Callsign` + `Ssid`.  `TryFrom<&str>` parses `"CALL-N"` format
(SSID defaults to 0 if omitted).  `Display` omits `-0`.

- [ ] **Step 1: Write failing tests**

- `Ssid::try_from(0u8)` → ok
- `Ssid::try_from(15u8)` → ok
- `Ssid::try_from(16u8)` → error
- `Id::try_from("NJ7P")` → `Id { call: "NJ7P", ssid: 0 }`
- `Id::try_from("NJ7P-7")` → `Id { call: "NJ7P", ssid: 7 }`
- `Id::try_from("NJ7P-0")` → `Id { call: "NJ7P", ssid: 0 }`
- `Id::try_from("NJ7P-16")` → error
- Display: `Id::try_from("NJ7P-0")?.to_string()` == `"NJ7P"`
- Display: `Id::try_from("NJ7P-7")?.to_string()` == `"NJ7P-7"`
- Equality: `Id::try_from("NJ7P") == Id::try_from("NJ7P-0")`

Mark tests `#[ignore]`.

- [ ] **Step 2: Run to verify ignored**

Run: `tools/test.sh -p protocol`

- [ ] **Step 3: Implement Ssid and station::Id**

- [ ] **Step 4: Un-ignore, verify all pass**

Run: `tools/test.sh -p protocol`

- [ ] **Step 5: Commit**

```bash
jj describe -m "protocol: add Ssid and station::Id types"
jj bookmark set main -r @
jj new
```

### Task 4: station::WireId

**Files:**
- Modify: `protocol/src/station.rs`

`WireId` is the on-wire 7-byte AX.25 address subfield encoding.
Contains `Id` + `c: bool` + `h: bool` + `reserved: u8` (2 bits).
`TryFrom<&[u8]>` parses 7 bytes (shifted ASCII + SSID byte with
metadata bits).  `encode(&self) -> [u8; 7]` for serialization.
The extension bit (bit 0 of byte 6) is NOT part of WireId — it's
handled at the frame level during address chain encoding.

Reference: AX.25 v2.2 spec figures 3.5, 3.6, 3.7 — byte-level
encoding of destination, source, and digipeater address subfields.

- [ ] **Step 1: Write failing tests**

Test vector from AX.25 v2.2 spec Figure 3.4 (N7LEM → NJ7P, no digi):
- Destination bytes `[0x98, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0xE0]`:
  callsign "N7LEM", SSID 0, C=1, H=0, reserved=3 (bits 5-6 both set
  per spec figures), extension=0
- Source bytes `[0x98, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0x61]`:
  callsign "NJ7P", SSID 0, C=0, H=0, reserved=3, extension=1 (last
  in chain)

Note: SSID byte layout (bit 7 = C, bits 5-6 = reserved, bits 1-4 = SSID,
bit 0 = extension).  H bit is in bit 7 for digipeater entries only (same
position as C, but semantically different for repeater subfields).

Roundtrip: `WireId::try_from(bytes)?.encode()` == `bytes`
(with extension bit masked out, since WireId doesn't store it).

Mark tests `#[ignore]`.

- [ ] **Step 2: Run to verify ignored**
- [ ] **Step 3: Implement WireId**

Encoding rules (per spec section 3.12):
- Bytes 0-5: each ASCII char shifted left 1 bit (bit 0 = extension bit, set to 0)
- Byte 6: SSID in bits 1-4, C in bit 7, reserved in bits 5-6, bit 0 = extension

- [ ] **Step 4: Un-ignore, verify**
- [ ] **Step 5: Commit**

```bash
jj describe -m "protocol: add station::WireId with AX.25 wire encoding"
jj bookmark set main -r @
jj new
```

---

## Phase 3: AX.25 Frame Parsing

### Task 5: ControlField and Pid types

**Files:**
- Create: `protocol/src/ax25/mod.rs`
- Create: `protocol/src/ax25/frame.rs`
- Modify: `protocol/src/lib.rs`

ControlField: enum over I/S/U frames.  Mod-8 parsing (1 byte) and
mod-128 parsing (2 bytes).  Pid: enum for protocol identifiers.

Reference: AX.25 v2.2 spec figures 4.1a/4.1b (control field formats),
figure 4.4 (U frame control fields), figure 3.2 (PID definitions).

- [ ] **Step 1: Write failing tests**

Control field test vectors from spec figures:
- `0x3E` → I frame: N(R)=1, P=1, N(S)=7 (mod-8, figure 3.4)
- `0x01` → S frame: RR, N(R)=0, P/F=0 (mod-8)
- `0x05` → S frame: RNR, N(R)=0, P/F=0 (mod-8)
- `0x09` → S frame: REJ (mod-8)
- `0x0D` → S frame: SREJ (mod-8)
- `0x2F` → U frame: SABM, P=1
- `0x6F` → U frame: SABME, P=1
- `0x43` → U frame: DISC, P=1
- `0x63` → U frame: UA, F=1
- `0x0F` → U frame: DM, F=1
- `0x03` → U frame: UI, P/F=0
- `0xAF` → U frame: XID, P/F=1

PID:
- `0xF0` → NoLayer3
- `0xCF` → NetRom

Mark all `#[ignore]`.

- [ ] **Step 2: Run to verify ignored**
- [ ] **Step 3: Implement ControlField and Pid**
- [ ] **Step 4: Un-ignore, verify**
- [ ] **Step 5: Commit**

```bash
jj describe -m "protocol: add AX.25 ControlField and Pid types"
jj bookmark set main -r @
jj new
```

### Task 6: AX.25 Frame parsing and encoding

**Files:**
- Modify: `protocol/src/ax25/frame.rs`

Full frame: parse raw bytes (after HDLC deframing) into `Frame` struct.
Address chain parsing (extension bit walk), control field, optional
PID, optional info.  `CommandResponse` as a derived method.
Encode back to bytes.

Reference: AX.25 v2.2 spec section 3 (frame structure), figures
3.3-3.8 (worked examples with hex values).

- [ ] **Step 1: Write failing tests**

Full frame test vector from AX.25 v2.2 spec Figure 3.4
(N7LEM-0 → NJ7P-0, I frame, no digi, no L3, N(R)=1, N(S)=7, P=1):
```
Bytes: 98 6E 98 8A 9A 40 E0  98 94 6E A0 40 40 61  3E  F0
       ^^^^^^^^^^^^^^^^^^^    ^^^^^^^^^^^^^^^^^^^    ^^  ^^
       destination (N7LEM)    source (NJ7P)          ctl PID
```

Figure 3.8 (same frame with digipeater N7OO-1, H bit set):
additional 7 bytes for digipeater address.

Roundtrip: `Frame::try_from(bytes)?.encode()` == `bytes`.

CommandResponse: for Figure 3.4, destination C=1, source C=0 → Command.

Mark all `#[ignore]`.

- [ ] **Step 2: Run to verify ignored**
- [ ] **Step 3: Implement Frame parsing**

Parse algorithm:
1. Walk bytes in 7-byte chunks. Each chunk: decode WireId.
   Check extension bit (bit 0 of byte 6). First chunk = destination,
   second = source, subsequent = digipeaters.  Stop when extension bit = 1.
2. Parse control field (1 byte for mod-8, 2 for mod-128 — mod-8 default).
3. If I or UI frame: parse PID byte.
4. Remaining bytes = info field.

- [ ] **Step 4: Un-ignore, verify**
- [ ] **Step 5: Commit**

```bash
jj describe -m "protocol: add AX.25 Frame parsing and encoding"
jj bookmark set main -r @
jj new
```

---

## Phase 4: AX.25 Digipeating

### Task 7: Digipeat pure function

**Files:**
- Create: `protocol/src/ax25/digipeat.rs`
- Modify: `protocol/src/ax25/mod.rs`

Pure function: inspect frame's digipeater list, find first entry where
H=0 that matches one of our station IDs (with all preceding H=1),
set H=1 on that entry, return modified frame.

Reference: AX.25 v2.2 spec section 3.12.4, 3.12.5.

- [ ] **Step 1: Write failing tests**

Scenarios:
1. Frame with digi path `[VK3XX-1(H=0)]`, our IDs include `VK3XX-1`
   → digipeated, H set to 1
2. Frame with digi path `[OTHER(H=0)]`, our IDs include `VK3XX-1`
   → None (not for us)
3. Frame with digi path `[RELAY(H=0)]`, our IDs include `RELAY`
   → digipeated (alias match)
4. Frame with digi path `[A(H=1), B(H=0)]`, our IDs include `B`
   → digipeated (A already done, B is next)
5. Frame with digi path `[A(H=0), B(H=0)]`, our IDs include `B`
   → None (A not yet done, B is not next)
6. Frame with no digipeaters → None
7. Frame with all H=1 → None (fully digipeated)

Mark all `#[ignore]`.

- [ ] **Step 2: Run to verify ignored**
- [ ] **Step 3: Implement digipeat**
- [ ] **Step 4: Un-ignore, verify**
- [ ] **Step 5: Commit**

```bash
jj describe -m "protocol: add AX.25 digipeat pure function"
jj bookmark set main -r @
jj new
```

---

## Phase 5: ARNCE / HamAddr

### Task 8: ARNCE character encoding

**Files:**
- Create: `protocol/src/hamaddr/mod.rs`
- Create: `protocol/src/hamaddr/ham_char.rs`
- Modify: `protocol/src/lib.rs`

ARNCE character set and encoding tables.  Each callsign character maps
to a numeric value in a base-40 (or similar) encoding scheme.

Reference: ARNCE spec (`n6drc-arnce.md` in `arngll/arnce-spec` repo).
Reference implementation: `arngll-rust/hamaddr/src/ham_char.rs`.

- [ ] **Step 1: Write failing tests**

Character encoding test vectors from ARNCE spec.
Mark `#[ignore]`.

- [ ] **Step 2: Implement ham_char**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "protocol: add ARNCE character encoding tables"
jj bookmark set main -r @
jj new
```

### Task 9: HamAddr type

**Files:**
- Create: `protocol/src/hamaddr/ham_addr.rs`

`HamAddr`: 2-8 byte numeric callsign encoding.  `From<Callsign>` for
encoding, `TryInto<Callsign>` for decoding.  Variable length with
trailing zero-chunk compression.  Display as hex with dashes
(e.g., `5CAC-70F8`).

Reference: ARNCE spec, test vectors from spec table:
- `N6DRC` → `5CAC-70F8`
- `KJ6QOH/P` → `4671-6CA0-E9C0`

- [ ] **Step 1: Write failing tests with spec test vectors**

Mark `#[ignore]`.

- [ ] **Step 2: Implement HamAddr**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "protocol: add HamAddr (ARNCE callsign encoding)"
jj bookmark set main -r @
jj new
```

### Task 10: EUI-48 / EUI-64 conversion

**Files:**
- Create: `protocol/src/hamaddr/eui.rs`

Convert HamAddr ↔ EUI-48 / EUI-64.  Test vectors from ARNCE spec table.

- [ ] **Step 1: Write failing tests**
- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "protocol: add HamAddr EUI-48/EUI-64 conversion"
jj bookmark set main -r @
jj new
```

---

## Phase 6: ARNGLL Frame Parsing

### Task 11: ARNGLL frame types and parsing

**Files:**
- Create: `protocol/src/arngll/mod.rs`
- Create: `protocol/src/arngll/frame.rs`
- Modify: `protocol/src/lib.rs`

`FrameInfo`, `FrameType`, `NetworkId`, FCF parsing.  Variable-length
HamAddr addresses.  `try_from_bytes` and `to_vec`.

Reference: ARNGLL spec (`n6drc-arngll.md`), frame format section.
Reference implementation: `arngll-rust/arngll/src/frame_info.rs`.
Use test vectors from the reference implementation's test suite.

- [ ] **Step 1: Write failing tests**

Test vectors from reference implementation:
- Data frame: X1X → HUXLEY, payload "Payload"
- Data frame with relay and security header
- Ack frame: HUXLEY, ack_crc 0xBEEF
- Beacon frame: N6DRC → N6NFI, netid 0x1337 (hex `054013375CAC70F85CB626E8...`)

Mark `#[ignore]`.

- [ ] **Step 2: Implement FrameInfo parsing and encoding**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "protocol: add ARNGLL frame parsing and encoding"
jj bookmark set main -r @
jj new
```

### Task 12: ARNGLL relay pure function

**Files:**
- Create: `protocol/src/arngll/relay.rs`
- Modify: `protocol/src/arngll/mod.rs`

Pure relay function: check relay address, flip direction bit.
Separate MAC ack generation.

- [ ] **Step 1: Write failing tests**

Scenarios:
1. Frame with relay addr matching ours, direction=toward-relay → relayed (direction flipped)
2. Frame with relay addr matching ours, direction=from-relay → None (already relayed)
3. Frame with no relay addr → None
4. Frame with relay addr not matching → None
5. Ack generation: frame with ack_requested=true → Some(ack frame)

Mark `#[ignore]`.

- [ ] **Step 2: Implement relay and ack generation**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "protocol: add ARNGLL relay function and MAC ack generation"
jj bookmark set main -r @
jj new
```

---

## Phase 7: Frame Classifier

### Task 13: Top-level frame classifier

**Files:**
- Modify: `protocol/src/lib.rs`

`classify(raw: &[u8]) -> Result<LinkFrame, FrameError>` — discriminate
protocol from byte patterns before parsing.

Reference: spec section "Frame Classification" (lines 116-128).

- [ ] **Step 1: Write failing tests**

- Known AX.25 frame bytes (from Task 6 test vectors) → `LinkFrame::Ax25(_)`
- Known ARNGLL frame bytes (from Task 11 test vectors) → `LinkFrame::Arngll(_, _)`
- Invalid bytes (too short, all zeros) → `FrameError`
- Edge case: ARNGLL v1 frame where first byte is in AX.25 shifted-digit
  range (0x60-0x72) — must NOT misclassify as AX.25.  Use second byte
  to disambiguate (ARNGLL FCF LSB has flag bits; AX.25 second byte is
  another shifted character with bit 0 = 0).
- Frame too short for either protocol → `FrameError`

Mark `#[ignore]`.

- [ ] **Step 2: Implement classify**

Discrimination heuristic (NOT sequential try-and-fallback):
1. If `raw.len() < 5`: reject.
2. Check first byte bits 7-6: if 0b00 (ARNGLL v0, range 0x00-0x3F),
   attempt ARNGLL parse.
3. If first byte is in AX.25 shifted-uppercase range (0x82-0xB4 with
   bit 0 = 0), AND first 6 bytes all have bit 0 = 0: attempt AX.25 parse.
4. For ambiguous range (0x40-0x7F — ARNGLL v1 overlaps AX.25 shifted
   digits/space): check second byte.  If second byte has bit 0 = 0 and
   looks like shifted ASCII, lean AX.25; otherwise ARNGLL.
5. If chosen parser fails, try the other.
6. If both fail, `FrameError`.

- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "protocol: add frame classifier (AX.25 / ARNGLL detection)"
jj bookmark set main -r @
jj new
```

---

## Phase 8: AX.25 State Machine

This is the largest phase.  The state machine is built incrementally,
one state at a time, following the SDL in Appendix C4 of the v2.2 spec.

### Task 14: State machine types and Effects struct

**Files:**
- Create: `protocol/src/ax25/state.rs`
- Modify: `protocol/src/ax25/mod.rs`

Define the state structs (`Disconnected`, `AwaitingConnection`,
`AwaitingRelease`, `Connected`, `TimerRecovery`), `LinkContext`,
`NegotiatedParams`, `Effects`, `Transmit`, `Timers`, `TimerControl`,
`TimerId`, `Indication`.  No transition logic yet — just the type
definitions.

- [ ] **Step 1: Define types, verify compiles**

Run: `tools/check.sh`

- [ ] **Step 2: Commit**

```bash
jj describe -m "protocol: add AX.25 state machine type definitions"
jj bookmark set main -r @
jj new
```

### Task 15: Disconnected state transitions

**Files:**
- Modify: `protocol/src/ax25/state.rs`

Implement transitions from `Disconnected`:
- `on_connect_request` → `AwaitingConnection` (send SABME, start T1)
- `on_sabm` → `Connected` (send UA)
- `on_sabme` → `Connected` (send UA)
- `on_disc` → `Disconnected` (send DM)
- `on_ui` → `Disconnected` (deliver to upper layer)

Reference: AX.25 v2.2 spec section 6.3.5, Appendix C4 state 0.

- [ ] **Step 1: Write failing tests**

Test: `Disconnected.on_connect_request(ctx)` returns
`(AwaitingConnection { modulus: Mod128, retry_count: 0 }, effects)`
where `effects.transmit` is the SABME frame alone and
`effects.timers` is `Timers::start(T1, _)`.

Test: `Disconnected.on_sabm(ctx, sabm_frame)` returns
`(Connected, effects)`, the new state's windows at V(S), V(R) and
V(A) of zero, where `effects.indication` is
`Some(Indication::Connect { .. })`.  The UA goes through the window
the new state brings with it, and `Link::handle` drains that window
into `effects.transmit`, so the UA is there either way: a state that
has a window puts its frames in it, and only a state without one
composes in hand.

Mark `#[ignore]`.

- [ ] **Step 2: Implement Disconnected transitions**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "protocol: AX.25 state machine — Disconnected transitions"
jj bookmark set main -r @
jj new
```

### Task 16: AwaitingConnection state transitions

**Files:**
- Modify: `protocol/src/ax25/state.rs`

Reference: Appendix C4 state 1/5.  Handle UA (→ Connected),
DM (→ Disconnected or fallback to SABM), T1 expiry (retry or give up).

- [ ] **Step 1: Write failing tests**

Test: `AwaitingConnection { modulus: Mod128, retry_count: 0 }`
`.on_ua(ctx, ua_frame)` returns `(Connected { vs: 0, vr: 0, va: 0,
modulus: Mod128, .. }, outputs)` where outputs contain
`Timer(Stop(T1))` and `Indication(ConnectConfirm)`.

Test: Same state `.on_dm(ctx, dm_frame)` returns
`(AwaitingConnection { modulus: Mod8, retry_count: 0 }, outputs)`
where outputs contain `Transmit(SABM)` and `Timer(Restart(T1))`.
(v2.0 fallback: SABME rejected, retry with SABM.)

Test: Same state `.on_t1_expired(ctx)` with `retry_count < N2` returns
`(AwaitingConnection { retry_count: 1, .. }, outputs)` with
`Transmit(SABME)` and `Timer(Start(T1))`.

Test: `.on_t1_expired(ctx)` with `retry_count >= N2` returns
`(Disconnected, outputs)` with `Indication(ConnectFailure)`.

Mark `#[ignore]`.

- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build**

Run: `tools/verify-build.sh`

- [ ] **Step 5: Commit**

```bash
jj describe -m "protocol: AX.25 state machine — AwaitingConnection transitions"
jj bookmark set main -r @
jj new
```

### Task 17: AwaitingRelease state transitions

**Files:**
- Modify: `protocol/src/ax25/state.rs`

Reference: Appendix C4 state 2.  Handle UA/DM (→ Disconnected),
T1 expiry (retry DISC or give up).

- [ ] **Step 1: Write failing tests**

Test: `AwaitingRelease { retry_count: 0 }.on_ua(ctx, ua_frame)` returns
`(Disconnected, outputs)` with `Timer(Stop(T1))` and
`Indication(DisconnectConfirm)`.

Test: `.on_dm(ctx, dm_frame)` returns `(Disconnected, outputs)` with
`Timer(Stop(T1))` and `Indication(DisconnectConfirm)`.

Test: `.on_t1_expired(ctx)` with retries remaining returns
`(AwaitingRelease { retry_count: 1 }, outputs)` with `Transmit(DISC)`.

Test: `.on_t1_expired(ctx)` with retries exhausted returns
`(Disconnected, outputs)` with `Indication(DisconnectConfirm)`.

Mark `#[ignore]`.

- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build and commit**

```bash
jj describe -m "protocol: AX.25 state machine — AwaitingRelease transitions"
jj bookmark set main -r @
jj new
```

### Task 18: Connected state — I-frame send/receive

**Files:**
- Modify: `protocol/src/ax25/state.rs`

Reference: Appendix C4 state 3, sections 6.4.1-6.4.2.

- [ ] **Step 1: Write failing tests**

Test send: `Connected { vs: SeqNum(0), .. }.on_data_request(ctx, b"hello")`
returns `(Connected { vs: SeqNum(1), .. }, outputs)` with
`Transmit(I-frame: N(S)=0, N(R)=V(R), info=b"hello")` and
`Timer(Start(T1))`.

Test receive: `Connected { vr: SeqNum(3), .. }.on_i_frame(ctx, iframe)`
where `iframe.ns == 3` returns `(Connected { vr: SeqNum(4), .. }, outputs)`
with `Indication(DataIndication(payload))`.  Output also includes
acknowledgment (either piggybacked or RR).

Test receive out-of-sequence: `Connected { vr: SeqNum(3), .. }`
receives I-frame with `ns == 5` → frame discarded, REJ sent with
N(R)=3 (implicit reject, section 6.4.4.1).

Test window full: send I-frames until `vs - va == window_size` → no
more sends, window is exhausted.

Mark `#[ignore]`.

- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build and commit**

```bash
jj describe -m "protocol: AX.25 state machine — Connected I-frame send/receive"
jj bookmark set main -r @
jj new
```

### Task 19: Connected state — supervisory frames (RR, RNR, REJ, SREJ)

**Files:**
- Modify: `protocol/src/ax25/state.rs`

Reference: Appendix C4 state 3, sections 6.4.3-6.4.10.

- [ ] **Step 1: Write failing tests**

Test RR received: `Connected { va: SeqNum(2), .. }` receives RR with
N(R)=5 → `va` advances to 5, T1 stopped (if all frames acked),
outputs may include `Timer(Stop(T1))`.

Test RNR received: peer is busy → set `peer_busy = true`, stop sending
I-frames.  Subsequent send attempts are held.

Test REJ received: `Connected` with outstanding I-frames at N(S)=3,4,5
receives REJ with N(R)=3 → retransmit from N(S)=3, `vs` reset to 3.

Test SREJ received: `Connected` receives SREJ with N(R)=4 →
retransmit only I-frame 4, continue sending new I-frames after.

Test sending RNR: `on_flow_off(ctx)` → `own_busy = true`, outputs
contain `Transmit(RNR)`.

Mark `#[ignore]`.

- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build and commit**

```bash
jj describe -m "protocol: AX.25 state machine — Connected supervisory frame handling"
jj bookmark set main -r @
jj new
```

### Task 20: Connected state — disconnect and link reset

**Files:**
- Modify: `protocol/src/ax25/state.rs`

Reference: Appendix C4 state 3, sections 6.3.4, 6.5.

- [ ] **Step 1: Write failing tests**

Test disconnect request: `Connected.on_disconnect_request(ctx)` returns
`(AwaitingRelease { retry_count: 0 }, outputs)` with `Transmit(DISC)`
and `Timer(Start(T1))`.

Test DISC received: `Connected.on_disc(ctx, disc_frame)` returns
`(Disconnected, outputs)` with `Transmit(UA)` and
`Indication(DisconnectIndication)`.

Test link reset (SABM received while connected):
`Connected { vs: SeqNum(5), vr: SeqNum(3), .. }.on_sabm_while_connected(ctx, sabm)`
returns `(Connected { vs: SeqNum(0), vr: SeqNum(0), va: SeqNum(0), .. }, outputs)`
with `Transmit(UA)`.  All sequence state reset, outstanding I-frames
discarded.

Mark `#[ignore]`.

- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build and commit**

```bash
jj describe -m "protocol: AX.25 state machine — disconnect and link reset"
jj bookmark set main -r @
jj new
```

### Task 21: TimerRecovery state

**Files:**
- Modify: `protocol/src/ax25/state.rs`

Wraps Connected.  T1 expiry triggers retransmission poll.  Recovery on
receiving ack for outstanding frames.

Reference: Appendix C4 state 4, section 6.4.11.

- [ ] **Step 1: Write failing tests**

Test T1 expiry: `TimerRecovery { inner: Connected { retry_count: 0, .. } }`
`.on_t1_expired(ctx)` returns `(TimerRecovery { inner: Connected {
retry_count: 1, .. } }, outputs)` with `Transmit(RR with P=1)` and
`Timer(Start(T1))`.

Test T1 expiry with retries exhausted: returns `(Disconnected, outputs)`
with `Indication(Error)` — link failure.

Test recovery: `TimerRecovery` receives RR response with F=1 and valid
N(R) → returns `(Connected { .. }, outputs)`, timer recovery complete.

Test I-frame during recovery: received I-frames are still processed
(delegated to Connected logic), but retransmission polling continues.

Mark `#[ignore]`.

- [ ] **Step 2: Implement (delegate to Connected where possible)**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build and commit**

```bash
jj describe -m "protocol: AX.25 state machine — TimerRecovery state"
jj bookmark set main -r @
jj new
```

### Task 22: XID parameter negotiation

**Files:**
- Modify: `protocol/src/ax25/state.rs` (or `protocol/src/ax25/xid.rs`)

XID command/response parsing and generation.  Negotiation of modulus,
window size, I-field length, ack timer, retries, HDLC optional functions.
v2.0 fallback when peer sends FRMR.

Reference: AX.25 v2.2 spec section 4.3.3.7, figure 4.5 (typical XID
frame with hex values), section 6.3.2.

- [ ] **Step 1: Write failing tests**

Test XID parsing: parse the exact XID frame from spec figure 4.6.
Verify extracted parameters: modulus=128, window_rx=2, ack_timer=4096ms,
retries=3, etc.

Test XID roundtrip: build XID with parameters → encode → parse →
same parameters.

Test negotiation: our params (window=7, modulus=128) vs peer params
(window=2, modulus=128) → negotiated result uses minimum of each.

Test v2.0 fallback: `Connected` in XID-pending state receives FRMR →
params reset to v2.0 defaults (mod-8, window=4, implicit REJ).

Mark `#[ignore]`.

- [ ] **Step 2: Implement XID parsing, encoding, and negotiation**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build and commit**

```bash
jj describe -m "protocol: AX.25 XID parameter negotiation"
jj bookmark set main -r @
jj new
```

### Task 23: Link runtime dispatch envelope

**Files:**
- Created: `protocol/src/ax25/link.rs`
- Modified: `protocol/src/ax25/mod.rs`

The `Link` enum wrapping all states lives in the protocol crate
(`ax25::link`) alongside the typed states it dispatches to.  This
keeps the runtime dispatch layer close to the types it wraps and
avoids leaking `pub(crate)` fields across crate boundaries.

The `Link` enum has a `handle(self, ctx, event) -> (Link, outputs)`
method that matches state × event and delegates to typed transitions.

- [ ] **Step 1: Write integration test**

Full connection lifecycle using `Link::handle`:
1. Start: `Link::Disconnected(Disconnected)`
2. `handle(connect_request)` → `Link::AwaitingConnection(_)`,
   outputs contain `Transmit(SABME)` and `Timer(Start(T1))`
3. `handle(ua_received)` → `Link::Connected(_)`,
   outputs contain `Indication(ConnectConfirm)`
4. `handle(data_request("hello"))` → `Link::Connected(_)`,
   outputs contain `Transmit(I-frame with "hello")`
5. `handle(disc_received)` → `Link::Disconnected`,
   outputs contain `Transmit(UA)` and `Indication(Disconnect)`

Assert exact state types and output contents at each step.

Mark `#[ignore]`.

- [ ] **Step 2: Implement Link enum and dispatch**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

```bash
jj describe -m "daemon: Link dispatch envelope with full lifecycle test"
jj bookmark set main -r @
jj new
```

---

## Phase 9: NET/ROM

### Task 24: NET/ROM header parsing

**Files:**
- Create: `protocol/src/netrom/mod.rs`
- Create: `protocol/src/netrom/header.rs`
- Modify: `protocol/src/lib.rs`

Network header (15 bytes) and transport header (5 bytes) parsing.
Per-opcode additional fields in the info payload.

**IMPORTANT:** NET/ROM callsign fields use the same 7-byte shifted-ASCII
encoding as AX.25 address subfields, but they are standalone fields —
the extension bit (bit 0 of the SSID byte) has NO chain-termination
meaning.  Create a dedicated `NodeAddress` type (or parsing function)
that reuses the shifted-ASCII character decoding from `WireId` but
ignores extension bit semantics.  Do NOT reuse `WireId::try_from`
directly — it interprets the extension bit as a chain marker.

Transport header bytes 2-3 are repurposed in connect-ack: they hold
the remote circuit index/ID instead of sequence numbers.  The choke
flag (bit 7 of opcode byte) means "connection refused" in connect-ack
but "stop sending" in information/info-ack.  These dual meanings must
be represented in the type system.

Reference: NET/ROM spec pages 1-4.

- [ ] **Step 1: Write failing tests with wire format vectors**

Test: parse 15-byte network header with known callsigns and TTL.
Verify `NodeAddress` correctly reads the station::Id from shifted ASCII
without treating the extension bit as a chain terminator.  Specifically,
test a case where the last callsign byte has bit 0 = 1 — this must
NOT be interpreted as "end of address chain" (it would be in AX.25).

Test: parse each transport opcode with correct field mapping.
Test: connect-ack with circuit index/ID in repurposed seq fields.
Test: choke flag on connect-ack = refusal; choke on info-ack = flow control.

Mark `#[ignore]`.

- [ ] **Step 2: Implement NodeAddress and header parsing**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Verify build and commit**

```bash
jj describe -m "protocol: NET/ROM header parsing with NodeAddress type"
jj bookmark set main -r @
jj new
```

### Task 25: NET/ROM routing table

**Files:**
- Create: `protocol/src/netrom/routing.rs`

Destination list, neighbor list, quality calculation, NODES broadcast
parsing/generation, obsolescence, route selection.

Reference: NET/ROM spec pages 5-9 (routing chapter).

- [ ] **Step 1: Write failing tests**

- Quality calculation: `[(200 * 192) + 128] / 256` == 150
- Trivial loop detection
- Max 3 routes per destination
- NODES broadcast round-trip: generate → parse → same routes

Mark `#[ignore]`.

- [ ] **Step 2: Implement routing table**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

### Task 26: NET/ROM transport circuit state machine

**Files:**
- Create: `protocol/src/netrom/transport.rs`

Typestate circuit manager: connect/disconnect/information/ack,
window management, selective NAK.

Reference: NET/ROM spec pages 2-4 (transport chapter).

- [ ] **Step 1: Write failing tests for connect/disconnect lifecycle**
- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

---

## Phase 10: Daemon Scaffolding

### Task 27: Proto compilation and gRPC client

**Files:**
- Create: `proto/modem.proto` (copy from timberwolf)
- Create: `build.rs`
- Modify: `Cargo.toml` (add tonic, prost, tokio, etc.)

Set up tonic-build to compile the modem proto.  Verify the generated
client code compiles.

- [ ] **Step 1: Copy proto and set up build.rs**
- [ ] **Step 2: Add dependencies to Cargo.toml**

Daemon `Cargo.toml` dependencies:
- `protocol = { path = "protocol" }`
- `tonic = { version = "0.12", features = ["tls"] }`
- `prost = "0.13"`
- `tokio = { version = "1", features = ["full"] }`
- `crossbeam-channel = "0.5"`
- `kdl = "6"`
- `tracing = "0.1"`
- `tracing-subscriber = { version = "0.3", features = ["env-filter"] }`
- `anyhow = "1"`
- `clap = { version = "4", features = ["derive"] }`

Build dependencies: `tonic-build = "0.12"`
- [ ] **Step 3: Verify build**

Run: `tools/check.sh`

- [ ] **Step 4: Commit**

### Task 28: KDL config parsing

**Files:**
- Create: `src/config.rs`
- Modify: `src/main.rs`
- Modify: `Cargo.toml` (add kdl)

Parse the KDL config into typed structs.  Validate callsigns, hamaddrs,
digipeat aliases at load time.

- [ ] **Step 1: Write failing tests with sample KDL**
- [ ] **Step 2: Implement config parsing**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

### Task 29: Modem adapter (async gRPC bridge)

**Files:**
- Create: `src/modem.rs`

Thin tokio runtime.  Single ReceiveFrames stream, demux by channel.
Per-port crossbeam senders for outbound frames → Transmit RPC.

- [ ] **Step 1: Implement modem adapter**
- [ ] **Step 2: Verify compiles**
- [ ] **Step 3: Commit**

---

## Phase 11: Port Thread and Integration

### Task 30: Port thread event loop

**Files:**
- Create: `src/port.rs`

Per-port OS thread with crossbeam::select! loop.  Frame classification,
digipeat/relay dispatch, AX.25 state machine routing, timer store.

- [ ] **Step 1: Implement port thread skeleton**
- [ ] **Step 2: Write integration test with mock channels**
- [ ] **Step 3: Verify**
- [ ] **Step 4: Commit**

### Task 31: Bridge forwarding

**Files:**
- Create: `src/bridge.rs`

Bridge rules from config.  Port threads hold sender handles to bridged
ports.  Raw byte forwarding.

- [ ] **Step 1: Write failing tests**
- [ ] **Step 2: Implement**
- [ ] **Step 3: Un-ignore, verify**
- [ ] **Step 4: Commit**

### Task 32: NET/ROM router thread

**Files:**
- Create: `src/router.rs`

Routing thread: receive PID=0xCF frames, route/forward, NODES broadcasts.

- [ ] **Step 1: Implement router thread**
- [ ] **Step 2: Write integration test**
- [ ] **Step 3: Verify**
- [ ] **Step 4: Commit**

### Task 33: Main startup and wiring

**Files:**
- Modify: `src/main.rs`

Parse config, connect to timberwolf, spawn modem adapter, spawn port
threads, spawn router, run until signal.

- [ ] **Step 1: Implement main**
- [ ] **Step 2: Manual smoke test with timberwolf**
- [ ] **Step 3: Commit**

```bash
jj describe -m "feat: complete daemon startup and integration"
jj bookmark set main -r @
jj new
```

---

## Build Order Summary

```
Task 1:  Workspace scaffolding
Task 2:  Callsign
Task 3:  Ssid + station::Id
Task 4:  station::WireId
Task 5:  ControlField + Pid
Task 6:  AX.25 Frame
Task 7:  AX.25 digipeat
Task 8:  ARNCE chars
Task 9:  HamAddr
Task 10: EUI conversion
Task 11: ARNGLL frame
Task 12: ARNGLL relay
Task 13: Frame classifier
Task 14: State machine types
Task 15-21: State machine transitions (incremental)
Task 22: XID negotiation
Task 23: Link dispatch envelope
Task 24: NET/ROM headers
Task 25: NET/ROM routing
Task 26: NET/ROM transport
Task 27: Proto + gRPC client
Task 28: Config parsing
Task 29: Modem adapter
Task 30: Port thread
Task 31: Bridge
Task 32: Router thread
Task 33: Main startup
```

Each task is independently committable.  The protocol crate (tasks 2-26)
can be built and tested entirely without the daemon.  The daemon crate
(tasks 27-33) depends on the protocol crate but can be built
incrementally.
