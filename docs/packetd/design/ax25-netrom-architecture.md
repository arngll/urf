# Multi-Protocol Packet Radio Node Architecture

## Problem

Build a packet radio infrastructure node that digipeats, bridges
multiple radio ports, and routes traffic.  The node supports both
AX.25 (v2.0/v2.2 with NET/ROM) and ARNGLL link-layer protocols.
It connects to the timberwolf softmodem via gRPC for Layer 1 services
(modulation, framing, FCS).  Everything above raw frame bytes is our
responsibility.

Supporting both protocols from the start keeps the architecture honest:
the abstraction boundaries must be protocol-generic where appropriate,
preventing AX.25-specific assumptions from leaking into layers that
should be agnostic.

AX.25 interoperability targets: LinBPQ/BPQ32 (v2.2), Linux kernel AX.25
(v2.0 only), JNOS2, and other standard amateur packet implementations.

ARNGLL: digipeating (relay) and bridging initially.  Higher-level
protocols over ARNGLL are deferred.

## Decisions

| Decision | Choice | Rationale |
|----------|--------|-----------|
| Node role | Digipeater, bridge, NET/ROM router | Infrastructure node; user-facing gateway deferred |
| Protocols | AX.25 (v2.0/v2.2) + ARNGLL | Multi-protocol from day one keeps abstractions honest |
| Port topology | Multi-port, static config, protocol-agnostic | Ports are the operator's: named in config and numbered by their order there, each on one channel of one modem in the `modem` table |
| Config format | KDL | Consistent with timberwolf |
| AX.25 version | v2.2, negotiated by XID before connecting; a tentative SABME where the peer answers the XID with DM or not at all, and the XID again once that brings the link up; v2.0 where the peer refuses the SABME or ignores that too | 6.3.2 of the 2017 revision and C5.2; Linux, JNOS2 and Direwolf answer no XID without a link and take the SABME at modulo 128 |
| Workspace | Two crates: `protocol` (lib) + `packetd` (bin) | Functional core / imperative shell |
| Concurrency | OS threads for ports and links; one tokio runtime, owned by `main`, for the modem client and the session server | Simple, debuggable; tonic requires tokio anyway |
| Digipeat/relay | Pure functions in protocol crate | Stateless frame transformation, per-protocol |
| Identity | Node callsign + hamaddr, optional per-port override | All protocols on any port |
| State machine | Typestate pattern with consume-and-produce transitions | Type-safe, pure, functional; stable Rust |
| License | ISC | The license of the whole workspace |

## Architecture

### Workspace Layout

```
packetd/
├── protocol/              # Library crate: pure, sync, no I/O
│   └── src/
│       ├── lib.rs         # Top-level frame classifier (classify())
│       ├── callsign.rs   # Callsign: the fundamental primitive
│       ├── station.rs    # Ssid, station::Id = Callsign + Ssid
│       ├── hamaddr/       # ARNCE encoding: Callsign → HamAddr
│       │   ├── mod.rs
│       │   ├── ham_addr.rs # HamAddr: 2-8 byte numeric callsign encoding
│       │   ├── ham_char.rs # Character set and encoding tables
│       │   └── eui.rs     # EUI-48 / EUI-64 conversion
│       ├── ax25/
│       │   ├── mod.rs
│       │   ├── recovery.rs # The reject mode and the window, settled together
│       │   ├── srej.rs    # The frames an SREJ lists
│       │   ├── n_n.rs     # n-N aliases
│       │   ├── preempt.rs # Preemptive digipeating
│       │   ├── state.rs   # Data-link state machine (typestate pattern)
│       │   ├── link.rs    # Link runtime dispatch envelope, answer_disconnected
│       │   ├── tx_window.rs
│       │   ├── xid.rs, compress.rs, segment.rs, timer.rs
│       │   └── connected_tests.rs
│       ├── arngll/
│       │   ├── mod.rs
│       │   ├── frame.rs   # FrameInfo, Direction, FCF, NetworkId, frame types
│       │   ├── hello.rs   # A switch's hello, MAC command 128
│       │   └── relay.rs   # Pure relay function
│       ├── netrom/
│       │   ├── mod.rs
│       │   ├── header.rs  # Network + transport header parsing
│       │   ├── routing.rs # Routing table, NODES broadcast, quality calc
│       │   └── transport.rs # Circuit state machine
│       └── rose/          # X.121 addresses, X.25 PLP packets
├── src/                   # Binary crate: daemon
│   ├── main.rs            # Startup, the runtime, thread spawning, shutdown
│   ├── config.rs          # KDL config parsing
│   ├── modem_adapter.rs   # Async gRPC bridge to the modem
│   ├── switch.rs          # switch::Handle (links, identities, listeners),
│   │                      #   run_management (link lifecycle)
│   ├── switch/table.rs    # The table of links and held calls
│   ├── switch/onward.rs   # Frames sent on between switched ports
│   ├── switch/spanning.rs # A switch's spanning tree: hellos, their timer
│   ├── port.rs            # port::Mac, the port's typed face
│   ├── port_thread.rs     # Thin per-port I/O thread
│   ├── link_thread.rs     # Per-link OS thread (state machine,
│   │                      #   timers, receive window, held frame)
│   ├── session.rs         # The link's end of a session: channels
│   │                      #   between link thread and session server
│   ├── listener.rs        # Who answers an incoming call
│   ├── api.rs, api/       # packet.v1, served with tonic
│   ├── metrics.rs         # OpenTelemetry OTLP counters
│   └── bin/
│       ├── ether.rs       # A modem with no radio in it (tests, interop)
│       ├── ipmodemd.rs    # A frame transport over UDP, shaped like a modem
│       └── call.rs        # Place a call through a node's session interface
├── proto/
│   └── modem.proto        # Copied from timberwolf
├── docs/packetd/formal/           # TLA+ models (ax25_connected, ax25_negotiation, ...)
└── build.rs               # tonic-build for proto compilation
```

The `packet.v1` proto is not here: it is `api/packet`, shared with
its clients, and [packet-api.md](packet-api.md) governs it.

**What a model is for.**  The models in `docs/packetd/formal` are checked
against the specification, not against the code.  Where a model and
the code disagree, the specification says which one is wrong, and it
is usually the code: a model changed to agree with the code asserts
nothing and hides what it was written to catch.  Where the code departs from the
specification on purpose, the model says so in the same breath, names what
decided it, and keeps checking the rest: the request we answer being the link
rather than staying outstanding is one such departure, and `ax25_collision.tla`
holds the evidence that decided it.

### Crate Boundaries

**`protocol`** — pure library, no async, no I/O, no network
dependencies.  Contains all protocol logic as data transformations:
ARNCE address encoding (`hamaddr` module), the AX.25 state machine, ARNGLL
frame parsing, digipeat/relay functions, NET/ROM and ROSE routing
and circuits, and FlexNet's neighbors' links, table of
destinations, finding of neighbors and paths through a node.  AX.25's
frames, and the formats NET/ROM, ROSE and FlexNet send above the link
layer (NET/ROM's headers and NODES broadcasts, ROSE's packets and
facilities, the messages between FlexNet nodes), are read and written by
the `codec` modules of `urf::ax25`, `urf::netrom`, `urf::rose` and
`urf::flexnet`, which other programs can use too: a client of the packet
interface reads a monitored frame's information field with them.  The
`hamaddr` module is a shared foundation used by ARNGLL frames, and later
by IPv6-over-ARNGLL address derivation.  Tested with unit tests and
property tests against known byte sequences.

**`packetd`** — binary crate.  Depends on `protocol`, `packet-api`,
`tonic`, `tokio`, `crossbeam`, `kdl`.  Contains the async modem
adapter and the session server, the OS threads for ports and links,
config parsing, and the orchestration logic.

### Protocol Crate Design

#### Wire Parsing

Every parser of a frame in the protocol crate and in `urf` is a [winnow](https://docs.rs/winnow)
parser.  The conventions, which `urf::codec` restates for the
code:

- **Input.**  Bytes are parsed through `codec::Input<'a>`, an alias for
  `winnow::stream::LocatingSlice<&'a [u8]>`.  The stream knows how far
  it has read, so a parser that must say where a frame stopped short,
  or how long the frame was, asks the stream rather than being handed
  the length by its caller.  Text (a callsign, an X.121 address, the
  INP3 RTT message) is parsed over `&str` or `&[u8]` the same way.
- **Shape.**  A parser is a function `fn(&mut Input<'_>) -> Result<T,
  Error>`, composed from winnow's primitives (`u8`, `be_u16`, `take`,
  `length_take`, `rest`, `eof`) and combinators (`seq!` for a fixed
  layout, `dispatch!` on a type byte, `repeat_till` for a list that must
  not stop quietly on a bad item).  Imperative control flow inside a
  parser function is winnow's own idiom and is used where it reads
  better than a combinator, as for an address chain that ends at an
  extension bit.  A type parsed in more than one place (`NodeAddress`,
  `WireId`, `HamAddr`) has one parser function that every caller uses.
- **Public surface.**  A type's `parse(&[u8]) -> Result<Self, Error>` is
  a one-line wrapper that builds the `Input` and runs the parser; a
  parser that leaves something behind for its caller (an ARNGLL header
  before its payload, a facilities block before the call user data)
  returns the remainder as a slice.  Callers outside the crate see no
  winnow type.
- **Errors.**  Each module's existing `Error` enum implements
  `winnow::error::ParserError<Input>` directly.  There is no `ErrMode`
  wrapping, no `cut_err`, and no backtracking: a wire format is decided
  by the bytes read so far, and the one place two parsers are tried in
  turn is `classify`, which tries them itself.  `ParserError::from_input`
  is the only error winnow raises on its own, and a parser reaches it
  only when a consuming primitive runs out of bytes, so it maps to the
  module's shortness variant, computed from the stream: `TooShort(offset
  + remaining)` where the enum reports the frame's length, `Truncated
  (offset)` where it reports a position.  Every other failure (a
  signature that is not one, a reserved mode, an opcode the crate does
  not speak) is raised explicitly by the parser function that saw it.
  A primitive whose failure means something other than what that
  module's `from_input` says (`literal`, `verify`, `one_of`, `eof` in
  the middle of input) is not used; the byte is read and checked in
  the open.  The exception is a parser whose every failure means one
  thing, where `from_input` says exactly that and the primitives are
  free: an RTT message that is not one (a local `NotRtt` error), a
  HAM-64 address whose length is wrong (`eof` after the chunks), a
  text where a digit or a callsign character was wanted (the character
  found is the error).
- **Byte layouts.**  A byte whose bits are fields (the SSID byte, the
  control bytes, the ARNGLL frame control field) is declared once with
  `bitfield-struct`, which names each field's width and position and
  generates both directions.  The winnow parser produces the layout type
  (`u8.map(FcfMsb::from_bits)`), and the encoder is its `into_bits`, so
  the two cannot disagree.  Winnow's bit-level parsers are not used:
  they read most-significant-bit first, the reverse of how AX.25 numbers
  its fields, and they have no writer.

No error is invented, no wrapper is unwrapped, and no length is patched
back after the fact.

#### Frame Classification

Ports are protocol-agnostic.  The physical layer (timberwolf) tells us
how a frame was modulated and framed (AFSK1200/HDLC, G3RUH/FX.25,
IL2P) but not what link-layer protocol the bytes contain.  Just as
Ethernet doesn't know whether a frame holds IPv4, IPv6, or IPX, a
radio port doesn't know whether it received AX.25 or ARNGLL.

The protocol crate provides a top-level classifier:

```rust
pub enum LinkFrame {
    Ax25(ax25::Addressed),
    Arngll(arngll::FrameInfo, Vec<u8>),
}

pub fn classify(raw: &[u8]) -> Result<LinkFrame, FrameError>
```

An AX.25 frame is classified to its addresses only.  `Addressed` holds
destination, source and digipeaters parsed, and the rest of the frame
as bytes, because the width of an I- or S-frame's control field is the
link's negotiated modulus, which nothing outside the link knows.  The
switch routes and digipeats on the addresses and re-emits the rest as
it came; the link thread finishes the parse with
`Addressed::into_frame(modulus)` under its own modulus.  A U-frame's
control field is one byte under either modulus, so
`Addressed::unnumbered` tells the switch whether a frame asks for a
connection, and for which version, before any link exists, and
`Addressed::ui` gives a UI frame's parts, its addresses, its PID and
its information sliced from the frame's own bytes, for the endpoints
that listen for UI frames, the router's NODES broadcasts and the
duplicate check of a digipeat by alias, without a parse that could
fail.

Discrimination heuristic:
- AX.25: the first 6 bytes of the destination address have bit 0 = 0
  (HDLC extension bit), and contain shifted uppercase ASCII.  The 7th
  byte (SSID) also has bit 0 = 0 (unless it's the last address subfield).
  Minimum frame size: 15 bytes (14 address + 1 control).
- ARNGLL: first byte bits 7-6 are the version (0x0 experimental, 0x1
  release).  Bits 5-4 are frame type (0-3).  The combination of version
  and type fields produces values that don't overlap with valid AX.25
  shifted-ASCII first bytes for version 0 (0x00-0x3F).  Version 1
  (0x40-0x7F) overlaps with AX.25 shifted digits; disambiguation uses
  the second byte (ARNGLL FCF LSB has flag bits; AX.25 second address
  byte is another shifted character).

The classifier is a pure function.  If both parsers reject the frame,
return `FrameError`.

#### `callsign` (top-level primitive)

- **`Callsign`** — newtype over `[u8; 6]`, uppercase ASCII only.
  `FromStr` validates and pads.  Display impl strips padding.
  The operator's license call.  This is the fundamental atom of
  amateur radio identity — used in station IDs, NET/ROM node
  identities, routing tables, ARNCE encoding, and config.

#### `station`

- **`Ssid`** — newtype over `u8` (0-15).  Secondary Station Identifier.
- **`station::Id`** — `Callsign` + `Ssid`.  The logical identity of a
  station on the air.  Protocol-agnostic: used for matching, routing,
  display, config.  Two frames from the same station compare equal by
  `Id` regardless of any protocol-specific metadata bits.

#### `urf::ax25::codec`

Core types for AX.25 frame parsing and encoding:

Frames use `station::WireId` for addressing.  No intermediate
"address field" struct — the frame has destination, source, and
digipeaters as direct fields:

- **`station::WireId`** — the on-wire 7-byte address subfield: a
  `station::Id` plus AX.25 metadata (`c` for command/response,
  `h` for has-been-repeated, `reserved` bits).  The extension bit
  (end-of-address-chain marker) is handled during frame encoding/
  decoding, not stored per entry.
- **`Frame`** — destination `WireId` + source `WireId` +
  digipeaters `Vec<WireId>` + a `Body`: what follows the addresses,
  by frame kind.  `Body::I` holds N(S), N(R), P, a `Pid` and the
  info; `Body::S` its kind, N(R), P/F and any info; `Body::U` its
  kind, an `Unnumbered`, P/F and the info.  `Unnumbered::Ui` holds
  the UI frame's `Pid`; no other kind has one.  An I
  or a UI frame always has a PID: one with nothing after its control
  field does not parse (`Error::TooShort`).  A link drops such an I
  frame as it drops any frame it cannot read; a UI frame's control
  field is one byte under either modulus, so `Addressed::parse`
  refuses one with no PID, as it refuses a U frame of a kind it does
  not know, and the switch drops it unrouted, as JNOS2 drops a UI
  frame with no PID (`2.0q/ax25.c:997-1003`).  `Frame::control()`
  gives the `ControlField` the body was read from.  `CommandResponse` is
  derived from the `c` fields of destination and source, not stored
  separately.  Encodes/decodes the HDLC extension bit chain per
  AX.25 sections 3.12.1-3.12.5.
- **`Modulus`** — `Mod8` or `Mod128`.  Determines sequence number range,
  control field encoding width, and maximum window size.
- **`Seq`** — sequence number composed with its `Modulus` at construction
  time.  Holds `value: u8` and `modulus: Modulus`.  Provides `next()`
  (wrapping increment), `distance_from()` (modular subtraction), and
  `in_window(va, vs)` (modular range check for N(R) validation).
- **`Poll`** / **`Final`** — domain enums for the P/F bit.  `Poll`
  (`Poll` / `NoPoll`) is used in command frame constructors; `Final`
  (`Final` / `NotFinal`) in response frame constructors.  Eliminates
  bare booleans at the API boundary.
- **`ControlField`** — enum over I/S/U frame types with their fields:
  - `I { ns: Seq, nr: Seq, poll: bool }` (mod-8; mod-128 pending)
  - `S { kind: SupervisoryKind, nr: Seq, poll_final: bool }`
  - `U { kind: UnnumberedKind, poll_final: bool }`
- **Frame constructors** — `Frame::command_u`, `command_i`, `command_s`
  accept `Poll`; `Frame::response_u`, `response_s` accept `Final`.
  `command_u` and `response_u` take an `Unnumbered`, so a UI frame
  is built with its PID.
  The P/F enums are collapsed to `bool` inside `ControlField` (wire
  level) — the type safety lives at the construction API, not the
  stored representation.
- **`Pid`** — enum for protocol identifiers (0xCF = NET/ROM, 0xF0 = no
  L3, 0x08 = segment, etc.).
- **`CommandResponse`** — derived from `c` fields of destination and
  source `WireId`: `Command`, `Response`, `OldVersion` (both C values
  same).  Method on `Frame`, not stored.

Bit ordering: timberwolf delivers bytes after HDLC bit-unstuffing and
FCS verification.  The payload bytes are already in octet form with
LSbit-first ordering within each octet.  We parse octets directly.

#### `ax25::state`

The AX.25 data-link state machine, faithful to the SDL in Appendix C4
(Data-Link State Machine) of the v2.2 spec.  Implemented using the
typestate pattern: each protocol state is a distinct Rust type, and
transition methods consume the current state and return the next state.

##### State Types

Each AX.25 state is a separate struct holding only the data relevant
to that state:

```rust
pub struct Disconnected;

pub struct XidSent {
    retry_count: u8,
}

pub struct Asking<M: Asked> {  // a SABM or a SABME out; which is the
                               // type, not a field
    requests: NonZeroU8,       // how many have been sent
    asked: PhantomData<M>,
    disconnect_requested: bool, // the session hung up meanwhile
}
pub type SabmSent = Asking<Sabm>;    // modulo 8 when it comes up
pub type SabmeSent = Asking<Sabme>;  // modulo 128

pub struct AwaitingRelease {
    retry_count: u8,
}

pub struct Connected {
    vs: Seq,                 // V(S): next N(S) to assign
    vr: Seq,                 // V(R): next expected N(S)
    va: Seq,                 // V(A): last acknowledged N(S)
    modulus: Modulus,
    reject_mode: RejectMode, // Rej, Srej or SrejMultiframe, as settled
    peer_busy: bool,
    own_busy: bool,
    ack_pending: bool,
    rejected: Rejected,      // Nothing, Rej, or Srej and the frames asked for
    retry_count: u8,
    pending_iframes: VecDeque<PendingIframe>,
}

pub struct TimerRecovery {
    inner: Connected,
}
```

Fields are `pub(crate)` — the state machine API
is the transition methods, not field access.

`TimerRecovery` wraps `Connected` because they share nearly identical
data and event handling.  Shared logic lives in methods on `Connected`
that `TimerRecovery` delegates to via `Deref` or explicit forwarding.

##### Shared Context

Negotiated parameters and link identity are held separately from
state, threaded through transition methods by reference:

```rust
pub struct LinkContext {
    pub local_id: station::Id,
    pub remote_id: station::Id,
    pub params: NegotiatedParams,
    pub configured: NegotiatedParams,  // what the port gave: a reset starts over from it
}

pub struct NegotiatedParams {
    recovery: Recovery,         // the reject mode, k, and the modulus (8 or 128) k is counted under
    max_info_len: u16,          // N1: max I-field octets
    ack_timeout: Duration,      // T1, floored by the channel
    resp_delay: Duration,       // T2
    idle_timeout: Duration,     // T3
    max_retries: u8,            // N2
    retries_restart: RetriesRestart,  // when the count toward N2 starts over
    missing_frame_limit: Option<NonZeroU8>,  // polls answered with one frame missing
}
```

`WindowSize` is `Mod8(Window<7>)` or `Mod128(Window<127>)`, so a window
no smaller than its modulus cannot be built and the modulus is read
from it (`NegotiatedParams::modulus`); there is no second field to
disagree with it.  A peer's SABM(E) on a link that is up starts it over
at the modulus asked for from `configured`, as the SDL's "set version"
has it, rather than keeping what an XID settled: a mod-128 window of 32
cannot be kept into a SABM's modulo 8.

`Recovery` holds the reject mode and the window together, because the first
limits the second.  Its one constructor narrows the window to half the
modulus under selective reject, to 4 at modulo 8 and 64 at modulo 128, and
leaves it alone under implicit reject.  Every way a link comes by its
parameters goes through that constructor, so no link runs selective reject
with a larger window, and no XID offers it with one.  "XID Parameter
Negotiation" below gives the reason for the limit.

##### Transition Pattern

Two method patterns:

**State-changing transitions** consume `self` and return
`(NextState, Effects)`.  The return type documents which state the
transition leads to.  One that ends on a link that is up has put its
frames, the UA among them, into the new state's send window, and
returns `WindowEffects` in place of `Effects`, as the in-state
operations below do:

```rust
impl Disconnected {
    pub fn on_connect_request(self, ctx: &mut LinkContext)
        -> ConnectRequestResult
    pub fn on_sabm(self, ctx: &mut LinkContext, frame: &Frame)
        -> (Connected, WindowEffects)
}

impl Connected {
    pub fn on_disc(self, ctx: &LinkContext, frame: &Frame)
        -> (Disconnected, Effects)
    pub fn on_disconnect_request(self, ctx: &LinkContext)
        -> (AwaitingRelease, Effects)
}
```

**In-state operations** use `&mut self` and return only effects,
because the state type does not change.  A link that is up puts
every frame it composes into its send window, which `Link` drains
when it may transmit, so these return `WindowEffects` -- timers,
indications and the round trip, with no frames -- and `Link`
makes the full `Effects` from them.  One that sets none of these
returns nothing:

```rust
impl Connected {
    pub fn on_i_frame(&mut self, ctx: &LinkContext, frame: IFrame)
        -> WindowEffects
    pub fn on_s_frame(&mut self, ctx: &LinkContext, frame: SFrame)
        -> WindowEffects
    pub fn on_data_request(&mut self, ctx: &LinkContext, data: Bytes)
        -> Result<WindowEffects, Bytes>
    pub fn on_t2_expired(&mut self, ctx: &LinkContext)
}
```

**Branching transitions** (where multiple next states are possible)
return a state-specific enum:

```rust
pub enum ConnectRequestResult {
    Xid(XidSent, Effects),
    Sabm(SabmSent, Effects),
    Sabme(SabmeSent, Effects),
}

pub enum XidSentT1Result {
    Retry(XidSent, Effects),
    Asked(ConnectRequestResult),
    GiveUp(Disconnected, Effects),
}

/// T1 with something unanswered, from any state that asks again:
/// SabmSent, SabmeSent, AwaitingRelease and TimerRecovery answer it.
pub enum Retry<S, E = Effects> {
    Again(S, E),
    GiveUp(Disconnected, Effects),
}
```

TimerRecovery answers it with `Retry<TimerRecovery, WindowEffects>`:
the enquiry goes into its send window like every other frame of a
link that is up.

The `Link` enum in `ax25::link` dispatches events to these typed
methods at runtime.

##### Runtime Dispatch Envelope

The port thread holds links as a runtime enum that wraps the typed
states.  This is the only place where dynamic dispatch occurs:

```rust
pub enum Link {
    Disconnected(Disconnected),
    Settling(Settling),
    XidAnswered(XidAnswered),
    XidSent(XidSent),
    SabmSent(SabmSent),
    SabmeSent(SabmeSent),
    SabmeTried(SabmeTried),
    SabmeRefused(SabmeRefused),
    AwaitingRelease(AwaitingRelease),
    Connected(Connected),
    TimerRecovery(TimerRecovery),
}
```

The `Link` enum lives in the protocol crate (`ax25::link`) alongside
the typed states it wraps.  It dispatches an event via a single method,
and a second one takes the turn that a DAMA master's poll gives the link
(see DAMA slave, below):

```rust
pub enum Event {
    ConnectRequest,
    DisconnectRequest,
    DataRequest(Pid, Bytes),
    FrameReceived(Frame),
    T1Expired,
    T2Expired,
    T3Expired,
    LifetimeExpired,
}

impl Link {
    pub fn handle(self, ctx: &mut LinkContext, event: Event)
        -> (Link, Effects)
    pub fn take_turn(self, ctx: &mut LinkContext)
        -> (Link, Effects)
}
```

`handle` matches on `(state, event)`, calls the appropriate typed
transition method on the inner state, wraps the result back into
`Link`, and returns it with the effects.  The daemon's port thread
uses this without needing to know which state the link is in.

Connected and TimerRecovery dispatch to a `Transition`, so that the
type says a link that stays up sends nothing but what its window
holds:

```rust
enum Up {
    Connected(Connected),
    TimerRecovery(TimerRecovery),
}

enum Transition {
    Up(Up, WindowEffects),
    Disconnected(Disconnected, Effects),
    AwaitingRelease(AwaitingRelease, Effects),
    Asked(ConnectRequestResult),
}
```

`Up` is the link still up, its frames in its send window.  The others
are the states it can go to instead, with the frames that go with
them: `Disconnected` on DISC, DM, a SABME refused or N2 tries given
up; `AwaitingRelease` on a disconnect request; `Asked` on an FRMR or an
I field longer than the link takes, whose `ConnectRequestResult` names
the state the restart goes to.  An up state is not among them, so the
type rules out a link that leaves and stays up.

Unhandled (state, event) combinations return the state unchanged with
`Effects::EMPTY` — the port thread does not need to enumerate all
combinations.

##### Effects

Each transition returns a structured `Effects` value rather than a
bag of mixed output variants.  The field types encode the cardinality
constraints — at most one transmit action, up to two timer operations,
and at most one indication — making effect patterns compiler-checked.

```rust
pub struct Effects {
    pub transmit: Transmit,
    pub timers: Timers,
    pub indication: Option<Indication>,
}

pub enum Transmit {
    None,
    Send(Frame),
    Retransmit(Vec<Frame>),  // REJ recovery only
}

/// At most one change per timer, as every machine in the crate says
/// it; built as `Timers::stop(T3).and_start(T1, t1)`.
pub struct Timers {
    pub t1: Option<TimerChange>,
    pub t2: Option<TimerChange>,
    pub t3: Option<TimerChange>,
    pub lifetime: Option<TimerChange>,
}

pub enum TimerChange {   // crate::timers, shared with NET/ROM and ROSE
    Start(Duration),     // start, or start over
    Stop,
}

pub enum TimerId { T1, T2, T3, Lifetime }
```

`Effects::EMPTY` is a const with all fields at their zero/none values,
used with struct update syntax: `Effects { transmit: vec![frame], ..Effects::EMPTY }`.

##### Version Negotiation

The two texts of AX.25 2.2 disagree about when stations negotiate.
Section 6.3.2 of the 2017 revision says "Parameter negotiation occurs
only before the connection is made.  It is accomplished by sending the
XID command frame and receiving the XID response frame...  The receipt
of an XID response from the other station establishes that both stations
are using AX.25 version 2.2 or higher."  The same section of the 1998
text says "Parameter negotiation occurs at any time", and appendix C5.3,
which both have, sends the initiator's XID after the UA.

There are stations of both kinds.  LinBPQ follows the 2017 order: it
sends its XID before its SABM, answers one from a station it has no link
with, and drops a session when an XID for it arrives.  Direwolf follows
the 1998 order: it calls with SABME, sends its XID once it has the UA,
and answers an XID only on a link that is up.  JNOS2 too answers an XID
only on a link that is up.

A call to a station nobody has named therefore asks first and connects
second, in the 2017 order, because an XID on a link would cost the link
with LinBPQ.  Where the XID settles nothing and a SABME brings the link
up at modulo 128 all the same, the XID is asked again on the link, in
the 1998 order (step 7).  LinBPQ never comes that far, since it answers
the first XID and refuses every SABME.  An operator who knows that a
station follows the 1998 order names it `v22-`, and the call opens with
the SABME.  The state's type says which command is out.

1. Send the XID command with what this station can do
   (`XidParams::capabilities`), enter `XidSent`, start T1.  Nothing is
   committed to: no SABM(E) of this call is out, and the call asks for
   one modulus.  A frame from an earlier call can still be in flight,
   and nothing in a U frame tells it from this call's; see "Both ends
   calling at once" below.
2. XID response received → both stations are v2.2, and
   `XidParams::negotiate` says what they agree to: modulus, window
   size, I-field length, ack timer, retries, HDLC optional functions.
   `LinkContext::params` takes them.
3. Agreed modulo 128 → send SABME, enter `SabmeSent`.  Agreed modulo 8
   -- which a v2.2 station may ask for -- → send SABM, enter
   `SabmSent`.  A UA to either is the link, at that modulus, and 4.3.3.2
   makes the UA to a SABME acceptance of modulo 128.
4. FRMR to the XID → it may be LinBPQ, which reads the HDLC field most
   significant octet first and FRMRs an XID that does not then hold the
   four always-one bits, modulo 8 and SREJ multiframe
   (`L2Code.c:900-918`, `cheaders.h:207-212`), which is every XID in
   figure 4.6's order.  So the XID is asked once more, the field written
   LinBPQ's way (`Order::Reversed`) and offering modulo 8, modulo 128 and
   SREJ multiframe, and LinBPQ answers it: a v2.2 link at modulo 8.  A
   station that answered the first never sees the second.  An FRMR to
   that one is a station older than v2.2 (4.3.3.2): section 6.3.2's
   default set stands, modulo 8 among it, and the connection is made
   with SABM, after exactly two XIDs.  DM to the XID →
   a station with no link, Linux `net/ax25` with no XID code at all or
   JNOS2 with no link up (`lapb.c`, `LAPB_DISCONNECTED`'s default arm),
   answering a command it has no state for.  C5.2 takes only an FRMR
   to the XID to mean v2.0, and C4.1 has a station with no link answer
   any command but SABM(E) with DM, so the DM says nothing of the
   version: the station is asked with a tentative SABME
   (`SabmeTried`, `Asking<Tentative>`) at `defaults_at(Mod128)`.  A UA
   makes the link at modulo 128, which Linux and JNOS2 give.  A DM or
   FRMR to it is the version refused, not the call: nothing was
   settled, so section 6.3.2's default set stands and the call goes on
   with SABM.  That is how Direwolf treats a DM to its SABME
   (`ax25_link.c`, `dm_frame` in state 5), having found that the
   KPC-3+ answers a SABME with DM rather than the FRMR the v2.0 text
   asks for, and a v2.0 TNC that DMs our XID DMs the SABME too.
   The SABM waits for T1: a DM carries nothing to say
   which command it answers, and a channel that copies frames can
   deliver a second copy of the DM to the XID after the SABME has gone
   out.  Taken for a refusal at once, it would send the SABM and bring
   this end up at modulo 8 on the UA the peer sent the SABME, the peer
   at 128.  So the DM marks the SABME refused (`SabmeRefused`,
   `Asking<Refused>`), a UA before T1 is still the link at 128, and at
   T1 the SABM goes; a KPC-3+ costs one T1.  A copy that outlives a
   whole T1 is the stale-frame class that `ax25_collision_stale.cfg`
   records, and the paired proptest that found this copies frames
   within a T1.  A SABME that an XID response settled is different:
   the peer said it takes one, and a DM to it refuses the call.  Under
   `v22` the operator said the station negotiates, so a DM, an FRMR to
   both XIDs, or an answer that cannot be read fails the call, as
   silence does (step 5), rather than taking it for v2.0;
   `ax25_negotiation.tla`'s `V22IsV22` holds it to that.
5. The XID unanswered after `xid_max_retries` repeats (default 1,
   `xid_retries` in the port's `ax25` block) → silence is not refusal,
   and it does not say what the station speaks either.  Direwolf takes
   a SABME and negotiates, but it answers an XID only on a link that is
   up, and Linux says nothing to an XID for the callsign of a listening
   socket and gives modulo 128 to the SABME that follows.  So under
   `auto` silence leads where a DM does, to the tentative SABME of
   step 4 (`ask_tentatively`).  Under `v22` the operator said this
   station negotiates, so failing to is a failed call.

   A station that is silent to the SABME as well is one that ignores
   what it does not know, as some TNCs do, or one that is not there.
   The SABME is asked N2 times like any other request, and after the
   last of them the call goes on with SABM at 6.3.2's default set, which
   is asked N2 times in its turn (`SabmeTried::on_silence`).  N2 counts
   the requests themselves and not the repeats of the first: Establish
   Data Link sets RC to 1 (C4.7a), and T1 running out with RC at N2 ends
   the asking (C4.2, C4.6).  `Asking::requests` is therefore how many
   have gone out, which is never none, and what a session is told of
   its call's attempts is that number and N2.  The port's
   limit on the tries of one call, where it sets one, counts the XIDs,
   the SABMEs and the SABMs together and may end the call before the
   SABM is reached.  A station that ignores SABME therefore costs a
   whole N2 of waiting on every call, and `v20` is how the operator
   saves it.

   The step from SABME to SABM on silence has a hazard that the wait
   after a DM does not.  The peer may have taken a SABME and its UA may
   be late or the last of several.  If that UA arrives after the SABM
   has gone, this end takes it for the answer to the SABM and comes up
   at modulo 8, and if the SABM is lost the peer stays at modulo 128.
   Neither end can read the other's numbered frames until one of them
   answers with FRMR and the link is asked for again.  It takes N2
   SABMEs whose answers are all lost or late, and then the loss of the
   SABM, and the owner accepted it for the sake of the stations that
   ignore SABME.  `ax25_negotiation_late_ua.cfg` records it for one
   station, and `ax25_collision_late_ua.cfg` finds it between two
   packetd when a frame can outlive one T1 expiry.

   The XID is repeated once, not three times: section 6.3.2 gives the
   negotiation no retry count, and what asking costs falls on the
   station that answers none.  LinBPQ ignores an XID for a station it
   already holds a link with -- which is every node it exchanges NET/ROM
   with, and any station called twice inside its `IDLETIME` -- so two T1
   expiries is what that peer costs.  It is waited for by its own size rather
   than by T1: `RttEstimator::t1_for` times a question as long as it and
   its answer take on the channel, plus the response delay the link
   already allows a peer for answering, and never longer than T1.  T1 is
   what a longest frame costs -- at 1200 baud with 256-octet frames it
   is six seconds on a fresh link, twice the configured three -- and
   waiting that for a fifty-octet question buys nothing when failing
   costs only the negotiation.  The exchange takes a little over
   two seconds to give up on.
6. DM or FRMR to the SABM(E) → the peer refuses the *call*.  Nothing
   falls back: either the negotiation said this station takes what was
   asked for, or the operator said so with `v20+` and was wrong.  Asking
   again with a different SABM(E) would put a second modulus into a
   session that has already settled one, which is the hazard
   `ax25_collision.tla` measures.
7. A UA brings the link up.  If an XID response settled the SABM(E) that
   it answers, there is nothing left to ask.  If the link came up at
   modulo 128 by this station's own SABME with nothing settled, under
   `auto` or `v22-`, the link asks an XID now and is in `Negotiating`
   until that is answered or given up.  The same holds where the peer's
   SABME crossed ours and is what brought the link up.  A link that the
   peer called, a link at modulo 8, and a link to a station named `v20`,
   `v20+` or `v22` never ask.

`Negotiating` holds a `Connected` as `TimerRecovery` does, and the link
is up in it: the session is told so when the UA arrives.  The XID
command names what the port gives the link and the link's own modulus,
which the SABME settled and an XID does not reopen.  The peer's I frames
are taken and acknowledged, its polls are answered, and its DISC, DM,
SABM(E) or FRMR does what it does on any link that is up.  What the
session writes is held and goes when the state ends, because an
agreement can change how the contents of a frame are read, compression
being the case, and for both ends that has to change at one point in the
stream.

Since no I frame of ours is out, T1 is free, and it times the XID for as
long as it does with no link (step 5).  A response with F set settles
what the two offers agree on (`Connected::settle`) and ends the state.
A response that cannot be read, or that names only modulo 8, settles
nothing and ends it too.  A response with F clear answers no command of
ours, which had P set, and is error D as in C5.2.  When the last of the
`xid_max_retries` repeats goes unanswered the state ends and the link
stays up on the parameters it came up with, so a station that ignores
the XID, as Linux does, costs its two waits and not the link.  A peer
that said RNR meanwhile is asked how it stands one T1 after the state
ends, since T1 was timing the XID until then.

A station that answers the XID with FRMR has the link asked for again,
as after an FRMR on any link that is up, and the link that comes up then
asks no XID.  Without that exception such a station would be asked,
refuse and be called again for ever.

Two stations may both ask, where their SABMEs crossed.  Each answers the
other's command and applies what the two offers agree on, and then
applies the same again when the response to its own arrives.  Both end
with the same parameters because both compute them from the same two
offers, what each port gives its link, and neither offer changes when an
agreement is applied.

A caller whose XID was answered and never heard the answer goes on to
the tentative SABME (step 5).  Where the answer named modulo 128 too, the
station called cannot tell that SABME from one that follows its answer,
and has settled what the caller has not.  The XID that the caller then
asks on the link puts the two right.

A response lost every time it is sent there as well leaves the two ends
apart: the peer runs what it agreed to, and this end what the link came
up with.  The same is true for a moment on every such link, until the
response arrives.  The peer may then send with SREJ where this end sends
REJ, or in larger segments.  Both are read by the frame that carries them and not by the
agreement, except that this end does not reassemble segments on a link
where it has settled nothing (6.6).

A DAMA slave leaves `Negotiating` when its master first speaks, as it
leaves timer recovery, because T1 says nothing under a master and the
wait for the response would have no end.  A link that comes up under a
master asks nothing.

The cost of an `auto` call is the exchanges that go unanswered.  At 1200
baud an XID waits 1.14 seconds, 0.64 for the command and its answer on
the air and 0.5 for the peer's response delay:

| Peer | Before the SABM(E) | After the UA, before the first data |
|------|--------------------|-------------------------------------|
| LinBPQ | an FRMR and an answered XID | nothing |
| JNOS2 | a DM | an answered XID |
| Direwolf | two waits, 2.28 s | an answered XID |
| Linux, the port's callsign | a DM | two waits, 2.28 s |
| Linux, a listening socket's callsign | two waits, 2.28 s | two waits, 2.28 s |

`v22-` takes away what comes before the SABME, which is what Direwolf
and JNOS2 want.  When a station that was silent to the XID before the
link answers the one on it, packetd logs that at info beside the line
that says the link is up, and says that naming the station `v22-` saves
the wait (`Indication::XidAnsweredOnlyOnTheLink`).  `v20+` takes away both, and is right for Linux, which
has no XID to answer with.

What XID has no field for stays the port's whatever the outcome: the
response delay (T2), the idle timeout (T3) and how often an XID is
asked again.  An answer, a silent or refusing peer's default set, and
an XID on a link that is up each replace what is negotiated and
keep those (`NegotiatedParams::settled`).  What is settled
is what the link runs: `LinkContext::settle` takes it and times the
link afresh, T1 being the greater of the two offered (6.3.2), as far as
a peer may raise it (see `XidParams::negotiate`), and N1
the longest frame the channel floor is measured from.

T1 and N2 are settled between two offers, each the greater of them
(6.3.2).  A station that refuses the XID or does not answer it has
offered nothing, so the port's `t1` and `n2` stand for the tentative
SABME and for the SABM that follows it, as they do on a link the other
station asked for and on a call under `v20` or `v20+`
(`LinkContext::settle_unanswered`).  The rest of the default set is as
6.3.2 gives it: implicit reject, 256 octets, and a window of 4 at
modulo 8 and 32 at modulo 128, each still bounded by the port's own.

Per-link state: each data-link instance tracks its negotiated parameters
independently.  Some peers may be v2.2, others v2.0 simultaneously.

This handshake is modeled in `docs/packetd/formal/ax25_negotiation.tla`,
which the state machine must keep agreeing with; the data transfer it
leads to is `ax25_connected.tla`, checked at both moduli
(`ax25_connected.cfg`, `ax25_connected_mod128.cfg`).

The daemon's default is `auto`: negotiate, and let the answer decide.
A SABME from a peer this station speaks v2.0 to (`v20` for that peer) is
refused with DM in every state, F echoing P, and nothing is
renegotiated.  `Version::speaks_v22` is the one rule.
Where the link was up, Connected or TimerRecovery, it comes down: T1
and T3 stop, the machine reports `Indication::ConnectRefused`, and
the link thread closes the session with `LinkFailure`.  The switch
asks the same rule before it offers a call to a listener, so a caller
the link would refuse is refused with nothing built and nobody told;
refusing is only honest while the peer has not been told otherwise.
The model has the transition as `PeerSabmeRefused`.

Every frame the switch will not build a link for is answered the same
way, by `Link::answer_disconnected`: the Disconnected state's own
handling, run once, with no machine kept.  A SABM or SABME that is
refused, for want of a listener, of room, or of a v2.2 link, gets DM
with F copied from P; so does a DISC for a link that has already gone,
whether or not P is set (the SDL's state 0, as Direwolf has it,
answers either way), and so does an I, RR, RNR or REJ command; a
response, or an SREJ, gets nothing.  The switch composes no frames
itself.  The answer goes back through the
digipeaters the frame came by, in reverse and none marked, as the
frames of a link that frame had opened would, so a caller that cannot
hear this station directly still hears the refusal.

A UI frame carries its data outside any link: the switch delivers it to
the endpoint bound to its destination, if there is one, as soon as the
frame is heard, whether or not there is a link with its sender.  Its
poll, though, asks about the link, and what answers it depends on the
state of the link, so the frame goes to the link when there is one and
to `Link::answer_disconnected` when there is none.  A link that is up,
recovering or not, answers with a response RR, or RNR while its receiver
is busy, with F set at V(R) (4.3.3.6, and the Enquiry Response of
C4.7a), and nothing about the link changes except that the answer
carries any acknowledgment it owed.  The answer is never the SREJ or REJ
that a polled I or S frame may draw, the figure giving those to I, RR
and RNR frames alone.  Every other state answers DM with F set and stays
as it was, as C4.1 to C4.3 have it.  Figure C4.6a, for a link whose
SABME is out, has the branches of its test of P the other way round, so
that the UI frame without P is the one answered; that is taken for a
drawing error, the text and the other figures agreeing.  The state
matters because a DM ends the peer's side of a link that is up, so a
station that polled with a UI frame would otherwise lose the link it
asked about.  A UI frame without P asks nothing of a link and does not
reach one.

A TEST command asks whether the station is there and changes no link, so
the station answers it at once, whether or not it has a link with the
sender, and no link sees it (`Link::answer_disconnected`).  The answer
is a TEST response with F copied from P and the information field
returned, as 4.3.3.8 has it.  With no link, C4.1 would have it answered
DM as one of "all other commands".  packetd follows the text, which
makes no exception for a station with no link, and every XID this
station sends names TEST among its functions.  The answer goes back by the
path the command came by.  Where the command came
through a hop of ours that a link's user calls through, that hop and
those after it are marked repeated, as they are in the link's frames.

A client tests another station with `Test` of the packet interface
(packet-api.md, "Testing a Station").  `answers::Answers` holds what the
switch's clients wait for, one wait at most for each `LinkKey`, because
nothing in the answer says which of two commands it answers.  The wait is
entered before the command goes to the port.  `route_ax25` looks there
for every frame whose path is complete, before it asks who is served at
the address, so an answer reaches the test whether or not the endpoint it
was sent from is listened on, and no link sees it.  The wait has no timer
of its own: it lasts as long as the client's request, and dropping the
request takes the wait out of the table.  A TEST response that no test
waits for is dropped, and never answered.

`Query` asks a station for its XID and waits in the same table
(packet-api.md, "Asking What a Station Can Do").  The command is the one
a call to the station would begin with (`LinkContext::xid_command`), and
after an FRMR it goes once more in LinBPQ's order, as
`XidSent::on_frmr` has it.  A DM with F set and an FRMR answer the query
too.  A link's setup sends the same XID from the same address, and the
answer to one looks like the answer to the other, so a query and a link
never wait at once.  `expect_xid` enters the query's wait only while the
link table has no entry for the key, and whatever puts an entry there, a
call placed or one that rings, ends the query's wait under the same lock
(`Answers::leave_xid_to_link`).  A test's wait is left alone, because no
link takes a TEST response.  If the station's answer to the query arrives
only after a call has been placed, the call takes it as its own.  The two
commands made the same offer, unless the call was given options of its
own, and the station's answer says what it accepts of either.

An XID command with no link is likewise answered rather than refused
(`Disconnected::on_xid_command`).  Negotiating before a
connection is what 6.3.2 has, so this is the other half of what a call
from here does, and it is how LinBPQ opens a link to a node it has
heard: XID first, then SABM.
Section 6.3.2 has the responder answer with the values it accepts,
"the lesser of the selection offered", and both stations set up from
the response, the window and I field (4.3.3.7) being the peer's limits.
So the answer is what `XidParams::negotiate` makes of the two offers,
and the link keeps it: the switch builds a link for an admitted XID
command as it does for a SABM(E), and the link waits in `XidAnswered`,
with what was agreed in its context, for the SABM(E) that opens it.
That is LinBPQ's own shape, a link in its state 1
until the SABM comes (`L2Code.c`, `ProcessXIDCommand`).  A SABM(E) for
the modulus that the answer named makes the link with what was agreed.
One for the other modulus shows that the caller never had the answer and
went on without it, so nothing was agreed as far as the caller knows,
and the link is what the port gives a caller that sent no XID.  An XID is a question and not a call, so nothing
rings for one.  Where a text service is what admitted it, the SABM(E)
that follows is held by the switch and rings as any other does: the link
gets it, with the session that will serve it, when the call is accepted;
it is answered with DM when the call is refused, and the link that was
waiting goes.  Nothing of ours is out, so nothing times it; the
port's kill timeout reaps one whose SABM(E) never comes, and sends
nothing, there being no link to take down.  An XID that cannot be read
is answered with the modulus, window and I field this station can do and
settles nothing; the answer names implicit reject, which is what a link
that settled no reject mode runs.  A
peer's XID that crosses our own is answered the same way, and nothing is
applied yet (`XidSent::on_xid_command`).  Ours is still out, and a
response to it settles the call.  The peer may have our answer before we
have the peer's, and its SABM(E) then arrives first.  The link that
makes runs what our answer said, on the same condition as above, that
the SABM(E) asks for the modulus the answer named.  Ignoring the XID, as this once did, left LinBPQ asking every
five seconds to its retry limit and no link was ever made, so LinBPQ
could place no circuit to us at all once it had heard our NODES.

An XID command received on a connected link is answered the same way
(`Connected::on_xid_command`): the response gives what the peer's offer
and the port's own settle on, whatever the link runs.  The 1998 text has
negotiation occur "at any time", so a peer may well ask, and answering
is what keeps such a station talking.  Where the modulus agreed is the
link's own, the rest is applied at once, and the peer applies the same.
The modulus of a link that is up is not reopened, since its SABM(E)
settled it.  An agreement at the other modulus therefore changes nothing
on the link, and the response tells the peer what a SABM(E) for that
modulus would make.  An XID that cannot be read settles nothing either.
It is answered with what the link runs, and names compression only where
the link compresses.  An XID *response* is taken only in `Negotiating`,
where a command of ours is out; on any other link that is up it answers
nothing and is dropped.

An XID command on a connected link may also be a peer calling again.
Section 6.3.2 has a station negotiate before the connection is made, so
one that has lost its end of the link, by a restart for instance, sends
XID and then SABM(E) while our end is still up.  If the SABM(E) is the
next frame from the peer after the XID command, and asks for the modulus
that the response named, the link starts over with what the response
said, as it would if no link had been up (`Connected::on_sabm_after`),
and the stations have agreed to segment.  This holds whichever modulus
the old link ran, so a peer that speaks only modulo 8 gets the same link
by calling again on one still up at modulo 128 as by calling where there
is none.  The session is told of the reset as of any other.  A SABM(E)
that comes without an XID, or after some other frame has followed the
XID, starts the link over with the port's own parameters.  So does one
that asks for the modulus the response did not name, and one that
follows an XID that could not be read.

The rule forgets the XID on any other frame from the peer because a
frame between the two means the peer was still using the old link when
it sent the XID.  A station that has just lost its link has nothing else
to send, but a delayed copy of a frame from the old link can arrive
between its XID and its SABM(E), on a path through a digipeater for
instance.  Then the new link has the port's parameters here and the XID
response's at the peer, and the two disagree about the window, N1 and
segmenting as they did before this rule, until the link is next made.
That is rare, and the copy cannot be told from a frame the peer meant.

`ax25_negotiation.tla` needs no new action for this.  It models the
modulus and leaves the negotiated values out, and with or without the
XID the link starts over at the modulus the SABM(E) asks for
(`PeerSabmWhileConnected`), as it does from `XidAnswered` with no link
up.

A command with P set, RR or I, is an enquiry, answered at once
(`Connected::answer_poll`) with RR, or RNR while our receiver is
busy, as a response with F set at V(R); that is any acknowledgment
T2 owed, so none stays owed.  Timer recovery answers the peer's
polls the same way and takes only a *response* with F set as its
own recovery.  Without this two nodes that lose a frame at the same
time stay in timer recovery for good, each polling the other.  On a
DAMA slave port a master's first frame on the link ends recovery
too (see DAMA slave, below).  That response ends recovery only
where it leaves nothing unacknowledged, and only then does the retry
count start over (SDL C4.5b).  Where frames are still
unacknowledged it sends them again from V(A), the SDL's "invoke
retransmission", with T1 running on them, and recovery goes on
(`TimerRecovery::on_final_response`).  They go again once for each
enquiry (`state::Resend`).  A further RR or REJ with F set before T1 runs
out is a copy of the answer, made by a digipeater for example, or an
answer written before the frames reached the peer, so what it
acknowledges is taken and nothing else happens: the frames do not go and
T1 runs on.  The figure has each such frame send the whole window again
(urf-knn.68.671).  Were the second transmission lost as well, the next
enquiry would have the frames sent a third time.  An RNR that answers sends
nothing: the SDL's "I frame pops off queue" holds what retransmission
queued while the peer is busy, and Linux's `ax25_kick` sends nothing
to a busy peer.  The frames go again from V(A), with T1 started
over, as soon as an RR, final or not, command or response, says the
peer is busy no more (`TimerRecovery::busy_cleared`), which is then the
one time for the enquiry that is out.  SDL C4.5b
clears the peer busy condition on any RR and C4.5a then sends what
is queued, and Linux's requeued frames and LinBPQ's reset LINKNS
go when their RNR condition clears.  Waiting for
T1's next enquiry instead would cost each busy episode up to one T1 and one
of the N2 tries.  This holds only in timer recovery: in Connected an
RR after an unsolicited RNR sends nothing again, as neither Linux nor
LinBPQ does, since the RNR may have crossed frames the peer took.  A
REJ that clears the condition sends again as any REJ does.  A final
RNR that acknowledges everything ends recovery with T1 running and T3
stopped, so the busy peer is polled every T1 until it says otherwise,
as LinBPQ does on purpose ("Dont Clear timer on receipt of RNR(F),
spec says should poll for clearing of busy, and loss of subsequent RR
will cause hang"), as AX.25 2.0 §2.4.4.7 and SDL C4.7a have it.  This
departs from 2.2 §6.4.9 and SDL C4.5b, and from Linux, which stop T1
and start T3 there: a Linux peer clears its busy condition with one
unpolled RR, and with that RR lost the link would wait up to T3.

A busy peer may keep a link that is in use for as long as it likes,
whether or not a frame of ours is unacknowledged, but not one that is
coming down.  N2 counts tries to get a response with F set (6.4.11), and
an RNR with F set is one, so it starts the retry count over although it
acknowledges nothing, and the link is polled every T1 until the peer is
ready or stops answering (urf-knn.68.670).  The figure, C4.5b, leaves
the count as it was while frames are unacknowledged, and so ends a link
whose peer is busy for N2 times T1, as Direwolf does; with nothing
unacknowledged the same figure keeps the link without limit.

While a disconnect is pending, which
means that everyone using the link has asked for it to come down and
it is up only until what they wrote is acknowledged
(`LinkContext::set_disconnect_pending`), a final RNR does not end
recovery, even one that leaves nothing unacknowledged.  T1 runs on,
the retry count stands, and after N2 polls the link is given up as any
other is.  A frame newly acknowledged starts the count over whatever
`n2_restarts_on_progress` says, so a peer that is slow but takes what
it is sent is given N2 polls for each step of it.  A link under a DAMA
master is polled rather than polling, so there it is a turn in which
the master is still busy that counts (`Link::take_turn`)
(urf-knn.68.371).  A circuit that leaves a link others still use is
bounded by the same number of polls, which the link thread counts for
it.

A peer that is not busy, answers every
enquiry and acknowledges nothing is given up on at N2; one whose
N(R) names a frame never sent is error J, and recovery goes on.
New data from the session goes during recovery too, as SDL C4.5a
has it: the DL-DATA request is queued, and the I frame goes while the
window is open and the peer is not busy, and waits otherwise, in the
link thread's held pieces, as it would on a link that is Connected
(`TimerRecovery::on_data_request`).  T1 runs on for
the enquiry, which stays the round trip being timed.  Linux's
`ax25_kick` sends in state 4 the same way; LinBPQ sends nothing while
its poll is out, and 2.2 §6.4.11 reads as suspending transmission
until the F response, but the owner ruled to follow the SDL.
Giving up at N2 is error I with frames unacknowledged, U with the
peer busy and T with it silent, and sends a DM with F clear, so a
peer that can still hear us knows the link is gone (6.3.5, SDL
C4.5c).  The enquiry that T1 or T3 running out on a link that is up
sends is the first of those N2 (SDL C4.4b, RC <- 1), whichever timer
it was.
Without the retransmission an I-frame lost on the air was never sent
again, and the link polled for good, which the lossy ether found.
It found two more: a session
hanging up while the link was recovering sent no DISC, since only
Connected answered the request, and the peer's DM to a link we
thought up was ignored, so the link polled a station that had none
with us.  Both bring the link down now (`on_disconnect_request` from
recovery too, `Connected::on_peer_dm`, the SDL's error E).

What the session is told of that DM is `NoLink`: the far end has no link
with this station.  The usual way to come by one is that the far end hung
up and its DISC was lost: it is waiting for the UA when this end polls,
and it answers the poll with DM and F set.  A DM says nothing of what the
far end had left to send, and neither does a DISC.

A DISC from the far end discards what this end had sent and it had not
acknowledged, and so does a DM.  The machine does not say whether that was
anything.  The link carries the writes of several users, some of a user's
writes may not have gone out, and others may not have reached the link
thread, so only the user can say what it is still owed.  It works that out
from the count of its writes that the link thread reports as acknowledged
(see The end of a circuit, below).

Because the retry count starts over only when everything is
acknowledged, a link can be given up on although nothing was lost.  A
sender that keeps writing during recovery may have a new I frame cross
each answer, so that no answer ever acknowledges everything, and once
T1 has run out N2 times the link goes down with the peer answering
every enquiry and taking every frame (urf-73c.11).  It takes a T1
that keeps running out early, one shorter than the peer's delay in
acknowledging for example.  `n2_restarts_on_progress` in the `node`
block changes the count for every link packetd has: with it on, any
frame that acknowledges one not acknowledged before starts the count
over (`RetriesRestart::OnProgress`), and the next T1 to run out is
the first of N2 again.  N2 then bounds the enquiries sent since the
last progress instead of those sent since recovery began, and nothing
sent on the air changes.  A peer that acknowledges what it receives
but never answers an enquiry then holds the link in recovery for as
long as the session keeps writing, where the default gives it up.  The
option is off by default because figures C4.5b and C4.5c of the
standard count the other way, as Direwolf does.  Linux starts its
count over at any response with F set, whether or not that
acknowledges anything.  The standard's own prose does not count as its
figures do: section 6.4.11 gives the link up "after N2 attempts to get
a supervisory response frame with the F bit set", and an enquiry that
is answered is not such an attempt.  The foreword says the SDL takes
precedence where the two differ.

Of the other implementations only Direwolf counts as the figures do.
JNOS2 clears its count at every frame acknowledged, which is what the
option does.  LinBPQ clears its count when an enquiry is answered and
sets it back to one when a frame is acknowledged, and it keeps a second
count, of acknowledgments that leave the same I frame outstanding, that
ends the link past N2.  A link that is slow but moving stays up under
all three, and under the figures it does not: run without the option,
packetd's simulation ends a ROSE call with a link failure in two seeds
of twenty, two seconds after data last moved and with every frame
delivered.

The default stays as the figures count, because the standard makes
them normative.  The one exception is an enquiry answered with RNR, which
is not counted either way (above).  Every example configuration here sets
`n2_restarts_on_progress`, and so do the tests that run links:
testkit's packetd for the live tests, and the simulation.  It is
written out in each configuration, not made the default, so that the
departure from the standard is visible where it is made, with the
reason beside it.

One configuration of each kind keeps the default, so that the count of
the figures is still run.  The live tests of an AX.25 call between two
packetd (`interop/tests/ours/packetd/ax25.rs`) start their stations
without the option.  In the simulation, the first AX.25 seeds over the
faulty channel are also run with the default count, and seed 783 as a
ROSE call is kept as the worked example of what the option is for: with
the default count both links fail although every piece was delivered.

N2 bounds only the station that sends.  The station that receives has no
count in the standard: it answers each poll, and where one I frame never
arrives while others do, its answers name that frame for as long as the
peer asks.  A peer that starts its count over at every answer, as Linux
does (A2 of linux-ax25-errata.md), never gives up, and the two stations
exchange the same frames as fast as the path carries them.
`missing_frame_limit` in the `node` block gives the receiver a count.
Each poll that is answered while a frame is missing, which is while a REJ
or SREJ is outstanding, adds one
(`Conditions::polls_with_a_frame_missing`), and an I frame in sequence
sets it back to zero.  A poll answered while this station is itself busy
is not counted, since nothing could then be taken.  At the limit the link
is given up as at N2 (`Connected::leave_for_the_missing_frame`), except
that the DM is the answer to the poll and has F set, and the users are
told that the link timed out.  The link thread does not ask for the link
again by itself, because the peer would send on the new link what it
could not get through on the old one.  A link under a DAMA master is polled for its turn and not for a
missing frame, so the limit does not apply to it.

The limit is off by default, since the standard's receiver has none, and
every example configuration sets it to 20, twice the default N2.  A peer
that counts its own retries has then given up first.  The models of
AX.25 in `docs/packetd/formal/` have no such limit: `ax25_connected.tla`
and the two of recovery describe the link without it.

A link whose DISC is out still answers the peer, as C4.3 has it: the
peer's DISC with UA (`AwaitingRelease::on_disc`), and
its SABM or SABME, or an I, RR, RNR or REJ command that polls, with
DM (`AwaitingRelease::answer`), F copying P each
time, and it waits on for the answer to its own DISC.  A SABM(E) or
poll ignored would leave a peer asking to connect, or asking
whether we are there, to wait out its own N2 T1 expiries.  JNOS2's
`LAPB_DISCPENDING` answers as the SDL does.  Linux answers the DISC
with UA but takes it as the end of the link (`ax25_std_in.c`, state
2), and LinBPQ answers any DISC with UA and drops the link; either
leaves the peer's UA to our DISC arriving at a station with no link.
The model has the transitions as `PeerCommandWhileRelease` and
`ReleaseT1Expired`, and the crossing DISC as `PeerDiscWhileRelease`, whose
`CrossingDiscAnswered` `ax25_connected_disc_ignored.cfg` violates by
ignoring it.  Only a UA or DM with F set answers our DISC, which
went with P set: a UA with F clear is error D and the wait goes on,
and a DM with F clear is left alone (C4.3).  Linux
checks the bit in state 2 as well; JNOS2's `LAPB_DISCPENDING` does not.

A link that is asking answers the peer's DISC with DM, F copying P,
and asks on: the peer has no link with us to release (C4.2 state 1,
C4.6b state 5, and the disconnected state's answer while the XID is
out).  A session that hangs up while the SABM(E) is out is not
dropped, which would leave the link to call on and come up under
nobody.  C4.2 requeues the request, so the link keeps
it (`Asking::disconnect_requested`) and keeps asking: a UA then brings
the link up only to send DISC and wait in `AwaitingRelease`, and a DM
or N2 expiries end the call as they would have.  While it waits the
peer's own SABM(E) is answered UA and ours stays out, as C4.2 has it,
rather than taken as the link.  Linux sends one DISC at once and
forgets the link (`ax25_release`, state 1).  That is not followed
here: if the DISC is lost, or crosses on the air a UA to the SABM(E),
the far end the SABM(E) brought up is left holding a link nobody
releases, and a station that waited for the answer to the DISC instead
could take the UA to the SABM(E) for it, AX.25 giving a U frame no
identifier.  Waiting for the answer to the request that is out, and
releasing what it brings, has neither hazard.  JNOS2 ignores the hang-up
in `LAPB_SETUP` and connects anyway.  With only the XID out nothing
has been asked that could make a link, so the hang-up ends the call at
once: T1 stops and the session is told `DisconnectConfirm`.  The model
has these as `HangUpWhileAwaiting`, `PeerUaWhileHungUp` and
`PeerCommandWhileAwaiting`.

Only a UA or DM with F set answers the SABM(E) or the XID, each of
which goes with P set (C4.2, C4.6a and b).  A UA with F clear is
error D and the request stays out; a DM with F clear is one 6.3.6.3
has a station send unsolicited so that it is not taken for an answer,
and is left alone.  Linux checks the bit in state 1
too; LinBPQ does not.  Neither model has P or F: every UA and DM in
them answers a command sent with P set, and a frame with F clear moves
no state, except the DM that answers an I frame with no link, which
copies a P packetd never sets and so ends no wait (`DmUnpolled` in
`ax25_collision.tla`).

Both ends calling at once: the peer's SABM(E) while ours is out is
answered with UA at the modulus we asked for, and that request is
the link.  Ours is abandoned rather than retransmitted
(`Asking::on_peer_same`, reached from `SabmeSent` by the peer's SABME
and from `SabmSent` by its SABM), and the link is up at that modulus
exactly as it would have been on the peer's UA.  At another modulus
the two asked each other for different things, and 6.3.6.2's text
has both ends enter the disconnected state and send DM, so ours goes
with it (`Asking::on_peer_other`, reached from `SabmeSent` by the
peer's SABM and from `SabmSent` by its SABME, whose next state is
`Disconnected`).  The session hears the disconnect and may call again.

The SDL does not agree with that text.  C4.2 has state 1, SABM sent,
answer a SABME with DM and go to state 5, and C4.6b has state 5, SABME
sent, answer a SABM with UA, set version 2.0 and go to state 1.  Linux
(`ax25_std_state1_machine`) answers either request with UA, takes the
peer's modulus and keeps its own request out.  The code follows the
text.

Which request is out is the state's type rather than a field in it.
`SabmSent` and `SabmeSent` are `Asking<Sabm>` and `Asking<Sabme>`,
separate types whose modulus is a constant of the marker, so a UA
answering a SABM cannot be read as agreement to modulo 128, the two
sentences of 6.3.6.2 are two arms of the link's match on the peer's
command rather than a comparison of moduli, and the fallback is a
transition someone has to write on purpose -- `Asking::on_dm` and
`Asking::on_t1_expired` are the only two places it could happen, and
neither does.  Before this the two were one struct with a mutable
`modulus` field, and rewriting that field in place is what put two
candidate moduli in one session.  What the type cannot do is tell a UA
to this request from a UA to an earlier one: a UA carries no modulus,
and `Asking::on_ua` takes any.

Taking the peer's request is the text's reading: 6.3.6.2 has both
TNCs send UA "and both devices enter the indicated state", the state
the command indicates, which is the link up at the modulus both asked
for.  It departs from the SDL, whose states 1 and 5 (C4.2, C4.6b)
answer the same request with UA and keep our own outstanding, as
LinBPQ does while its SABM is out (L2STATE 2), and from Linux, which
answers UA and keeps its request out too.  The three candidate behaviors are
compared in [ax25_collision.tla](/docs/packetd/formal/ax25_collision.tla): keep
ours out and let T1 send it again (`Sdl`), take the request we answered
(`Adopt`), or take it at T1 instead (`AdoptOnT1`).  Only taking it brings the
pair up after a lost SABM(E) with no T1 expiry
(`ax25_collision_adopt_recovers.cfg` finds it; `ax25_collision_sdl.cfg` and
`ax25_collision_adopt_on_t1.cfg` hold `NoQuietRecovery`), and none of the three
invents a reset: `NoResetWithoutLossOrT1` holds under all three.  Two packetd
whose first SABME is lost come up at once, with neither link waiting on the
other's retry
(`two_inp3_neighbors_come_up_when_the_first_sabme_is_lost`).

Disconnecting on the different-request collision follows the text
over the SDL and over Linux, and has a price the model states: both
ends are in the disconnected state with each other's requests and
answers still in the channel.

Agreement on the modulus is mutual and positive, and the specification
never mixes them: 4.3.3.2 has the UA to a SABME be acceptance of
modulo 128, a station that cannot take one answering DM, or FRMR if it
is older than 2.2.  What mixed them here was ours: opening with SABME
and falling back to SABM put two candidate moduli in one session, and
a stale answer could complete the wrong one.

When to negotiate was read the other way here until 2026-09-09.  The
1998 text has parameter negotiation occur "at any time"; the 2017
revision says "only before the connection is made" and leaves appendix
C5.3 saying the initiator sends its XID after the UA.  Reading it as
before the connection is *in use* let the XID follow the UA, which is
what Direwolf does and what this did.  It is also what made the
fallback necessary -- a station cannot know whether to open with SABME
or SABM until it has asked -- and the fallback is what put two moduli
into one session.  Negotiating first removes the question, agrees with
the body of the 2017 text, and agrees with LinBPQ, which is the most
common software on the air.  A link now asks its XID after the UA only
where the first one settled nothing, or where the operator named the
station `v22-`.  By then the modulus is settled, and the XID does not
reopen it.

A duplicate is not an inconsistency, but it is worth saying so out
loud.  Packet-switched networks duplicate and reorder, so a UA arriving
on a link that is already the answer to a request is reported as error
C, which is what both editions call it -- "unexpected UA in states 3, 4
or 5" -- and nothing else follows: the numbers stand, nothing is sent,
and no connection is established that is established already, which is
what takes JNOS2 into the firestorm its own `lapb.c` describes.
A UA with no link at all is errors C and D, as C4.1 has it: reported,
and nothing is sent (`Disconnected::on_ua`).

The modulus a link runs at is the one its state type says.
`Connected` is reached from `SabmSent`, from `SabmeSent`, or by
answering a peer's SABM or SABME, and each of those four settles one
modulus; the windows are built at it and every sequence number is read
at it.  Within one call there is one candidate.  Across calls there is
not: a request or an answer from an earlier call that outlives it is
taken by the next, since AX.25 gives a U frame no identifier and a
connection no incarnation number, and the ends can come up at different
moduli (below).

While a station opened with SABME and fell back to SABM, the same thing
happened within one call, so a link came up unconfirmed and would not
tolerate an N(R) outside the window until a sequenced frame had read at
its modulus.  Negotiating first removed the second candidate within a
call, and the confirmation came out.  The strict N(R) check is not a
substitute: a frame of one width read at the other can carry an N(R)
inside the window.  No other implementation confirms either: Direwolf's
caller applies whatever its XID answer says and its own comment reads
"Disaster if aren't agreeing on this", Linux's `net/ax25` has no XID at
all and takes the modulus from the SABM(E), and LinBPQ never runs mod
128 to begin with.

An I frame is a command.  One whose C bits make it a response is
discarded, N(R) and all, and is error S, on a link that is up or
recovering, and the link stays as it is (C4.4c and C4.5c, whose 2017
redraw has the code as O; urf-knn.68.673).  An I frame with its two C
bits alike is from a station of the version before 2.0 and is taken.

An N(R) a link cannot account for is error J, as the specification
says.  Direwolf lets it by for buggy TNCs.  packetd does not, and the
LinBPQ suite passes with the check in force: the peer that matters
never sends one, and an acknowledgment naming a frame the link never
sent is not something to swallow, the reordering ether having shown
what a sequence number that means two things costs.  If a TNC that sends them turns up, the
place for tolerance is a per-peer entry, not a default.

What follows the report departs from the specification on purpose.
The SDL has N(R) error recovery (C4.4b, C4.4c,
C4.5b): the link is asked for again from the top, as for an FRMR, and
Linux does the same (`ax25_std_nr_error_recovery`, `ax25_std_in.c`).
Here the frame that showed the error is dropped, J is reported, and
the link stays up.  The SDL assumes a medium that delivers in order;
an AXIP link, a digipeated path and the simulation's air delay and
repeat frames, so a late copy of an old RR or I frame arrives with an
N(R) behind V(A).  Re-establishing on it was built and tried: the
reorder tests and four simulation tests failed at once, and bounding
the error to an N(R) more than k behind V(A) still failed seed 10 of
the ROSE-over-AX.25 run in
`without_a_modem_reset_every_call_ends_as_its_caller_ends_it`, where a
copy five behind at k = 4 started it, and the new link, its numbers
back at zero, then heard the old link's frames still in the air and
started over at each of them.  No bound tied to k holds on a medium
that delays, and once one reset has put the old link's frames in the
air every later one is suspect.  A dropped stale frame costs nothing
the peer's own recovery does not put right; a reset storm costs the
operator the call.

An XID settled on a link that is up changes the windows where they stand
(`Windows::resize`, urf-73c.8).  The transmit window takes the new limit
and keeps V(S), V(A) and what is outstanding, so where more is
outstanding than the new limit allows, nothing new goes until the
acknowledgments bring it below.  The receive window takes the new size
and keeps V(R), what the session has read up to, and every frame it
holds.  A frame it holds past a smaller size stays, and a frame missing
before that one is still taken when it comes.  If the session has
already left the smaller window full the peer is told RNR at once, and
RR if a larger one makes room again.  A window narrower than the one
agreed, which a client asked for, stays as it was asked for.  An earlier
version replaced both windows, which started the numbers over, and so
could do it only on a link that had moved nothing; on any other it wrote
down the window it had agreed and went on with the old one.

What this end puts into the agreement is what its port gives it
(`LinkContext::configured`) at the link's modulus, whether the peer
asked or this end did, and not what the link is running.  A second XID
can therefore raise a window that the first one lowered.

The model is where the fallback was measured and where it was decided
against.  It said the pair could not have agreement on the modulus over
a channel that holds a frame past two T1 expiries *while a station
abandons one request for another*: the abandoned SABME stays on the air,
a station with no link takes it, as every connection begins, and comes
up at 128 while the sender runs at 8.  Two things were put to the model
and neither worked: a guard that refuses an answer to an abandoned
request, and bounding how long the channel holds a frame.  What did work
was not asking twice.  The configurations that measured it modeled code
that no longer exists, and are kept in the history rather than the
tree: `docs/packetd/formal/ax25_collision*.cfg` at commit 59c7fbac, with their
knobs `Fallback`, `StaleGuard`, `Confirm` and `Tolerant`.

Not asking twice within a call is not the whole of it.  The model as it
stands, the code's XID first, any UA taken for the request out and the
other states as they are, finds the same disagreement across calls once
a frame can outlive one T1 expiry, without `Link::Settling` (Hold FALSE:
`ax25_collision_stale_unheld.cfg` and
`ax25_collision_misread_unheld.cfg`): two stations collide
with different requests and both disconnect, the DM that refused one
turns the next XID into a SABM, and the UA answering an abandoned SABME
completes that SABM, one end up at 128 and the other at 8.  Over a
channel that holds nothing across a T1 expiry the invariants hold
(`ax25_collision_adopt.cfg`), and with the hold they hold across one
(`ax25_collision_stale.cfg`, `ax25_collision_misread.cfg`; see Stale
copies and the frame lifetime), apart from the late UA of step 5.

That late UA is a way to the same disagreement within one call, and the
hold does nothing about it.  The model therefore has a constant,
`AfterSilence`, for what a caller sends when nothing answers its XID.
Most configurations set it to what the code does, the SABME and then
the SABM, and at that setting `ax25_collision_late_ua.cfg` finds the
late UA.  The configurations that show the hold working
(`ax25_collision_stale.cfg`, `_misread.cfg` and `_copies.cfg`) give the
call up after the SABME instead, so they say that nothing but the late
UA splits the pair, not that the code never does.  Those that show what
goes wrong without the hold, or with one lifetime of it, send the SABM
straight after the XID.  When the call is given up after the SABME they
find nothing within the bounds they run at.

A peer that will not take a SABME says so with DM, and older
implementations say it with FRMR reporting the control field they
rejected.  Both refuse the *call* now (`Asking::on_dm`, `on_frmr`),
because the negotiation has already established what the station takes;
a station that will not take a SABME never gets one.  A SABM(E) to a
link that was up reports the reset (error F) and stops T1, nothing
being outstanding on the new link.

An FRMR on a link that is up, connected or recovering, is error K,
and the link is asked for again from the top (C4.4b and C4.5b's
establish data link, 6.5's resetting procedure, `Connected::establish_again`):
SABM at modulo 8 or SABME at 128, T3 stopped and T1 started, the new
request's retry count at zero.  The station that receives it starts the
link over with its port's own parameters, and so does this one with
its port's: what an XID settled on the old link, segmenting included,
is over at both ends.  What the receive window held that the
session had not taken is handed out first, as a DISC hands it out.
The UA that answers is the link confirmed a second time, which the
link thread turns into a reset below.
LinBPQ re-establishes the same way (`SDUFRM`), and Linux too
(`ax25_std_in.c`, states 3 and 4).  JNOS2 does not, having folded the
FRMR into the duplicate UA whose re-establishment it switched off to
stop the firestorm its `lapb.c` describes; a duplicate UA here is
error C and nothing else, so the two are not the same case.  The model
has the transition as `PeerFrmrWhileConnected`.

That SABM(E) goes only to a peer that has acknowledged an I frame of
ours on the link (`Taken::Something`), which holds the link and starts
over on it.  One that has not may take the SABM(E) for a copy of the
first and keep its numbers, as LinBPQ does (see "A copy of the SABM(E)"
below), so DISC goes instead, and once the peer answers it with UA or
DM the link is asked for as a new one, both ends starting from zero
(`AwaitingRelease::recall`, `AwaitingRelease::released`).  Every peer takes a
DISC on an up link, LinBPQ in its FRMR state included (L2Code.c line 1100, ahead
of every state check), and no peer keeps its numbers across one.  The cost is at
the far end: its session hears a disconnect and a new connection where a
reset would have left it in place, and a peer that called us, with
nothing listening for a call back, answers the new SABM(E) with DM and
the link is down.  LinBPQ closes its session on a reset anyway
(`InformPartner` ahead of `L2SABM`, line 1291), so it sees no
difference.  A session that hangs up meanwhile has the release
confirmed and nothing asked for again.  A DISC that stays unanswered is
sent again N2 times, N2 + 1 in all, and then the link ends with error H
as it would on any release: C4.4 sets RC to 0 with the first DISC, where
Establish Data Link sets it to 1 with the first SABM(E).

An I frame whose information field is longer than the link takes is error
O, and the link is asked for again as for an FRMR, by the same function
(C4.4c and C4.5c's establish data link).  The frame is not taken, nor its
N(R), and its poll draws nothing but the request.  The session is told
what an FRMR tells it.  A peer that sends the frame again on the new link
before it has taken an I frame of ours is given up on, as one that FRMRs
the new link is.

The session can ask for the same.  A connect request on a link that is
up (DL-CONNECT Request, C4.4a and C4.5a) starts the link over as an FRMR
does, by SABM(E) or by DISC and a new call, with no error to report
(`Connected::on_connect_request`).  It is never given up for having been
asked before.  C4.5a leaves the link in Timer Recovery after the SABM(E),
where C4.4a has it await the connection; the link awaits the connection
in both.  The model has the transition as `SessionAsksAgain`.

A session asks with `Request::Reset` (`LinkThread::reset_asked_by`).  What it
wrote before the request and the peer has not acknowledged is dropped,
waiting or sent, and so is a unit the peer had sent only part of.  What
it writes after the request goes on the new link.  It is not told that
the link started over, since it asked.  What becomes of the writes of
the router, ROSE and the other circuits is the same as after any other
reset.

The request is answered as soon as the link takes it, and not when the
peer has confirmed the new link.  A request that finds the link already
starting over, after an FRMR or for an earlier request, is part of that
reset: nothing more is sent, and the session is told of it by the answer
alone.  The answer is that the circuit is not ready when the session has
not been told that the link is up, and when the link is being ended.

The link thread turns either reset -- error F, or the link
confirmed a second time under a session -- into
`Received::Reset(Reset::Remote)` for the session (`link_came_up`),
after starting segments and compression over as it does for a
first connect.  The session stays on the link; what the old receive
window held that the session had not taken is handed to it first,
ahead of the reset, the peer having been told it arrived, and is read by
what the old link had agreed, so segments that were all there are put
together although the new link does not segment.  What the session wrote
that the peer had not acknowledged is gone with the old transmit window, and so is the rest of a write the old window took
the start of.  A write the link holds and has offered none of is cut
again for the new link: the link thread keeps what the session wrote
as it wrote it (`Written`), and compresses, segments and cuts it to
the paclen and N1 only when its first piece goes to the transmit
window, so a reset or a new connection, which may agree another N1
or no compression, never sends what was cut for the old one.
A session that has not read
what the old link gave it has no room to be told, so the Reset
waits (`pending_reset`), delivered after that data and before the
new link's, rather than being dropped.

The sessions of the router and FlexNet are not told, and nothing that they
wrote is lost.  The same holds for ROSE on a link to a neighbor with the
`calls_survive_link_reset` option, and on any other link ROSE begins again
([rose-x25-interfaces.md](rose-x25-interfaces.md), "Restarts").  The link thread keeps each write until the peer has
acknowledged all of it (`Sent`), and one that was not acknowledged when the link
started over goes again on the new link, whole, ahead of what was
waiting.  NET/ROM would send a lost frame again from its transport
layer, but ROSE's packet layer has no timer for data and relies on the
link, so a call whose last DATA or RR went with the old window would
wait for ever.  Linux queues such frames again for the same reason.  The
price is that the peer may be given a frame twice, if it had taken the
frame and its acknowledgment was lost: NET/ROM drops the second copy,
and ROSE resets the call, which loses nothing.  The exception is a packet
that the old link carried in segments and that is longer than N1 on a
new link that does not segment.  It cannot be sent at all, so it is
dropped and logged at warn, and the write behind it goes in its place.  A
link the peer was
asked to let go (DISC) before it is asked for again is a new link to
both ends, and nothing goes again on it.  Whoever is on the link stays on
it, and is told of a reset, as the text session is, because what the peer
had not acknowledged is lost (urf-knn.68.431).  ROSE is given a new end
instead, and restarts its interface.

Every transition that consumes a link that is up hands out what its
receive window held before the indication that ends or resets it:
the peer's DISC and DM, a SABME a v2.0 link refuses, a SABM(E) that
resets the link, an FRMR, N2 expiries in timer recovery, and a DAMA
master's silence (`Connected::undelivered`).  Each of those frames
was acknowledged on arrival, so the peer takes it as delivered.
A session's own hang-up is the one
exception: it asked for the link to go.

##### XID Parameter Negotiation (`ax25::xid`)

Figure 4.5 says what every bit of the two negotiable bit fields must
be, and it is worth reading rather than guessing: the classes of
procedure (PI 2) are balanced ABM at bit 0 and one of half duplex at
bit 5 or full duplex at bit 6, with bits 1-4 and 7-15 always zero --
the modulus is not in this field.  The HDLC optional functions (PI 3)
have four bits always at one, extended address at 7, TEST at 13, the
16-bit FCS at 15 and synchronous transmit at 17; implicit reject at
bit 1 and selective reject at bit 2, never both clear; and modulo 8 at
bit 10 or modulo 128 at bit 11, never both.  SREJ multiframe at bit 21
and the segmenter at bit 22 are one or zero, and everything else is
always zero.  The 2017 text of 4.3.3.7 has bit 22 always zero, but its
figure gives it either value.  Figure 4.6 says what order the octets go
in: the lowest-numbered bits first.  So a mod-128 link proposing implicit reject sends
0x82 0xA8 0x02 -- extended address and reject, then the 16-bit FCS, TEST
and modulo 128, then synchronous transmit -- and its classes are
0x21 0x00.  An answer that settles selective reject and its multi-frame
form is 0x84 0xA8 0x22, bit 2 in place of bit 1 and bit 21 beside
synchronous transmit.

Every station that runs packetd can do selective reject, so every XID it
proposes with offers it, with the multi-frame form
(`XidParams::offer`), whatever modulus the XID names, and there is no
setting for it.  The two are separate functions in 6.3.2, each settling
on the lesser of the two offers, and nothing there ties selective reject
to modulo 128.  A link that settled nothing by XID runs implicit reject,
because that is the version 2.0 default set and nothing has said the peer
reads an SREJ.  What an exchange settles is `XidParams::negotiate`'s to
say, before a connection and on a link that is up alike.  The three reject
modes are ordered, implicit reject, selective reject, selective reject
with the multi-frame form, and the lesser of the two offers is the one
settled.  It is kept in the link's parameters, and the link that comes up,
whichever end asked for it and at whichever modulus, runs the mode it
finds there.  LinBPQ is the station this matters to at modulo 8: it
negotiates by XID, connects with SABM, and from then on asks for a lost
frame with SREJ.

Selective reject comes with a window of at most half the modulus, 4 at
modulo 8 and 64 at modulo 128.  It has the receiver keep frames that
arrive out of sequence, and with a larger window the number of such a frame
may equally be that of an old one come again ("Frame receipt", 2a).  packetd
would have to drop it and answer REJ, which defeats selective reject, and
it would do so even where nothing was lost and the peer had only sent its
window again after a poll.  AX.25 2.2 allows a window of 7 or 127 whatever
the reject mode (6.7.2.3), so this limit is packetd's own.

A station's window parameter tells the other how many frames it may send
at once (4.3.3.7), so the limit is applied to what packetd offers as well
as to what it settles.  Every XID in which it offers selective reject names
at most half of the modulus it offers, and the one in LinBPQ's order, which
offers both, names at most 4.  An XID that offers modulo 128 alone may name
more than 4, and a peer that answers it at modulo 8 has not been told of
packetd's 4 there.  The parameter is a single number, sent before the
modulus and the reject mode are known.  A link that an XID settles on implicit
reject therefore has a window of no more than 4 or 64 too.  One that
exchanged no XID runs implicit reject with the port's whole window, up to 7
at modulo 8.

A command may offer several modes, and the highest it sets is its offer.
packetd's offers all three, 0x86 0xA8 0x22 at modulo 128, as Direwolf's
does and LinBPQ's in its own order: both reject bits and the multi-frame
bit.  packetd can run any of the three, and bit 1 is there for a peer that
has implicit reject alone and looks for a bit it knows, which would
otherwise find nothing in the command it can do.  Setting it changes
nothing for a peer that takes the highest.  The answer names the one settled:
selective reject has bit 2 set and bit 1 reset, with bit 21 only where the
peer set it too, and implicit reject has bit 1 set, as JNOS2's own XID
does (0x82 0xA8 0x02) and is answered.

Two stations answer with bit 21 set and bits 1 and 2 both reset, which
4.3.3.7 does not allow: Direwolf, whose response sets exactly one of the
three bits (`xid.c`, `xid_encode`), and LinBPQ, whose response is always
the four constant bits, modulo 8 and SREJ multiframe (`L2Code.c`,
`ProcessXIDCommand`).  Bit 21 says that an SREJ may name several frames,
and a station that says so of its SREJ frames can only mean that it uses
them, which is also what both programs go on to do.  So packetd reads bit
21 from any station as selective reject with the multi-frame form,
whatever bits 1 and 2 say (`XidParams::reject_mode`).  Reading it as no
selective reject would leave packetd running implicit reject on a link
whose other end believes it settled selective reject.

Getting these wrong is invisible between two stations that read the
same table.  LinBPQ reads the right table and answers a wrong field
with FRMR; it negotiates at modulo 8.  Figure 4.6's worked example transmits the
three octets least significant first, and Direwolf's `xid.c` and JNOS2's
`sendxid` (`lapb.c`) do the same; LinBPQ reads and writes them most significant
first (`L2Code.c`, `ProcessXIDCommand` and `L2SENDXID`).  Three agreeing
readings beat one, so this follows the figure, and asks LinBPQ again
its way when it FRMRs (step 4 of the negotiation above).  LinBPQ's own
field decodes to nonsense read the figure's way -- no extended address,
no synchronous transmit, and two bits the figure has at zero -- so
`octets_to_bits` reads either order, deciding on the extended address
bit, which is at one always and lands in the first octet one way round
and the last the other.  That matters because LinBPQ sends an XID before
its SABM, and nothing else makes sense of it.  SREJ multiframe, bit 21,
is one the figure marks 0/1, and the text's list of bits always at zero
leaves it out.

XID frames hold operational parameters in ISO 8885 TLV encoding:
FI (0x82) + GI (0x80) + 2-byte group length + PI/PL/PV tuples.

They are read and written by `urf::ax25::codec::xid`, beside the frame
codec, because the monitor shows an XID's parameters outside packetd.
What an omitted parameter stands for, 6.3.2's default set, belongs to the
reading and is there too.  The negotiation is packetd's own:
`protocol`'s `ax25::xid` adds it to `XidParams` with the `Negotiation`
trait, which makes an offer or an answer from a link's parameters and says
what two of them settle.

`XidParams` captures the negotiable parameters:
- Classes of Procedures (PI 0x02): balanced ABM, half duplex
- HDLC Optional Functions (PI 0x03): REJ, SREJ, the modulus
- I-field length receive (PI 0x06): max info octets (in bits on wire)
- Window size receive (PI 0x08): max outstanding I-frames
- Ack timer (PI 0x09): T1 suggestion in milliseconds
- Retries (PI 0x0A): N2

An XID may leave any of them out.  `Named` holds them as the XID gives
them, and `XidParams` is made from it, with the defaults of 6.3.2 for
AX.25 2.2 in place of what is absent.

A numeric field (figure 4.5's type B) is as many octets as its PL
says, most significant first, and one of up to four is read: JNOS2's
`sendxid` sends PI 5, 6 and 9 in two octets, and LinBPQ its PI 6 in
two (`L2Code.c`, `L2SENDXID`).  A PL of zero is the default.  The
classes are read either way round, as the HDLC field is, balanced ABM
deciding: LinBPQ sends them 0x00 0x21.

A parameter the XID does not name, a group length of zero included,
is 6.3.2's default for version 2.2: selective reject and modulo 128
when PI 3 is absent, a window of 32 at modulo 128 and 4 at modulo 8
when PI 8 is, 256 octets, 3000 ms and ten retries.
4.3.3.7 also says an omitted field "assumes the currently negotiated
value", and the reading here is that before a connection the value
negotiated is the default set, since an XID answer is what says the
station is v2.2 at all.  So an XID that names nothing settles selective reject
with this station, without the multi-frame form, which the default set
does not have.

A link's own N1 bounds what it sends whatever was negotiated, the default
set included: a port or a call with an N1 of 128 sends no I field longer
than that to a peer that never answered an XID.  It does not bound what
the link takes from such a peer, which was told no limit and may send
the 256 octets of v2.0.  An I field is too long (error O) when it is
longer than both the N1 negotiated and 256 octets, and the link is then
established again, as after an FRMR ("Version Negotiation" above).  The
link thread logs error O at warn with the field's length, the limit, the
neighbor and the port.

A link to a neighbor with the `long_info_fields` option (packet-api.md,
"Neighbors") takes an I field of up to 260 octets, whatever its N1, and
only a longer one is error O.  So does a link to any station on a port
that has the option in packetd's configuration file, which is for a
station that calls in and that no neighbor entry names.  This departs
from AX.25, which bounds what a station sends by the receiver's N1
(6.7.2.1, 4.3.3.7), and it exists only for Linux's ROSE:
`rose_send_frame` (`net/rose/rose_link.c`) passes AX.25 a packet length of 260 whatever the device's is, so a
Linux node sends a ROSE packet of up to 260 octets in one I frame and
cuts a longer one into segments of 259 octets.  Linux does not
negotiate, so the neighbor has never been told otherwise.  The limit
is the link's, given to it when it is made
(`LinkParams::least_receive_limit`), whichever end places the link.
`Mac::least_receive_limit` says what it is for a station, from the port's
own option and the neighbor's entry in the port's neighbor table, either
of which is enough.  The link thread asks again before each thing it does
(`LinkThread::follow_neighbors_options`), so a neighbor given the option
while its link is up, or no longer given it, has the new limit from the
next frame; the limit is this end's alone, and nothing has to be agreed
with the neighbor again.  A ROSE neighbor's link may stay up for months,
so a change that waited for the next link might never apply.  Nothing
else changes: N1 still bounds what the link sends,
and its XID still names N1 as what it receives.  Every other link keeps
the limit above, so a longer field from a Linux node without the option has
the link established again, and the warning says how long the field was.

A peer's receive limit (PI 6) below AX.25 v2.0's 256 octets is not
credible: the link keeps 256, and the link thread logs the peer's call
and the value it named at warn (`Indication::ReceiveLimitIgnored`).  Taking one
at its word would cut every frame to it.

`XidParams::negotiate(&self, peer)` produces `NegotiatedParams` using:
- Sizes: min(ours, theirs) — honor receiver limits; under selective reject
  the window is also at most half the modulus
- Capabilities: intersection — both must support
- Timer/retries: max — use the more conservative value, but the peer's
  T1 counts as at most `T1::MOST` (300 seconds) and its N2 as at most
  `N2::MOST` (31)

6.3.2 takes the greater T1 and N2 of the two ends, and the fields can
hold a T1 of 49 days and an N2 of 255, with which it would take years to
give up a link whose peer has gone.  The two limits are the ones the
session interface holds a program's options to and packetd's
configuration holds a port's `t1` and `n2` to.  They belong to the types
`urf::ax25::T1` and `urf::ax25::N2`, which all three use, so whatever a
link runs with is a value that a program can read and set again.

##### Data Compression (`ax25::compress`)

BPQ-compatible zlib compression over AX.25 connected-mode links,
negotiated via XID extension parameters.  LinBPQ supports
this; it is significant at 1200/9600 baud for text traffic.

**Wire protocol:**

Two non-standard XID parameter identifiers gate compression:
- PI 0x10 (length 0): "I can compress" — sent in XID command
- PI 0x11 (length 0): "compression accepted" — sent in XID response

A port offers it only when its `ax25` settings say `compression
#true` (default `#false`, as LinBPQ's `L2Compress` is): the offer goes
out as PI 0x10 in every XID command the port's links send, and a
response accepts with PI 0x11, which is the only thing LinBPQ reads in
one (`L2Code.c`, its XID response's case 17).  When both sides agree,
compression is enabled for the link.  `NegotiatedParams::compression`
is `Off`, `Offered` or `Agreed`, set by `XidParams::negotiate`: a link
compresses only once it is `Agreed`, so a port that offers it never
compresses to a station that took a SABM(E) without negotiating.
On a link that is up, compression is agreed only
while no I frame has crossed it in either direction.  After that the two
ends have no point in the stream to change at, so the answer to an XID
that offers it leaves PI 0x11 out and the link goes on without.  A link
that has already agreed to compress goes on compressing for as long as
the peer's later XIDs offer it, and an XID that does not ends it
(`Connected::compressing_as_it_may`).  Receiving needs no agreement,
since the PID says which frames are compressed.  A bare SABM(E) with no link up starts the
parameters over from the port's (`Disconnected::on_sabm`, as
`Connected::on_sabm_after` does, and as SDL C4.1 sets the
version's defaults), so what an XID agreed for an earlier link,
compression above all, is not carried into one the peer opened
without negotiating; a link thread kept alive by a session still
reading would otherwise have compressed to it.

Compressed data uses two PID values:
- PID 0xF1: last or only fragment of a compressed batch
- PID 0xF2: intermediate fragment (more to come)

**TX (batching and compression):**

A link that agreed compression sends text, PID 0xF0, in compressed
batches.  NET/ROM and the other layer 3 protocols are not compressed, as
they don't treat L2 as a byte stream.  When the link thread comes to cut
a text write into frames, it looks at the text writes already waiting
behind it and gives them all to `CompressSession::compress_outbound`,
which decides how many of them go into one batch.  It never waits for
more to be written.  Writes gather while the transmit window is full,
because the link takes nothing more from the session until the window
has taken what came before; on an idle link a write usually goes out in
a batch of its own.

The plain text of a batch is the original PID (0xF0) followed by the
writes in order, and is zlib-deflated (Z_BEST_COMPRESSION).
`compress_outbound` adds one write after another and takes as many as
keep the batch within two limits:

- The plain text is at most 8192 octets, counting the PID.  LinBPQ
  inflates a batch into a buffer of that size (L2Code.c, `exBuffer`,
  where it reads PID 0xF1), so it cannot read a longer one.
- The compressed batch fills no more frames than the negotiated window,
  because the receiver cannot peek ahead without deadlocking V(R).

The batch goes out in I-frames no longer than the paclen in force for the
writer, which is the one the session asked for, up to N1, or the link's
if it asked for none, with PID 0xF2 on
all of them except the last, which gets PID 0xF1.  If no batch within
the limits is shorter compressed than plain, the first write goes out by
itself, uncompressed, under PID 0xF0, and the next write is looked at in
its turn.

All the writes of a batch come from the same writer, under the same PID
and with the same paclen.  Anything else the session asked for ends the
batch: a write under another PID, a setting such as a new paclen, or a
disconnect.  It stays where it was, behind the batch, and so does a
write the limits left out.

The link thread keeps the writes of a batch together
(`link_thread::Batch`).  The batch counts as acknowledged once the peer
has all its frames.  If the link is reset before any of the batch has
gone, its writes are queued again in order and cut afresh for the new
link; if part of it has gone, all of it is dropped, as a single text
write is.  The figures a session is given count its writes and not its
batches.  A session has a fixed number of slots for what it has asked
and the link has not taken, and a write gathered into a batch keeps its
slot until the window has taken the whole batch.  A session can
therefore write no further ahead of the peer on a link that compresses
than on one that does not.

The text of a stream circuit is compressed in the same batches.  When the
link can send, what the stream has due is cut at the effective packet
size, and each piece is a write that waits to be sent, so the batch
gathers them as it gathers a packet circuit's writes.  Pieces that wait
count towards the window of full frames beyond which the link reads no
more of the stream.

A write under any other PID goes out as it came, under that PID, on a
link that agreed compression or not, as LinBPQ
compresses only `PID == 240` (L2Code.c, the `AllowCompress` test before
`L2Compressit`).

Each compressed batch is independent — no persistent zlib dictionary
across batches.

**RX (reassembly and decompression):**

The receive window stores `(Pid, Bytes)` pairs so the PID travels
with the data through resequencing.  Decompression happens at the
delivery point (`take_rx_data`), after the receive window delivers
frames in order:

1. PID 0xF2: append info to `decompress_buf`, consume slot (V(R)
   advances), continue pulling.
2. PID 0xF1: append to `decompress_buf`, decompress.  First byte
   of decompressed output is the original PID.  Deliver decompressed
   data under that PID, so a batch carrying NET/ROM reaches the
   router's tap as LinBPQ's `RX_Q` would hand it on.  Clear
   `decompress_buf`.
3. Any other PID with empty `decompress_buf`: deliver normally
   (current behavior).

**Error handling — a batch that cannot be read is discarded and reported:**

Because consuming compressed fragments advances V(R), those frames
are acknowledged before the batch is known-complete.  If the batch
cannot be completed, the byte stream has a gap that retransmission
cannot fill.  AX.25 2.2's reassembler meets the same gap (C6.3.2,
error Z) by discarding the unit and going on, and so does this: the
batch is discarded, the session is told with `Received::Lost` and a
reason, and the link stays up.  A reset would lose more, what was in
flight in both directions, and a silent drop would leave neither end
knowing.

Cases that discard the batch:
- **Interleaving**: non-compressed PID while `decompress_buf` is
  non-empty (no sequence number gap — the frames are contiguous but
  the batch is interrupted).  The batch is lost and the frame that
  cut it off is delivered after the loss.
- **Decompression failure**: zlib inflate returns an error (corrupt
  compressed data).
- **Accumulation overflow**: `decompress_buf` exceeds a configured
  maximum size (defense against adversarial peers).
- **Output bound**: the batch inflates past `MAX_DECOMPRESS_OUTPUT`.

Cases that are NOT errors:
- **Sequence gap while accumulating**: a compressed fragment was
  lost.  SREJ/REJ is already in flight.  `decompress_buf` persists
  across the gap.  When the retransmission fills the gap,
  `take_rx_data` resumes.  This is normal recovery.

Link reset and disconnect clear `decompress_buf`: every teardown
resets the link thread's `CompressSession`, and so
does a link that comes up.  Whether to compress a write is asked of the
link's parameters when the write is cut into frames, so an XID that
settles it on a link that is up takes effect with the next write.

A text circuit can end while the link stays up for a network layer, and
the batch or the segmented unit then arriving may be either's.  The
first octet a batch inflates to is its PID, and a unit's first segment
gives its PID, so what is text is dropped, and the circuit is told it is
lost, while a NET/ROM or ROSE packet goes on being put together
(`LinkThread::cut_text_short`).  A batch of which too little has arrived
to inflate one octet is taken for text, the only thing that LinBPQ and
packetd compress.  The PID of what was being put together also says whose
the loss is ("The users of a link", below).

**Why peek-ahead is unsound:**

An alternative design would defer V(R) advancement until the
complete batch is visible in the receive window.  This deadlocks
when the batch exceeds the window size: V(R) doesn't advance, the
sender's window doesn't open, the terminal 0xF1 cannot be sent.
Well-behaved senders cap batches to the window size, but receivers
cannot rely on this.

**Invariants** (which of them the TLA+ model states is below):

1. **No partial delivery.** A compressed batch is atomic: either the
   full decompressed result is delivered, or nothing from the batch
   is delivered and the loss is reported to the session.
2. **PID contiguity.** Within a batch, every frame between the first
   0xF2 and the terminal 0xF1 has PID ∈ {0xF2, 0xF1}.
3. **Interleaving → discarded and reported.** A non-compressed PID
   mid-batch (no gap) discards the batch and reports it lost, then
   delivers the frame; never silent data loss.
4. **Gap → wait.** A sequence gap mid-batch triggers SREJ/REJ
   recovery, not the interleaving error path.  `decompress_buf`
   persists.
5. **Bounded accumulation.** `|decompress_buf|` ≤ configured max.
   Exceeding the bound discards the batch and reports it lost.
6. **Bounded decompression.** Decompressed output ≤ configured max.
   Prevents decompression bombs; a batch past it is discarded and
   reported lost.
7. **Clean state on reset.** `decompress_buf` is empty whenever the
   link is not in Connected or TimerRecovery.
8. **Negotiation gate.** PID 0xF1/0xF2 are only emitted when
   `params.compression == true`.
9. **Compression transparency.** Compression does not alter V(S),
   V(A), V(R) advancement, window bounds, flow control, or timer
   behavior.  Compressed frames are regular I-frames from the
   sequencing protocol's perspective.
10. **Well-behaved peers never lose a batch.** Contiguous batches
    within window bounds, with valid zlib data, always decompress
    successfully.

**TLA+ model** (`docs/packetd/formal/ax25_connected.tla`):

The model has `decompress_buf` (a count, not data), a PID per I-frame
(`Normal`, `CompressedMore`, `CompressedFinal`), a peer that may send
any of them (`PeerSendsIFrame`), a CompressedFinal that may fail to
inflate, and a well-behaved peer that sends no Normal frame inside a
batch and whose batches inflate (`WellBehavedSpec`).  It states 1
(`NoPartialDelivery`), 3 (`InterleavingLosesTheBatch`: the batch is
counted lost, the Normal frame delivered, and the link stays up), 5
(`DecompressBufBounded`), 7 (`DecompressBufClearWhenInactive`) and 10
(`WellBehavedNoLoss`, in `ax25_compress_well_behaved.cfg`), and the
paths the Rust tests `tla_trace1` to `tla_trace4` replay each have a
configuration that expects TLC to reach them.  2, 4, 6, 8 and 9 are
the code's and its tests': the model states no property for them, and
it holds no data to decompress or negotiation to gate.

##### Segmenter/Reassembler (`ax25::segment`)

AX.25 v2.2 Section 6.6.  Splits payloads larger than N1
(`max_info_len`) into multiple I-frames with a 2-byte segment
header, and reassembles them at the receiver.  A link segments only
once the two stations have agreed to it, which an XID exchange
completed in either direction does (6.3.2, 6.6;
`LinkContext::segments`); a link made with SABM, or with SABME and no
XID, has not agreed, and a reset by SABM or SABME ends the agreement
with the old link, unless the peer's XID came just before it.  On a link
that segments, text is segmented at modulo 128 and goes in plain pieces
of the paclen at modulo 8, and packetd's own layer 3, NET/ROM and ROSE, and a
circuit under a PID a client lists are segmented at either modulus.  On a
link that does not, text goes in plain pieces of the paclen, a client's largest
packet is N1, so a longer write is refused, and a layer 3 packet longer
than N1 is not sent and is logged; a frame under PID 0x08 is not
reassembled, and is acknowledged and dropped as a frame under any PID
nothing takes is.  Direwolf sends segments on every modulo 128 link
whether or not XID was exchanged, and the client is told nothing of
what it lost, so the link thread logs each one at warn with the neighbor,
the port and the option that would have it reassembled.  A
neighbor with the `segment_unnegotiated` option (packet-api.md,
"Neighbors") has links
that segment and reassemble as though they had agreed
(`LinkParams::segment_unnegotiated`, `Mac::neighbor_has`), as
IP's implementations segment every PID but text whatever the version:
the kernel's `ax25_output`, LinBPQ's `Send_AX_Connected` and JNOS2's
`segmenter` alike.  A piece of a layer 3 packet under its own PID would
be read as a packet of its own.  A change to the option takes effect on
a link that is up, as one to `long_info_fields` does.

**Wire format (Figure 6.2):**

Each segmented I-frame has PID 0x08 (`SegmentationFragment`).  The
info field starts with a 2-byte segment header:

- Byte 0: PID 0x08 (already in the frame's PID field)
- Byte 1 (segment control): `F * 128 + segments_remaining`
  - F=1 on the first segment; F=0 on all others
  - `segments_remaining`: 7-bit count of segments still to come
    (0 on the last segment)
- Byte 2 (first segment only): the original PID of the unsegmented
  data unit

The first segment holds the original PID as its first data byte
so the reassembler knows which protocol the payload belongs to.

**Architecture — layered above the state machine:**

`SegmentSession` is a pure data-transformation layer, same pattern
as `CompressSession`.  The state machine is segmentation-unaware —
it just passes PIDs through `on_data_request(pid, data)`.

Layering order (TX): upper layer → `CompressSession` → `SegmentSession`
→ `on_data_request` per segment.  Compression runs first because
compressed output may exceed N1 and need segmentation.

Layering order (RX): `take_rx_data` → `SegmentSession` →
`CompressSession` → upper layer.

**TX (segmentation):**

`segment_outbound(pid, data, max_info_len)` returns
`Vec<(Pid, Bytes)>`:
- If `data.len() <= max_info_len`: pass through unchanged
- Otherwise: split into chunks of `max_info_len - 2` bytes (2 bytes
  reserved for segment header).  First chunk gets F=1 + original PID
  prepended.  All chunks get PID 0x08.

The link thread calls it with the paclen in force for the writer in the
place of `max_info_len`, or with the shortest piece that 128 segments can
carry the write in, up to N1, if that is longer.  The paclen in force is
the link's own, or the one that the session asked for if that is shorter,
and never more than N1 (`LinkThread::held_to_n1`).  So a write is cut into
segments when it is longer than the paclen, although a frame of N1 would
hold it.  It stays one unit, and the far end reads it whole.  The cutting is done when the write's first piece is
offered to the transmit window, under the parameters of the link that is
up then, not when the session hands the write over.

**RX (reassembly):**

`reassemble_inbound(pid, data)` returns `ReassembleResult`:
- Non-0x08 PID: pass through (`Data(pid, data)`)
- PID 0x08 with F=1: start new reassembly (allocate buffer, record
  segment count, extract original PID from first data byte)
- PID 0x08 with F=0 whose count is one less than the last segment's:
  append to buffer
- When remaining reaches 0: deliver `Reassembled(original_pid, data)`
- A continuation with no first segment, or a truncated header:
  `Error`
- A continuation whose count is not one less than the last
  segment's: `Error(OutOfSequence)`, the unit discarded (AX.25 2.2
  C6.3.2, error Z), as JNOS2's `procdata` and Linux's
  `ax25_rx_fragment` do

A reassembly in progress is `Reassembly { pid, buf, awaiting }`,
`awaiting` an `Outstanding`, 1 to 127 segments still to come; one
awaiting none is delivered, not held.  Each continuation taken
lowers `awaiting` by one, so a unit is at most 128 segments of at
most N1 octets each, or 256 where N1 is less, or 260 on a link to a
neighbor, or on a port, with `long_info_fields` (a longer I frame is
error O and is not taken); the reassembler itself bounds no segment.
- A frame that is not a segment, or a first segment, while a unit
  is being put together: `Abandoned`, the unit lost and the frame
  then taken as it would have been (AX.25 2.2 C6.3.2, error Z)

`reset()` clears partial reassembly on disconnect.

A unit that cannot be put together is discarded and the session is
told with `Received::Lost` (reason `Reassembly`); the link stays up,
as for a compressed batch that cannot be read.

**Invariants:**
- Segment count in header matches actual segment count
- First segment holds original PID
- Reassembled payload equals original byte-for-byte
- Partial reassembly never delivered
- No TLA+ model changes — segments are regular I-frames from the
  sequencing perspective

##### Timer Architecture

**Layer 2 (AX.25 data link):**

T1 is the port's configured `t1`, floored by the time a longest
frame takes to go and come back: `frame_bits * 2 / baud_rate`, so
T1 never expires before an answer could have arrived.  The baud rate
is implicit in the port's configured modulation
(`Modulation::baud_rate`: AFSK1200 → 1200, G3RUH9600 → 9600).  A
question smaller than a data frame -- an XID -- is timed by its own
size and the peer's response delay, never longer than T1.

That is the least T1 is.  It lengthens to what the link measures the
channel to need: a Jacobson/Karels estimator (RFC
6298, the same `JacobsonKarels` the NET/ROM transport keeps) is fed
the link's round trips, and T1 is `SRTT + 4 * RTTVAR`, never less
than the least and never more than four times it -- N2 retries at
that is what a link that stops answering costs.  It never shortens
below the least: the operator's `t1` is what the link assumes of a
channel until the channel proves slower, and a LinBPQ peer's fixed
FRACK is not made to look slow by a T1 that has learned to be
short.

The link keeps no clock, so it marks where a round trip begins and
ends (`Effects::round_trip`) and the link thread stamps both and
hands the difference to `LinkContext::measured`.  What is timed is
the first frame out -- T1 starting with it -- and its acknowledgment
is the sample; a frame sent while one is being timed joins it, and
an acknowledgment of the later one alone is no sample, since it was
sent after the timing began.  An enquiry -- T3's, or the first T1
sends -- is timed too, and its answer is short of what a data frame's
acknowledgment covers by a longest frame's air time both ways and
the peer's response delay, which is added.  Karn's rule is the
link's to keep, since only it knows what went out twice: a frame
sent again on REJ or SREJ, and an enquiry sent again at a second
T1, discard what was being timed, and what comes back for it
measures nothing.  An SREJ with F set is no measurement either.  A
station sets F on an SREJ whose N(R) is its V(R) whether or not it was
polled, so one that arrives while an enquiry is out may have been sent
before the peer heard the enquiry, and the time since the enquiry went
would then be shorter than the path (urf-73c.22).  It ends the enquiry
and discards the timing (`TimerRecovery::answer_round_trip`), and only
an RR, RNR or REJ with F set gives a sample.  Under a DAMA master T1 says nothing, and nothing
is timed.  The time the channel was busy while a round trip is
being timed is not part of the round trip: T1 is paused for it, so a
sample that held it would count it twice.  Direwolf's is the same: its
smoothed round trip is fed T1 less the time T1 had left, the pause
given back first.

**T1 is paused while the channel is busy.**  The peer cannot answer
while the channel is occupied, so T1 does not run then.  A channel is
busy for any of three reasons: the modem detects carrier on it, as its
`WatchDcd` stream reports, the modem has frames of the port's that it
has not answered (urf-knn.68.530), or the port holds frames for a DAMA
master's next poll (see DAMA slave, below).  Carrier detect does not cover
the second.  A modem does not detect its own transmission, and a frame may
also wait at the modem for a clear channel and for TXDELAY.  At 1200 baud
a window of four longest frames takes about twice as long to send as the
least T1, so a T1 that ran meanwhile would poll a peer that had not yet
heard the end of the window.

The T1 deadline is shifted forward by the time the channel was busy,
which preserves the remaining clear-channel time, and T1 does not fire
while the channel is busy.  Time for which more than one reason holds counts once.
A port whose `WatchDcd` stream has ended or failed has no carrier until
the stream is back, and one whose `Transmit` stream has ended has no
frames unanswered ("Modem state: reconnect, health and gauges", below),
so its links' T1 runs.

How long the channel has been busy is the channel's to keep, not the
link's (urf-knn.61).  The port thread stamps each change as it hears it,
and `port::Mac` keeps the total (`busy::Clock`).  A link reads the
total at every step and moves T1's deadline, and the start of the round
trip it is timing, forward by what has been added since its last look.
However late a link looks, T1 never fires before the clear-channel time
it was started for has passed, and a busy time that came and went
between two looks is counted.

When the channel becomes clear, the port thread wakes the links on its
port, so that each waits for T1 again from then (urf-knn.63).  Nothing
wakes them when it becomes busy: the next look counts it.  The wake has a
channel of its own, one deep.  A second wake says no more than the first
and may be dropped, but on the channel that tells a link to disconnect it
could take the place of that word.

T3 is *not* paused — it operates on minutes-scale idle supervision
where pausing is unnecessary.  T2 is not either: it limits how long this
station holds an acknowledgment back, and waits for nothing from the
peer.  Pausing T1 follows Direwolf's approach (`pause_t1` / `resume_t1`
in `ax25_link.c`).

**T1 and T3 follow acknowledgments** on a link that is Connected,
as SDL C4.7's "check I frames acknowledged" and Linux's
`ax25_check_iframes_acked` have it (`Connected::acknowledged`).  An
N(R) on an I frame, RR or REJ that acknowledges everything sent stops
T1 and starts T3 to watch the idle link; one that acknowledges more,
short of everything, starts T1 over for what is left; one that
acknowledges nothing new leaves both.  Without this an I frame
acknowledging everything left T1 to expire into recovery for nothing.
A busy peer's T1 runs on, and with nothing outstanding an RNR starts
it and stops T3 (SDL C4.7a), so the link asks again if
the peer never says otherwise.  An RNR that only repeats the first does
not start T1 over, as C4.7a starts it only where it is not running, so
the poll goes when it is due however often the peer says it is busy
(urf-knn.68.371).  A final RNR that ends recovery does the
same.  A REJ that sends frames again starts T1 over and stops
T3, as C4.4's REJ stops both and the frame that pops off the queue
starts T1.  An SREJ does the same (`Connected::selectively_rejected`),
with F set or clear, since C4.4c stops T3 and starts T1 when the frame
it names goes again; one with F set that acknowledges everything stops
T1 and starts T3, as an RR would.  Were T1 left where the first copies
had started it, it could run out with the second copy still on its way,
and the link would enter recovery and poll for nothing.  The first
frame out starts T1 and stops T3 (C4.4, "I frame
pops off queue"), and a link that comes up on our call starts T3 (the
UA in C4.2), as one that answered a SABM(E) always has.  So T3 runs
only while nothing is outstanding.  In timer recovery an I or S frame
that is not the final response takes its N(R) and leaves T1 and T3
alone, as Linux's state 4 does: only the final response ends
recovery, and T1 running out is what asks for it.  That holds for a REJ
or an SREJ that has frames sent again too, where figure C4.5 starts T1
over.  Each T1 that runs out in recovery counts toward N2, so a peer
that sent one such frame after another, each within T1 of the last,
would keep the link from ever counting to N2.  Under a DAMA
master T3 is what notices that the master is gone, so it runs all the
time and each frame of the master's starts it over.  It is then no longer
than the `master_silence` of the port's `dama_slave` block, whatever a
client has asked for, because the port sends nothing while it waits
(`LinkContext::masters_silence`).

**T2, the response delay** (`resp_delay`, 500 ms by default): the
acknowledgment a received frame owes the peer.  N(R) advances on
receipt — `insert` moves V(R) over the run with no hole in it — so a
frame is acknowledged when it arrives, whether or not the session
has read it.  A peer cannot tell an acknowledgment withheld from a
frame lost, and answers both the same way, which is how LinBPQ comes
to stop accepting anything from us.

The receive window has two cursors and the difference between them
is what the session has not read.  When that fills the buffer the
link says RNR, which is what AX.25 has for a receiver that cannot
take more, and the peer waits rather than retransmitting.  A window
with a hole in it has room for the frame that fills the hole,
however far its extent reaches, so what says the receiver is full is
what it holds, not what it spans.

The model says so too.  `AcknowledgedOnArrival` is what
[ax25_connected.tla](/docs/packetd/formal/ax25_connected.tla)
asserts: the tracked V(A) and the one derived from
the buffer are the same number.

An acknowledgment is owed for a frame that moves V(R) and for the one
that fills the window, and each such frame restarts T2.  A frame taken
out of sequence moves nothing, so none is owed for it, though it
restarts T2 where one is owed already.  Any frame with N(R) that goes out
first (an I-frame, a REJ, the RNR that enters busy, the RR that clears it)
satisfies it, as C4.4 clears acknowledge pending at a REJ
(urf-knn.68.672).  An SREJ with F clear acknowledges nothing and leaves
it owed; on expiry the link sends RR with V(R), in timer
recovery as in Connected (SDL C4.5's LM-SEIZE confirm with
acknowledge pending; Linux's `ax25_std_t2timer_expiry`).  Taking a frame
tells the peer nothing it does not know, except where it made room:
that withdraws the RNR with an RR at the same N(R).

**Layer 4 (NET/ROM transport):**

NET/ROM circuit sessions use Jacobson/Karels (RFC 6298) adaptive T1
with RTTVAR tracking.  Binary exponential backoff: T1 doubles for each
expiry since a round trip was last measured, up to 2^4 and capped at
600 seconds.  An acknowledgment of a frame sent again measures nothing
and leaves the backoff where it is (Karn; JNOS2 resets its backoff
level only on such a measurement, nr4.c); N2 counts expiries with
nothing acknowledged in between, as LinBPQ and Linux count them.  T1
is never under 10 s, which is also what it is before a round trip is
measured: a far end holds its acknowledgment for up to its own T2
before sending it alone, and LinBPQ's default for that (L4DELAY) is
10 s.  None of LinBPQ, Linux or JNOS2 starts a circuit's T1 from the
routing table, and neither does packetd.

A connect request says its node's circuit T1 where that node is LinBPQ
or Linux: two octets after the fifteen, whole seconds low first, with
0x40 of the second LinBPQ's compression flag and only its bottom four
bits read (`L4Code.c:509-514`, `:2037-2044`; `af_netrom.c:1008`;
`nr_subr.c:174`; `ConnectRequestInfo::t1`, `CircuitT1`).  Ours says
our floor, rounded up.  The far end's is ours until a round trip is
measured, within our floor and cap and no more than the 300 s LinBPQ
takes of a caller's (`L4Code.c:2103-2108`), so the two ends start
timing each other alike; Linux instead only lowers its fixed T1 to it,
having no estimate to take over.

#### `urf::ax25::codec::Addressed::digipeat`

```rust
impl Addressed {
    pub fn digipeat(&mut self, our_ids: &[station::Id]) -> Option<station::Id>
}
```

A frame parsed to its addresses (`Addressed`) is all a digipeater
needs, and `digipeat` is `Path::repeat` on its addresses.  It mutates
the frame in place: if the next unrepeated digipeater address matches
one of our station IDs (all preceding H-bits set), it sets the H-bit on
the matching entry and returns the matched ID.  Returns `None` if no
digipeating is needed.

The digipeat function only modifies the frame — it does not decide
where to transmit.  The switch the receiving port is on does: the frame
leaves where its next station was last heard, or by every port of the
switch when that station has not been heard
([packet-switch.md](packet-switch.md), "AX.25").

#### n-N aliases

APRS paths name a digipeater by an n-N alias, `WIDEn-N` or `TRACEn-N`:
`n` the hops the sender asked for and `N` the hops left.  A digipeater
is not APRS's alone, so the port repeats them, not aprsd.

A port's `digipeat_trace` and `digipeat_flood` name n-N aliases and
the most hops (`n`) the port honors of each, one to seven; an alias
is at most five characters, leaving room for `n`, and is named once
on a port.  They apply to UI
frames only, and only when the port repeats UI frames (`digipeat`
`on` or `ui_only`).  When the next unrepeated hop of a UI frame is
`ALIASn-N` for an alias the port names, with `1 <= N <= n <= hops`:

- **Trace:** our port's callsign goes into the path before the hop,
  marked repeated, and the hop's `N` goes down by one; at zero the hop
  is marked repeated.  A path of eight digipeaters already has no room
  for our callsign, and the hop is only decremented.
- **Flood:** the hop's `N` goes down by one, and at zero it is marked
  repeated.

An exact alias or callsign match (the port's digipeat aliases, in the
identity) is
tried first.  A UI frame the port has repeated by an n-N alias, among the last 256
it repeated so, is not repeated again for 30 seconds: one with the same source, destination
and information field heard again in that time is a copy coming back
from another digipeater (the APRS duplicate check, as aprsd and
Direwolf keep it).  The frame leaves by the ports the switch names for
its next station, as one repeated by an exact match does.

After an n-N hop, a hop of ours further on is not repeated: the frame
goes out with it still ahead, as AX.25 2.2 repeats one hop per
reception and as Dire Wolf leaves it by default (urf-9bm). A port's
`digipeat_preempt` (`"mark"` or `"drop"`, unset by default) instead
repeats such a frame as APRS 1.2's preemptive digipeating says
(aprs.org/aprs12/preemptive-digipeating.txt): when a UI frame the port
would pass names the port's callsign or one of its digipeat aliases
at or after its next unrepeated hop, that hop becomes the port's
callsign, marked repeated, and the unrepeated hops before it are
marked repeated (`mark`) or every hop before it is dropped (`drop`).
Preemption is tried before the n-N aliases and matches only the
port's own callsign and aliases, and never one whose callsign ends in a
digit, as an n-N alias's does (a fill-in `WIDE1-1` among the aliases):
the document says generic n-N digipeating must not preempt, and a
callsign ends in a letter. A preempted
frame is checked against the same duplicate list and leaves by the
same port as one passed by an n-N alias. The document's marking of the
reserved bits in `mark` mode is not done.

`docs/packetd/formal/digipeat.tla` models these rules beside the exact
ones, checked with TLC (`digipeat_n_n.cfg`): only a UI frame on a port
repeating UI frames passes an alias (`AliasesRepeatOnlyUI`,
`RepeatedAsThePortAllows`), and only when no exact hop was repeated and
the hop is not one the port holds (`ExactMatchFirst`); only an alias the port
names, within its hops (`PassesOnlyItsAliases`); the hop is counted down
and marked repeated at zero (`CountsDownTheNextHop`), a trace inserts
the port's callsign only while the path has room
(`InsertsOurCallWhenTracing`, `PathFits`); a frame passed is remembered
and a copy is not passed again (`RemembersWhatItRepeats`,
`NoDuplicateIsRepeated`), the 30 seconds abstracted to an expiry that
may come at any time; and it leaves where the port's switch says, as a
frame repeated by an exact hop does (`SentWhereTheSwitchSays`).  A
configuration for each rule
seeds a switch without it, and TLC finds it broken.  The switch's
routing tests check the same rules over every path of one or two hops,
and each padded to eight digipeaters (`routing_properties_of_n_n_aliases`).
`digipeat_preempt.cfg` checks preemption: only when the port preempts and
would pass the frame (`PreemptsOnlyWhenItMay`), before any n-N alias
(`PreemptsBeforeAnAlias`), never on an n-N alias of ours
(`NeverPreemptsAnNNAlias`), at the first hop of ours, marking or
dropping the hops before it (`PreemptsTheFirstOfOurs`), and remembered
as a passed frame is (`RemembersWhatItPreempts`), each with a seeded
configuration TLC finds broken.

The model's ports and station IDs are model values, and the spec treats
them interchangeably but for `Digits`, the IDs whose fields are network
addresses. `digipeat.cfg` and `digipeat_n_n.cfg` therefore declare
`SYMMETRY Symmetry`, every permutation of the ports with every
permutation of the IDs outside `Digits`, and TLC checks one state of
each class. This is sound for them: they check invariants and
`[][A]_vars` properties whose actions every such permutation preserves,
and `Spec` has no fairness and no liveness property.
The other configurations have one port, one ID
outside `Digits`, or a seeded fault, and run without it.

#### `arngll::frame`

Core types for ARNGLL frame parsing and encoding, reimplemented from
the ARNGLL specification (reference code: `arngll-rust`, MIT license):

- **`FrameInfo`** — parsed ARNGLL frame: frame type, addresses,
  optional network ID, optional relay address with `Direction`
  (`Inbound`/`Outbound`), optional security header, ack-requested flag.
- **`Direction`** — relay direction: `Inbound` (toward relay) or
  `Outbound` (from relay).  Bundled with the relay address as
  `relay: Option<(HamAddr, Direction)>` — no direction without a relay.
- **`FrameType`** — `Beacon`, `Data`, `Ack`, `MacCommand`.
- **`NetworkId`** — newtype over `u16`.
- **`Fcf`** — Frame Control Field (2 bytes): version, frame type,
  address lengths, flags.

Addresses use `HamAddr` from the `hamaddr` crate.  Variable-length
(2/4/6/8 bytes) based on callsign length.  What an address is,
`HamAddr::kind`, goes by its first chunk as ARNCE's special
addresses say: a station's callsign (every chunk a valid encoding,
none after a zero one), the all-nodes broadcast `FFFF`
(`HamAddr::BROADCAST`), an IPv6 (`FAxx`) or IPv4 (`FBxx`) multicast
group, a temporary short address (`0001` to `0639`, which this link
layer does not support), the empty address, or a reserved form.
`HamAddr::parse`, the wire's, takes a station, the broadcast and the
groups, and refuses the rest, as the specification says a receiver
must; `try_from_callsign("")` is refused too.  Only a station's
address is unicast, and only a unicast frame is acknowledged.

#### `arngll::beacon`

What beacon frames and MAC command frames say.  A `Beacon` is the
network protocol number (an EXI variable integer of at most three
bytes), the parameters (CoAP option encoding, RFC 7252 3.1, with
ARNGLL's numbers: 2 Caps, 4 Network-Name, 6 TSA, 8 PHY-MTU; any
other, or a defined one with a value of the wrong shape, kept as
`Param::Other` as it came) and, after a zero byte, the nonce of the
request it answers.  A `MacCommand` is a beacon request with an
optional nonce of one to eight bytes, a signal report request, or a
signal report response (RSSI, noise floor, LQI, transmit power), or
`Other` as it came.  The specification's example bytes disagree with
its tables (a beacon request numbered 7 where the table says 1, a
network name under number 2 where the table says 4, and a name a
byte short): the tables are followed.

Frame parsing: `FrameInfo::parse(&[u8]) -> Result<(FrameInfo, &[u8]), Error>`
where the returned slice is the payload.  Encoding via
`FrameInfo::to_vec(&self, payload: &[u8]) -> Vec<u8>`.

FCS handling: when operating over HDLC (timberwolf), the HDLC layer
handles FCS.  The ARNGLL-level FCS is only relevant for non-HDLC
transports.  We do not double-FCS.

#### `arngll::relay`

ARNGLL relay is simpler than AX.25 digipeating: a single relay address
with a `Direction`.  `Heard::of(info, payload, raw)` says which of three things
a frame heard is: an `Ack`, a frame `TowardRelay`, or one that has `Arrived`,
directly or from a relay.  Only an `Arrived` can be opened, taken or
acknowledged, so a frame on its way to a relay cannot be mistaken for the
relay's copy of it.  The one thing to do with a `TowardRelay` is
`TowardRelay::sent_on`, which gives the `Arrived` that the relay transmits, and
which the relay itself hears if the frame is for it.  Its octets are those that
came with the direction bit set, and not the frame encoded again.

As with AX.25 digipeating, the protocol crate only produces the
modified frame.  The switch decides whether the relay is this station.

MAC-layer ack generation is a separate concern: when `ack_requested`
is set on a frame that has arrived, `Arrived::ack` is the Ack that it asks
for, with the CRC of the frame's octets.  `Ack::to_await(frame, raw)` is the
Ack that the sender of a frame waits for: of the frame itself, or, if the
frame is on its way to a relay, of what the relay will send.

#### `netrom::header`

Network header (15 bytes):
- Origin callsign (7 bytes, AX.25 shifted format)
- Destination callsign (7 bytes, AX.25 shifted format, extension bit set)
- Time-to-live (1 byte)

Both callsign fields use the same 7-byte encoding as AX.25 address
subfields (6 shifted ASCII bytes + SSID byte), but they are standalone
fields — the HDLC extension bit (bit 0 of the SSID byte) has no
chain-termination meaning here.  Parsed with a dedicated `NodeAddress`
reader, not the AX.25 address-chain parser.

packetd writes the origin with the extension bit clear and the
destination with it set, as the NET/ROM document's figure gives the
destination ("AX.25 shifted format w/EOA bit") and as Linux
(`nr_out.c`) and JNOS2 (`htonnr3`) write it.  LinBPQ writes the
destination as its tables hold it, with the bit clear, except when it
turns a frame round to answer it (`L3SWAPADDRESSES`), where it sets
the bit on the origin instead.  All three compare a header's
addresses with the bit masked off, and packetd reads either: the
reader ignores the bit in both fields.  A frame packetd forwards is
written again, so it leaves with the destination's bit set whatever
it arrived with.

Transport header (5 bytes):
- Circuit index (1 byte)
- Circuit ID (1 byte)
- TX sequence number / remote circuit index (1 byte) — repurposed
  in connect-ack
- RX sequence number / remote circuit ID (1 byte) — repurposed
  in connect-ack
- Opcode and flags (1 byte): bits 0-3 opcode, bit 4 reserved,
  bit 5 more-follows, bit 6 NAK, bit 7 choke

Opcodes: connect request (0x01), connect ack (0x02), disconnect
request (0x03), disconnect ack (0x04), information (0x05),
information ack (0x06), and reset (0x07), Paula's extension in
Xrouter, which LinBPQ and Linux send for a frame naming a circuit
they do not have.

The choke flag (bit 7) has dual meaning: in information/info-ack it
means "stop sending"; in connect-ack it means "connection refused."

Additional fields per opcode, in the info payload:
- Connect request: proposed window size (1 byte), originating user
  callsign (7 bytes), originating node callsign (7 bytes).
- Connect ack: accepted window size (1 byte).  The transport header's
  TX-seq and RX-seq bytes hold the responder's circuit index and
  circuit ID respectively (not sequence numbers).

Types mirror the wire format with `TryFrom<&[u8]>` and `encode()`.

#### `netrom::frame`

`Frame` is the layer-3 frame: the network header and, unread, the
transport header and what follows it.  `parse` reads
the network header and takes the rest whole, refusing a frame of
fewer than 20 bytes; `encode` writes it back byte for byte, and
`forwarded` changes only the TTL.  Routing needs nothing more, so a
transit node forwards a frame whatever its transport header says,
LinBPQ's CREQX (opcode 8) or an opcode a later implementation adds,
as LinBPQ (`L4Code.c:156-160`, `227`) and Linux (`nr_route_frame`)
route on the network header alone.  `transport()` reads the transport
header and the information, and only the router's `on_local`, for a
frame that is ours, calls it; a CREQX for us is where the operator is
told a node asked for a service by number.  `info()` is what follows
the transport header, unread, which is where an L3RTT frame's message
is.  `Frame::new(network, &transport, info)` builds a frame we send.

#### `netrom::routing`

The routing table, sans-IO and generic over the daemon's port key
(`Table<port::Num>` in the daemon): it tells one port from another and
nothing more.

- `Quality` is a `NonZeroU8`; zero on the wire is a withdrawal and is
  `None` wherever an `Option<Quality>` is read.  `Alias` is the six
  space-padded bytes as they are on the wire.
- `Nodes` is the NODES broadcast: `0xFF`, the sender's alias, then
  21-byte entries (destination, alias, next hop, quality).  `parse`
  strips the prefix itself and skips entries whose callsigns do not
  decode; `fragments(paclen)` splits into UI frame bodies of at most
  `(paclen - 7) / 21` entries, and at least one frame, so an empty
  broadcast says the node is alive.
- A neighbor is named by `Via { id, port }`; the same station on two
  ports is two neighbors.  A `Neighbor` holds our quality to it (the
  port's when first heard), a lock, and `other_end`: what it thinks its
  link to us is worth.
- A `Destination` holds its aliases, a lock, an `active` flag the router
  sets while a circuit to it is open, and at most three routes best
  first.  A route heard through the same neighbor refreshes; a new one
  fills a free slot or replaces the worst unlocked route when better.

Arithmetic (LinBPQ L3Code.c): a route advertised at `q` through a
neighbor of quality `n` is worth `(n * q + 128) / 256`.  For an
indirect route (next hop not the sender itself) 255 is taken as 254,
so a minimum quality of 255 admits only a node's own applications;
the best indirect quality heard raises `other_end`, and on a port that
normalizes the result is rescaled by `n / other_end` and capped at
`n`.  `other_end` is first learned from the sender's entry for our own
callsign, once.  An entry whose next hop is us is a loop and is a
withdrawal; an entry for an address of the station's own is skipped; our
own broadcast heard again is ignored.

Logic: the sender becomes a neighbor and a destination through
itself, and a neighbor that is not configured is put back at the port's
quality, which undoes what lost links took from it; a withdrawal
of what we never had is nothing; a locked destination learns its alias
and nothing else; a full table evicts the worst unlocked, inactive
destination (one with no routes first, then the one whose way there ranks
last, INP3's word before NET/ROM's) or takes nothing.  `age()` steps
every unlocked route's obsolescence down and forgets a destination with
no routes unless it is active.  `link_lost(via)` derates the neighbor and
every unlocked route through it to two thirds, never below 1, so another
way is preferred until the neighbor's next NODES broadcast restores this
one.  `nodes_for(port,
paclen)` advertises each destination's best route at or above the
minimum quality, a route on the same port at 230/256 of itself, after the
node's own applications.  `own_nodes(paclen)` advertises the applications
alone.
Everything a neighbor teaches the table comes in by one of two methods,
so that a rule for what may be held is written once.  `hear_netrom` takes
what a neighbor is worth as a way to a node, whether an entry of a NODES
broadcast says so, the broadcast itself or a frame the neighbor passed
on.  A way worth less than the minimum quality, or one withdrawn, is not
held, and one already held through that neighbor goes.  A frame passed
on says only that the way works, so where the table holds a way through
that neighbor the frame renews its obsolescence count and leaves it the
quality NODES gave it; only a node with no way through that neighbor is
given one, at the neighbor's own quality.  `hear_inp3`
takes the time and hops of a way, from a RIP or from a change in the
transport time, and holds none past our limits.  The minimum does not
apply to a configured route, which is the operator's word, nor to a
route derated since it was heard, which is only put behind the others.
`route(frame)` is `Local`, `Forward { via, frame }` one hop older,
`Expired`, or `NoRoute`; the frame's origin becomes a destination with
no routes so what it says later has a home.  `lock(via, quality)` is a
configured route: neighbor and destination locked, never aged, derated,
or replaced.  It takes the place of the NET/ROM routes that were learned
to the station before.  No broadcast changes a locked destination, so
they would stay at their last quality and could outrank the configured
route.  The INP3 routes stay, since INP3 goes on keeping them up to date
(urf-knn.68.501).  A station configured on two ports has two such routes, and
its destination is locked until both are gone.  A route's
`Obsolescence` is one of two things, `Locked` or a count of the broadcast intervals it has left, which is never
zero, since a route is dropped when its count gets there.  NET/ROM
itself writes a locked route as one with a count of zero, and LinBPQ
as one with a count of 128 or more; the table keeps the state apart
from the number, and each reader writes it in its own form.

A neighbor is kept for as long as something uses it: it is configured,
a route of either kind goes through it, its interlink is measured, or
the node has a link to it, up or being set up.
`forget_unused_neighbors(has_link)` drops the others, and the router
calls it at each of the node's broadcast intervals, just after `age()`.
The table does not know the links, so the router says which neighbors have one.  A
neighbor that falls silent therefore goes when the last route through it
does, which is `obsolescence_init` intervals after it last said anything
that renewed one.  The neighbors left after each interval are the
configured ones, those with a link, and those the destinations' routes
name, and `max_destinations` bounds the destinations.  A neighbor heard
again later is a new one, at its port's quality, and what it thinks of
its link to us is learned again.

An address is the station's own if it is the node's, or if the identity
lists it among the node's further addresses.  `addresses_are` replaces that
list.  Nothing a neighbor says creates a destination at such an address,
whether in a NODES entry, a RIP, a frame's origin or as the sender of the
broadcast itself.  An address may be listed after a route to it was
learned, so when the list changes the table drops the destinations at the
addresses it now has, even while a circuit is open to one.  If such a
destination is a configured neighbor, the lock and its route stay, since
they are the operator's, and everything learned about it goes.  `route`
answers `Local` for an address of the station's own and for no other,
whatever is bound or advertised (`is_our_own`, which asks
`urf::netrom::Addresses`).  Nothing is advertised for an address
merely because it is the station's own.

Without this rule a node hears its own address back from its neighbors,
and the table would take a route to it from the first broadcast that
names it.  Calls to the address would then leave the station, come back
and go around until their time to live ran out.

An endpoint does not make its address the station's own.  The addresses
are the station's configuration, and `Bind` selects among them, as it
does for a socket, whose address must already be an interface's.  The
session interface refuses a name at any other address before the router
hears of it (`api/service/addresses.rs`).

`advertise(address, alias, quality)` is an application of the node's
own: advertised as reached through the node at that quality.  The
address is always one of the station's.  It may have any number of
aliases, and each is an entry of its own in a NODES broadcast and a RIP
of its own in a RIF, in the order of address and alias.
`withdraw(address, alias)` takes one back, and an address with none left
is no longer an application.  `alias()` is the one that heads the
broadcasts: the alias the node was configured with or, if it has none,
the first in that order of those advertised for its address.  The node's
other aliases are entries for its own address at quality 255, so that a
neighbor gives the node the quality of the link whichever entry it
reads.  What a neighbor of another kind makes of several is its own
affair.  LinBPQ (`L3Code.c`) and Linux's `nr_add_node` keep one alias
for an address and take the newest they hear, and JNOS2 (`nr_routeadd`)
keeps the first.

The table keeps every alias it hears for an address, up to 16
(`routing::aliases`), finds it by any of them, and tells each of them
on, an entry or a RIP for each.  Nothing in NODES or a RIF
withdraws an alias, so one is forgotten when it has not been heard for a
while.  An alias heard in NODES ages with `age()` and lasts as many
broadcast intervals as a route does.  One heard in a RIF lasts three of
the hourly refreshes (`age_inp3_aliases()`), the three hours after which
LinBPQ gives up an INP3 route that a neighbor has stopped repeating.  An address keeps
the alias heard last, whatever its age, so that a node known by one name
does not lose it while there is a way there.  The aliases are in order
of how lately each was heard, and those heard together in the order they
were first heard, so a node that has been given another name goes by the
new one from the next broadcast.

An alias is believed when the node it belongs to gives it, for itself or
an application of its own, or when it comes from the neighbor on the
best route there, or when the address has none.  A quality falls with
each hop, which is what ends a route that nodes tell one another of in a
circle, but an alias has nothing like it: two nodes that each took the
other's word would keep a name alive for good after its owner had given
it up.  Best routes lead toward the node, so a name taken only along
them goes out in turn at each node behind the one that stopped saying
it.

INP3 routes live beside the NET/ROM ones.  A
`Destination` keeps up to three `Inp3Route`s by `(time, hops)`; a
`Neighbor` whose interlink is measured has a `Peer` with our
transport time to it and the limits it stated; `Peer::new` keeps the
transport time at 10 ms or more.  `hop(destination)`
is the way there, INP3's word before NET/ROM's, and `route` uses it.
`interlink(via, peer, port)` makes a neighbor an INP3 one;
`heard_rif(from, rif)` takes each RIP as a route through `from` with
our transport time added, within `Inp3Params` (max hops, max time),
a negative RIP taking every unlocked route through `from` away, the
NET/ROM one included, since it is the neighbor's own word that it
cannot reach the node.  A RIP past our limits takes away the INP3 route
it would have replaced, because the specification has a node treat a time
or a hop count over its limit as unreachable, and an INP3 route does not
age.  The NET/ROM route through `from` stays, since the neighbor can
still reach the node.  A route that is lost leaves the table at once, and
the fastest of those that are left is the way there from then on.

What an INP3 neighbor has still to be told is not marked anywhere.  It
is the difference between two things: what that neighbor was last told,
and what the table has for it now.

What it was last told is kept with its interlink: for each node, the
time, the aliases and the options that the RIFs we made for it have said.
This record begins empty when our own RTT message first comes back,
because the specification has no other data sent before then, and it goes
when the interlink goes.  A new interlink therefore has everything to be
told, and nothing else in the table has to be cleaned up after a lost
one.  The record is kept apart from the destinations, so it outlives a
destination that is evicted, forgotten or replaced by an address of the
station's own.

What the table has for a neighbor is computed by one function, which
holds every rule of what may be told to whom.  It gives this node and its
applications at one hop, and the fastest INP3 route to each destination a
hop further, with these exceptions.  An address advertised here is told
only as our own, whatever other way to it is known.  A neighbor is told
nothing of itself, of a node whose way leads through it, or of a route
past the limits it stated.  On a port whose `broadcast` is `"own"` only
the station's own addresses are given.  A neighbor that was told of a
node before its way came to lead through that neighbor now hears that the
node cannot be reached, which is what the specification calls poison
reverse.

The difference is of four kinds:

- *Worse*: the neighbor was told of a node that we no longer have for it,
  or have at a time slower by the threshold (3 ticks, and 120 percent of
  what it was told).  The first goes out at the horizon with 31 hops, and
  the node then leaves the record.
- *New*: we have a node that the neighbor was not told of, or an alias or
  options that it was not told.  An alias that a node has given up is not
  news, and it ages away at the neighbor as it did here.
- *Better*: we have a time faster by the threshold (3 ticks, and 80
  percent).
- Anything smaller, a change of hops alone included, waits for the
  refresh.

When the fastest route is lost and a slower one is left, the neighbor is
told the slower time, and not first that the node cannot be reached.  The
specification counts a slower target time as negative information just as
it does a loss, and lets a node offer the best route it has.

`next_rif(to, news, scope, paclen)` makes one RIF of the difference, and
records what that RIF says, and nothing else, as told.  Worse news goes in first,
then new, then better, and then whatever a refresh has still to repeat.
The record is kept by alias as well as by node, so a node with more names
than one RIF holds has the rest of them left as a difference.  When there
is nothing to tell there is no RIF.  A refresh repeats everything the
table has for the neighbor, in the order of the addresses, and keeps only
the place it has reached.  Changes made while it runs are told in their
own turn and need no other care.

Options other than an alias are taken only from a RIP that carries some,
and only from the neighbor on the best route.  The specification accepts
the options of the primary route alone, and has a change in them told to
every neighbor, which the difference does (urf-knn.68.525).

`transport_changed` moves every route through a neighbor with its
transport time, and a route that this puts past our limits is
unreachable, as one heard past them is.  A NODES broadcast says an
INP3-only destination at `inp3_quality` (LinBPQ's inp3_tt2qual: 254 less a twentieth of the
time, and never more than 254 less the hops).

`docs/packetd/formal/netrom_routing.tla` models what two nodes tell each
other of a few destinations, by NODES and by RIFs, over a link that is
lost and made again and whose queue holds less than there is to tell.  The
link may have another user, and then giving up the interlink and having the
link start over are separate things, of which the model needs both.  With
two nodes it does not cover the sequence of resets by way of a third that
is described under "INP3" below.  It
checks that the route in use is one the neighbor's latest word supports,
that the record of what a neighbor was told is what it has heard or is
about to hear, and that in the end each node knows what the other has.

#### `netrom::inp3`

INP3 (DB7KG), NET/ROM routing by measured time.  The wire formats are
LinBPQ's (BPQINP3.c), which is what the network runs.

- **`Metric`**: what a RIP says of the way to its node, either
  `Reachable` with a `TargetTime` and `Hops`, or `Unreachable`.  A RIP
  carries the time in 10 ms, at most 60000 (600 s), which is the
  horizon, and the hops in one octet.  A route at the horizon or at 31
  hops is negative, the node unreachable; the parser decides which a
  RIP is, and only `inp3.rs` knows the two limits.  A `TargetTime` and
  a `Hops` are made only by `Metric::new`, so a reachable metric is
  always under both.  `plus` adds a transport time and `a_hop_further`
  a hop; either gives `Unreachable` when it reaches its limit.  An
  unreachable RIP is sent with 31 hops at the horizon.
- **`Rif` and `Rip`**: a RIF is an I-frame on the interlink whose
  first byte is 0xFF, then RIPs, whole; a RIP is the node's callsign,
  the hops, the target time, options and EOP (0x00).  An option's
  length byte counts itself and the type; the alias (0x00) and IPv4
  address with prefix length (0x01, an `ipnet::Ipv4Net`) are read,
  anything else is kept as received for propagation.  `Rif::filled` takes RIPs
  whole, in order, for one frame no longer than paclen.
- **`RttMessage`**: LinBPQ's 236-byte `_RTTMSG` text: `L3RTT:`, four
  stamps right-aligned in ten columns (sent, SRTT, last RTT, id, all
  in 10 ms), the alias, `LEVEL3_V2.1 `, nine bytes of software, and
  twenty of flags (`$N` INP capable, `$M` max RTT in 10 ms, `$H` max
  hops, `$I` IP).  It goes as a NET/ROM Information frame (opcode 0x05,
  circuit 0/0, TTL 2) to `L3RTT`, and the neighbor reflects it
  with the TTL down by one.  `inp3::fitted` takes blanks off the end of
  the text for a link that carries less (see "INP3", below).  The opcode 0x00 family is
  TheNet's, not this.
- **`Probe`**: one neighbor's measurement, sans-IO with an injected
  clock.  A message goes at once and then every interval; one
  unanswered within the timeout goes again up to the retries, then
  the neighbor is `Lost` and measuring starts over after the
  interval.  The first reflection establishes the interlink; each
  gives RTT (never 0), SRTT by LinBPQ's 80/20, and the transport
  time, half the SRTT and never 0.  LinBPQ divides the 80 and the 20
  parts by 100 separately, so there a steady round trip of under
  50 ms smooths down to 0, which in an RTT message means not measured,
  and starts again from the next round trip.
  packetd divides their sum, so a steady round trip stays where it is
  and a measured SRTT is never 0.  A change of more than 100 ms since
  routes were last told is `Measured::Changed`.  A round trip over
  `max_rtt` is not believed.  The neighbor's own message says its
  SRTT (kept when under the horizon), alias, software and flags.

#### `netrom::transport`

The circuit: a connection between two nodes' users, above the
network layer and below the session.  Sans-IO, in the same spirit as
`ax25::state`: `Circuit` is told the time and returns `Effects`
(frames for the network layer, at most one change per timer, and
indications), and the router owns the timers.  Two models, checked with
TLC, describe it.  [netrom_circuit.tla](/docs/packetd/formal/netrom_circuit.tla)
has one end of a circuit against a far end that may do anything, and checks
its safety.  [netrom_ends.tla](/docs/packetd/formal/netrom_ends.tla) has both
ends over a network that loses and reorders frames, and checks that both
close after a goodbye and that neither runs out its retries while the other
hears it (urf-knn.68.497).

- **Names.**  `CircuitId` is an index and an id; the id tells one use
  of an index from the next, and `Allocator` skips id zero, which on
  the wire means no circuit.  Every frame names the far end's pair;
  a connect request names the requester's, and the acknowledgment
  answers with the acceptor's in its sequence bytes.  A name is never
  given to a circuit while another holds it.  The
  allocator is only a cursor: the index goes round 0-255 and the id
  1-255 in step, which visits each of the lcm(256, 255) = 65280 names
  once before it repeats.  Whether a name is free is the table's to
  say, so `Circuits` alone opens a circuit: it walks the names from
  the cursor to the first that no circuit holds and makes the circuit
  under it through the map's `VacantEntry`, which cannot replace one.
  With every name held, `Circuits::connect` is `Err(Full)`, which the
  router answers `NotPlaced::Full` and the session interface
  `FAILURE_REASON_ENGINE_FULL`, and a connect request that is not a
  repeat of one we hold is answered with a connect acknowledgment
  with choke naming the requester's pair, as LinBPQ's `SendConNAK`
  (`L4Code.c:1934-1940`) and Linux's `nr_transmit_refusal`
  (`af_netrom.c:966-972`) answer one they have no room for.  Linux
  finds a free name the same way (`nr_find_next_circuit`,
  `af_netrom.c:211-230`), but looks for ever when none is; LinBPQ
  names a circuit by a free slot of its table (`L4Code.c:1642`).
- **States.**  AwaitingAck (our request is out), AwaitingAccept (the
  far end's request waits on the session's `accept` or `refuse`),
  Connected, AwaitingDisconnectAck, Closed.  The circuit is gone
  exactly when `Indication::Closed` has been given, with why:
  `Refused`, `Peer`, `Reset`, `Local`, `Timeout`, `Idle`, `CutOff`.  A
  retransmitted connect request gets its acknowledgment again.  A connect request that names
  a circuit we hold and is not a repeat comes from a node that has
  forgotten that circuit, most often because it restarted and numbers
  its circuits from the start again.  A request is a repeat if it has
  the user and the called address of the one the circuit was made for,
  and if the far end has not yet acknowledged anything on the circuit.
  Every information frame and every acknowledgment of information
  carries the far end's V(R), and a node sends neither until it has
  our connect acknowledgment, after which it has no reason to ask
  again.  Information of ours that is still unacknowledged does not
  count, since a service greets its caller at once and the connect
  acknowledgment before the greeting may be the frame that was lost.
  Any other request ends the old circuit as a reset would, so its
  session hears `Reset`, and is then offered as a new call
  (urf-knn.68.357).  A copy of the first request that a slower route
  delivers after that acknowledgment cannot be told from a new call,
  and is treated as one.  A connect acknowledgment
  naming no circuit here answers a call this end has given up, and the
  far end has a circuit for it.  It is answered with a disconnect
  request naming that circuit, which the acknowledgment has just told
  us, since every implementation takes one; a reset would leave the
  circuit up on Linux, which ignores resets unless told otherwise, and
  on JNOS2, which has none (urf-1nm.6.6).  The disconnect
  acknowledgment that comes back names no circuit either, and is not
  answered.  A connect acknowledgment that names a circuit here, but comes
  from another circuit than the one ours is connected to, is answered the
  same way.  It comes when the far end has taken a late copy of our request
  as a new call, which ended the circuit it had for us; its disconnect
  acknowledgment then ends ours (urf-knn.68.521).  Any other frame naming no
  circuit
  here, but a reset or a connect request, is answered with a
  reset naming its pair in the index and id bytes and, as LinBPQ has
  it, the sequence bytes; a reset from a circuit's far node naming
  its far pair either way closes it, `Local` if ours was asking to
  disconnect and otherwise `Peer`.  While our connect
  request is out the far end has named no pair, so a reset naming
  ours, which the request named, closes it, as Linux finds a reset by
  its own pair.  A disconnect request that names it closes it too: the
  far end answered our request and has hung up since, and its connect
  acknowledgment was lost.  A disconnect acknowledgment must name the
  far end's pair, which that lost frame carried, so the answer is a
  reset naming ours, by which the far end finds its circuit.  A disconnect acknowledgment, or a connect
  acknowledgment with choke, on a circuit already made ends it the
  same way, as Linux and LinBPQ have it.
- **Window.**  V(S), V(A), V(R) mod 256 under a `Window` of 1 to 127,
  the smaller of what was proposed and ours.  `send` queues the message
  whole, and a piece is cut from it only as the window and the far end's
  choke let the piece go; an acknowledgment or a withdrawn choke lets more
  go.  A piece is as long as the paclen that was in force when the message
  was written, or as what the way there carries now if that is less
  (`Circuit::fit`), with more-follows on every piece but the last, so an
  empty message is one frame with no octets.  A stream circuit has no
  messages: its octets wait in a `stream::Stream`, and the router has the
  circuit cut them (`Circuit::cut`) when the link beneath can send, as
  [stream-circuits.md](stream-circuits.md) describes.  While our request
  is out, `send` queues all of it, to go on the connect
  acknowledgment, and a goodbye with pieces queued waits for them as
  it does once connected.  The session reads the pieces
  of a packet as one (see "Session Boundary").  A frame ahead
  within the window is kept for resequencing and answered at once
  with a NAK, which asks for the oldest unacknowledged frame only.
  One NAK goes for each gap, as JNOS2's `naksent` has it
  (`nr4.c:400-451`): the next waits until a frame is delivered in
  order, so a go-back burst or a copy of a frame held draws no NAK of
  its own, and a lost NAK is left to the far end's T1.  A NAK for
  every frame that arrived ahead, as LinBPQ sends, costs about three
  frames for each one of W - 1; `netrom_circuit.tla`
  states it as `OneNakPerGap`.  A
  frame behind is an old duplicate, answered with an acknowledgment
  so a far end whose acknowledgment was lost moves on.  A frame's
  own data is taken before its acknowledgment, so what that makes us
  send acknowledges it in turn.
- **Acknowledgments.**  V(R) rides on every information frame; with
  none to send it waits T2 so several frames share one, unless the
  receive window is full.  An acknowledgment owed is always on T2 or
  already sent.
- **Choke.**  The far end's choke holds our sends until it withdraws
  it, or T1 expires and stops waiting on it.  Ours is set by `room`
  when the consumer cannot take more, goes out at once on an
  acknowledgment, rides on every frame, and is withdrawn the same
  way.  What the circuit delivered while the session had no room is
  kept for it (`served::Served`, shared with ROSE's calls); it was
  acknowledged when it arrived, so a circuit or call that closes
  meanwhile gives the session all of it at once, with `Closed` behind
  it, as an AX.25 link does and as Linux's ROSE receive queue stays
  readable after a clear.  Nothing waits for the
  session to read it: the circuit's place is free as soon as it has
  closed, and what is unread goes when the session does.
  What is kept is bounded too.  A far end has at most a window in
  flight when it hears our choke, but it may go on past it: every
  implementation stops waiting on a choke after a time, since its
  withdrawal may have been lost, and one that ignores it would
  otherwise fill memory at the speed of the channel.  So a circuit
  takes 127 frames, the widest window, while it is choked, and leaves
  the rest in its receive window, which is acknowledged as ever and,
  once full, takes no more; what is sent past that is answered with
  V(R) and our choke, and is the far end's to send again.  A ROSE call
  has nothing to fall back on, PLP never sending a packet twice, so one
  that has taken 127 DATA packets and resets since its session was found
  to have no room is cleared for network congestion (after mod-orphan's
  PRs 99 and 103).  A reset counts because the session is told of each
  one, and a reset clears the RNR condition and not what is kept, so the
  count goes on across it (`Call::hand_over`).  An interrupt does not
  count, since only one can wait (`rose::state`, below).
- **T1.**  From a Jacobson/Karels estimate of the round trip
  (`ax25::timer::JacobsonKarels`), never under `min_rto` (a measured
  round trip of nothing must not make T1 a millisecond).  Until a round
  trip is measured T1 is the one the far end's connect request gave, if
  it gave one, and never under `min_rto`, which is the T1 option and so
  may change while the circuit is up.  T1 is doubled on
  each expiry up to 2^4 and `max_rto` (600 s), and reset when a
  round trip is measured again (Karn).  Expiry sends everything unacknowledged again; a
  retransmitted frame's round trip is not measured (Karn).  After N2
  expiries the circuit closes with `Timeout`, with a disconnect
  request as courtesy when connected.  T1 runs exactly while
  something is unacknowledged, a request is out, or the far end's
  choke holds a piece back, so a choke whose withdrawal was lost is
  not waited on forever, as LinBPQ runs its session timer while
  choked with data queued.  A circuit can be asked to
  wait on a choke for a time of its own (`Params::busy`), as Linux and
  JNOS2 do: each choked acknowledgment starts that time over, unless
  the session has said goodbye and the far end was choking already, its
  running out clears the choke, and T1 then neither runs for a piece
  the choke holds nor clears it.  `netrom_circuit_busy.cfg` checks the
  circuit run so.
- **Idle.**  A circuit with an idle time (`Params::idle`) disconnects
  as a goodbye does when that long has gone by with no information
  sent or taken, and closes with `Idle`.  An acknowledgment is not
  traffic.
- **`Circuits`** finds a frame's circuit by our index and id, a
  connect request's by the origin node and the requester's pair,
  where it also decides whether the request is a repeat, and
  forgets a circuit that closed.  A datagram, the frame whose opcode is
  zero, never reaches it: the router takes one for this node to the
  NET/ROM endpoint that lists its family, or drops and counts it, and
  sends nothing in answer either way.  A frame drives the circuit it names
  only from the circuit's far node; from any other node
  it is answered with a reset, as a frame for a name we do not hold,
  and the circuit is as it was.  Each circuit keeps a `FarNode`: the
  node its frames go to, and the node its far end speaks from.  A
  circuit the far end asked for is spoken for by the node that asked,
  from the start; LinBPQ, Linux and packetd send every frame of such a
  circuit from the node the request came from.  A circuit we asked
  for is spoken for by the node dialled and by the node the far end
  first speaks from other than by the dialled node's connect
  acknowledgment.  That second node is LinBPQ's legitimate case: it
  acknowledges a circuit to one of its application callsigns from that
  callsign, its `SendConACK` swapping the request's addresses
  (`L4Code.c:1757-1787`), but sets the circuit's own callsign to its
  node's (`SETUPNEWCIRCUIT`, `L4Code.c:2029`) and sends every later
  frame from it (`L4Code.c:332`, `483`, `1547`, `2781`).  Nothing on
  the wire ties that node to the callsign dialled before it speaks, so
  until then the first node to name the circuit is taken for it;
  after, no third node is heard.  A reset or a repeated connect request finds a
  circuit only from a node it already knows.  The network header's
  origin is not authenticated, so this keeps a circuit from cross-talk
  and from frames other nodes send it in error, not from a forger.
  LinBPQ finds a circuit by its index and id alone
  (`L4Code.c:2231-2240`), and Linux's `nr_find_socket` likewise
  (`af_netrom.c:165-180`); checking the origin as well refuses
  nothing either sends on a circuit of its own.  A circuit speaks
  from one callsign of ours, its `local_node`: a circuit we open, from
  our node's callsign, which its connect request names; a circuit
  asked of us, from the callsign the request was dialled at, our
  node's or an application's, its acknowledgment or refusal and every
  frame after.  Linux does the same: a circuit it
  answers takes the callsign dialled as its own (`af_netrom.c:987`)
  and sends every frame from it (`nr_out.c:197`, which
  `nr_write_internal` sends its control frames by, `nr_subr.c:207`).
  LinBPQ acknowledges from the callsign dialled but sends later frames
  from its node's; it finds those frames by index and id alone, so
  either is taken, but it takes a reset on a circuit
  it dialled only from the node it dialled (`L4Code.c:2216-2218`), and
  a Linux end that also checks the origin of every frame, as
  linux-netdev/mod-orphan PR 14 makes `nr_find_socket` do, takes only
  the callsign dialled.  Answering from the callsign dialled is the
  one choice every end takes.  `Demuxed::On` carries the circuit's
  `local_node`, since a frame that closes a circuit removes it before
  the router frames the answer.  A new request comes back as
  `Demuxed::Asked`, not as an indication, with the node, user and
  window it asks for, or as `Demuxed::AskedAnew`, which has the end of
  the forgotten circuit too, when it takes the place of one; the
  router offers it to the listeners on the
  port it was heard on, and accepts or refuses it in the same step, so
  AwaitingAccept has no timer.
- **References.**  `docs/packetd/netrom1.pdf` defines the six frames and what
  each means, and no more; where it is silent the circuit follows a
  reference implementation, and the model's header names which, with
  file and line.  A connect acknowledgment forgets
  the connect request's retries, as Linux (`nr_in.c:87`) and LinBPQ
  (`L4Code.c:2294-2295`) do; JNOS2 counts connect tries apart
  (`nr4timer.c:137-153`).  A disconnect acknowledgment, or a connect
  acknowledgment with choke, on a circuit already made closes it, as
  Linux (`nr_in.c:119-121`, `167-170`) and LinBPQ
  (`L4Code.c:2268-2276`, `2365-2370`) do; JNOS2 ignores both
  (`nr4.c:254-319`).  The reset (opcode 7) is Xrouter's extension,
  not netrom1.pdf's, taken by LinBPQ (`L4Code.c:2200-2229`) and Linux
  (`nr_in.c:99-102`, `130-133`, `264-267`); closing on it while our
  connect request is out follows Linux only, since LinBPQ finds the
  circuit by the far end's pair, which it learns from the connect
  acknowledgment (`L4Code.c:2211-2212`, `2290-2291`); JNOS2 has no
  reset.  The goodbye drains before the disconnect request goes out,
  as LinBPQ's DISCPENDING does (`L4Code.c:1076-1079`, `2723-2728`);
  Linux (`af_netrom.c:538-546`) and JNOS2 (`nr4user.c:172-205`,
  `nr4.c:732-751`) send it at once and discard what was queued.  T1
  running while choked and clearing the choke is LinBPQ's
  (`L4Code.c:677-685`, `1273`); Linux clears the choke on T4
  (`nr_timer.c:167-176`), JNOS2 on tchoke (`nr4subr.c:250-252`), and
  XNet on BSYDelay (`docs/packetd/specs/xnet-manual-v138.pdf`, 4.3.14.3.1),
  each 180 s by default.  The N2 bound on NAK-driven resends in a
  row is packetd's own choice, against the class of
  linux-netdev/mod-orphan PR 8; Linux (`nr_in.c:186-188`,
  `214-216`), LinBPQ (`L4Code.c:2744-2763`) and JNOS2
  (`nr4.c:286-287`, `310-311`) answer every NAK.

#### `rose` — X.25 PLP over AX.25 (ROSE)

ROSE implements ITU-T X.25 Packet Layer Protocol adapted for amateur
radio.  Uses PID 0x01 (`X25Plp`) on AX.25 I-frames and UI frames.
Reference: Linux kernel `net/rose/`, ITU-T X.25 spec, and ROSE's
informal specification, T. Moulton W2VY, "The ROSE X.25 Packet
Switch", ARRL/CRRL Computer Networking Conference 1989
(`docs/packetd/specs/rose-cnc1989-w2vy.pdf`).  B. Pidoux F6BVP, "ROSE packet
layer: a descriptive specification" (`/home/cross/reference/rose-spec`,
<https://github.com/f6bvp/rose-spec>) describes what the RATS switch
and the kernel do on the air, checked against a day's capture, and
marks where the two differ.  FPAC, the ROSE node software that runs
over the kernel (`/home/cross/reference/fpac`), documents its own
protocols over ROSE calls in `doc/fpac-protocols.md`: the FPAC/1
announcement, the route exchange at `FPACRT` and the White Pages at
`WP`.

##### `rose::address`

- **`RoseAddress`** — 10-digit BCD address (5 bytes).  First 4 digits
  are the DNIC (Data Network Identification Code), remaining 6 are
  the node address.  Display as `"1234-567890"`.  `FromStr`
  parses decimal digit strings.

##### `rose::packet`

Every ROSE packet starts with a 3-byte header:

```
Byte 0: GFI (0x10) | LCI high nibble (bits 3-0)
Byte 1: LCI low byte
Byte 2: Packet type identifier
```

- **`Lci`** — 12-bit Logical Channel Identifier newtype (0–4095),
  `TryFrom<u16>`.  Identifies a virtual circuit between two
  neighboring nodes.
- **`Packet`** — `{ lci: Lci, body: PacketBody }`
- **`PacketBody`** enum:
  - `CallRequest { dest, src, facilities }` — establish virtual call;
    the address-lengths byte must be `0xAA`, two ten-digit
    addresses, and every BCD nibble a digit
  - `CallAccepted` — accept incoming call
  - `ClearRequest { cause, diagnostic }` — tear down virtual call;
    `cause` is a `Cause`, X.25's clearing causes (table 5-7)
  - `ClearConfirmation` — acknowledge clear
  - `ResetRequest { cause, diagnostic }` — reset virtual circuit;
    `cause` is a `ResetCause`, X.25's resetting causes (table 5-8),
    whose codes mean other things than the clearing causes' (0x05 is
    local procedure error here and network congestion in a clear)
  - `ResetConfirmation`
  - `RestartRequest { cause, diagnostic }` — on LCI 0, every call to
    the neighbor is cleared; `cause` is a `RestartCause`, X.25's
    restarting causes (table 5-9)
  - `RestartConfirmation`
  - `Data { ns, nr, q, more, data }` — user data with sequence numbers
  - `Rr { nr }` — receiver ready
  - `Rnr { nr }` — receiver not ready
  - `Rej { nr }` — send again from N(R)
  - `Diagnostic { code, explanation }` — on LCI 0, the explanation
    the first three octets of the packet it answers
  - `Interrupt { data }` — X.25's interrupt, its one to thirty-two
    octets of user data held by `InterruptData`, which cannot be made
    with fewer or more
  - `InterruptConfirmation`

ROSE uses modulo-8 sequencing (same as AX.25 mod-8).  N(S) and N(R)
are embedded in the packet type byte for Data frames, and N(R) is
embedded for RR/RNR/REJ.  What amateur ROSE does not do is refused
by name: a DATA packet asking for delivery confirmation (the D bit) is
`Error::DeliveryConfirmation`, one numbered modulo 128 is
`Error::Modulo128`, and the D bit on any other packet is
`Error::BadGfi`.  `Packet::parse` refuses a packet as `Refused`: the
error, and the first three octets of the packet, or as many as came,
which name its channel (`Refused::lci`) when there are two and which
are the explanation of a DIAGNOSTIC packet answering it.

##### `rose::facility`

The facilities block of a CALL REQUEST, as Linux writes and reads it
(`net/rose/rose_subr.c`), byte for byte.  `Facilities` is the two
parties and what else was said: `called` (the CCITT DEST NSAP,
0xC9) and `calling` (SRC NSAP, 0xCB), each a `Party` of X.121
address, AX.25 callsign in ASCII, and the digipeaters on its side;
`rand`, the national random number, which is the call's id; and
`failed`, where a node says
a call failed (FAIL_CALL and FAIL_ADD).  Digipeaters go in the
national family's DIGIS list, the calling side's marked with the H
bit, and again in the older one-per-side items (SRC_DIGI 0xEB for
the calling side, DEST_DIGI 0xE9 for the called), which count only
when no list was seen; Linux stores what it parses from the
receiver's side, so its `source` is the wire's called party and its
`dest` the calling one.  A NSAP item is one byte Linux writes and
never reads, the wrapper `47 00 11 0A`, the BCD address and the
callsign; its length must be 10 to 20.  The callsign is text with a
hyphen and the SSID always, `VK2DOT-0` for SSID 0 (specification 5.4.2).
`ax25_address_text` writes it, since `station::Id` displays SSID 0 as
nothing, and a callsign without its SSID is read as SSID 0.  Linux
writes `*` where a socket's callsign is null, so a `Party`'s callsign
may be absent, which is read from and written as `*`.  Items are X.25's four
classes by their top two bits, and unknown items and families are
stepped over as Linux steps over them.  `parse` returns what follows
the block, the call user data.  A call placed here writes the user
data it was dialed with after the block, the first time and at every
neighbor it is tried.  A call that arrives for this node rings the ROSE
endpoint at its called address and callsign that lists the first octet
of its user data, and failing that the endpoint that lists none; one
with more than sixteen octets of user data is cleared, local procedure
error, diagnostic 39.  A call whose called callsign is absent rings
only an endpoint that names the address alone, and one whose calling
callsign is absent rings as any other does and is reported without it.
Neither is put through on a user port, since the link to the user needs
an address at each end; with no endpoint to ring, such a call is
cleared as one that nobody listens for.  A call switched onward carries its user data
unchanged.

##### `rose::annex_c`

What a packet from a neighbor does to a logical channel, given the
state the channel is in: Tables C.3 and C.4 of X.25 (10/96), as
[rose-x25-interfaces.md](rose-x25-interfaces.md) sets them out for the
six states below.  `Received` is the kind of the packet, and `action`
gives what is done with it: the packet is taken, or discarded, or
discarded and answered by clearing the call or by resetting it with the
diagnostic the table names.

##### `rose::state`

One virtual call, `Call`, sans-IO in the shape of the NET/ROM
circuit: every input returns `Effects`, the packets for the
neighbor's link, the timers to set, and what to tell the session.
The machine is Linux's (`net/rose/rose_in.c`, `rose_out.c`,
`rose_timer.c`), the ARRL SDL, with its six states: Ready (0, the
call is over), Awaiting Call Accepted (1, our CALL REQUEST out on
T1), Awaiting Clear Confirmation (2, our CLEAR REQUEST out on T3),
Data Transfer (3), Awaiting Reset Confirmation (4, our RESET
REQUEST out on T2), and Deferred Call Acceptance (5, a call to us
the session has not yet taken).  `request` places a call;
`incoming` takes one at once with CALL ACCEPTED or holds it until
`accept` or `clear`; `send` queues data and sends while the window
(1 to 7, modulo 8) has room and the far end has not said RNR, which
holds until it says RR or REJ or the call is reset, whatever DATA it
sends meanwhile;
`room` says RNR or RR for the session; `on_packet` is the SDL; the
state's one timer (T1, T2, T3 or the 5 s acknowledgment hold-back)
and the optional idle timer are `timer_expired` and
`idle_expired`.  No resequencing: a frame out of turn is not taken,
and since PLP does not retransmit and an RR only acknowledges,
nothing but a reset would send the missing one again.  So a frame
out of turn, as X.25 has it for a P(S) that is not the one expected,
resets the call, and what came in sequence is acknowledged first, RR
or RNR, so that the far end does not send that again.  Linux resets the
call in the same case (`rose_in.c`, state 3; section 7.6 of the
descriptive specification); R10 and R12 of linux-ax25-errata.md say how
its reset differs from this one.  An N(R) that acknowledges nothing we
sent resets the call too.  A reset either way
zeroes the numbers and, as X.25 4.4.3 has it, discards what was sent
and not acknowledged, with the rest of a message partly sent, whether
or not the pieces sent were acknowledged (`Call::discard`); nothing is
sent again, and the session, told of the reset, knows that what was in
flight may be lost.  On a
call with the `resend_after_reset` option
(`Workarounds::RESEND_AFTER_RESET`, linux-ax25-errata.md R12) a reset sends
what was unacknowledged again from zero, as Linux's
`rose_requeue_frames` does, so that it may repeat a piece and never
loses one: what the far end took and had not yet acknowledged when the
reset came is unacknowledged here and goes again, and the far end, its
V(R) zeroed too, takes it a second time.  Even with the option, a
reset from the far end whose diagnostic refuses the packet itself, 39
for one too long, 38 too short or 33 of an unknown type, discards it,
since sending it again would draw the same reset for as long as the
call lasted (urf-ln5.24.21).  `rose_call.tla` checks both: by default
every reset discards what was out (`ResetDiscardsWhatWasOut`,
`rose_call.cfg`); with the option nothing is lost but what such a
refusal discards (`ResetLosesNothing`, `rose_call_resend.cfg`), and
the repeat is not checked.  The session is
told of every reset, whichever end began it, with the cause and
diagnostic of the RESET REQUEST: those the far end gave.  One of ours
for an error of the far end's goes with local procedure error and the
diagnostic table C.4 gives it, 1 for a P(S) out of sequence or beyond
the window, 2 for an N(R) that acknowledges nothing sent, 39 for a
DATA packet too long and 43 for an INTERRUPT CONFIRMATION that
confirms nothing, and the session is told remote procedure error with
the same diagnostic, as X.25 tells the distant DTE.  Before any reset
of ours goes, DATA that was taken and not yet acknowledged is
acknowledged, so that a far end that sends again what a reset left
unacknowledged, as Linux and the RATS switch do, sends again only the
packet that was refused.  That packet draws the same reset each time it
comes, and X.25 sets no limit on how often a call may be reset, so by
default this goes on for as long as the far end does.  `reset_limit` in
the `rose` block ends it: a call that has been reset that many times for
an error of the far end's, with no DATA packet taken since, is cleared
at the next error with local procedure error and that error's
diagnostic, and the session is told `Closed::Fault`.  Either end may
clear a call at any time (4.1.7).  The reset after a
reject for every resend goes as DTE originated, diagnostic 0.  Two
that cross are one reset: the far end's completes ours, and no
confirmation is sent (4.4.3.3).  Linux does send one (R16 of
linux-ax25-errata.md), and it arrives in Data Transfer, where the table
answers it with a reset.  On a call with the `confirms_collisions` option
(`Workarounds::CONFIRMS_COLLISIONS`), one RESET CONFIRMATION is discarded
after resets that crossed, provided nothing else has arrived first.
An INTERRUPT that arrives in Data Transfer is handed to the session
(`Indication::Interrupt`), and confirmed when the session has taken it
(`Call::confirm_interrupt`): at once when the session has room, and
otherwise once it has read what came before.  The flow control of data
does not hold back an interrupt, but in X.25 the next may not be sent
until the last is confirmed (4.3.7), so at most one waits for each call.
A second that arrives before the first is confirmed is an error of the
far end's and resets the call, local procedure error and diagnostic 44.
A reset, whichever end asks for it, removes the interrupts still in the
network (4.4.3), and one that is not yet confirmed is still there: it is
discarded and never confirmed (`Served::reset`).  The data kept for the
session was acknowledged when it arrived, so it is no longer in the
network, and the session reads it before it is told of the reset.  An
interrupt for a session that has let go is confirmed and discarded, so
that the far end does not wait on it while the goodbye does.  The
session's own interrupt (`interrupt`) goes as an INTERRUPT whether or
not the window is full or the far end busy, since X.25 keeps the
interrupt out of the flow control of data (4.3.7), and while one is
unconfirmed the session's next waits for the confirmation.  An
INTERRUPT CONFIRMATION that confirms nothing sent resets the call,
local procedure error and diagnostic 43 (table C.4, item e).  One that
confirms an interrupt is told to the call's user
(`Indication::InterruptConfirmed`); a session is told nothing of it.
What a packet does in the call's state is `annex_c::action`'s to say,
and the call does it (`Call::fits_state`).  A packet that the table
answers with a clear is discarded, and the CLEAR REQUEST goes with local
procedure error, the table's diagnostic and the facility that says the
call failed at this node.  The session is told at once that the call has
ended (`Closed::Fault`), remote procedure error with the same
diagnostic, and the call waits for the confirmation with nobody left to
tell.  A packet the table answers with a reset is one more error of the
far end's.  On a call that is over the channel is free, and a packet that
does not fit is answered with the clear alone.  `Call::free` makes a call
in that state for a packet that arrives on a free channel, and
`Call::refused` makes one in Awaiting Clear Confirmation, whose CLEAR
REQUEST says that the call failed at this node.  `Call::holds_its_channel`
says when a call has no more use for its channel.  `on_unreadable` takes a
packet that names the call's channel and cannot be read (`Unreadable`):
one of an unknown type and one with no type have rows of their own in the
table, and a DATA packet with the D bit is DATA to it, which in Data
Transfer resets the call with the cause incompatible destination and
diagnostic 40 (table C.4, item g).  An INTERRUPT with no user data or
with more than 32 octets is an INTERRUPT to the table, and in Data
Transfer resets the call as a packet too short, diagnostic 38, or too
long, 39.  A reset
either way discards the interrupt out and those waiting, and Awaiting
Reset Confirmation discards both packet types, as a DCE in X.25's
state d3 does.  X.25's annex D gives the interrupt no timer, and the
call runs none.  The session's interrupt is refused
(`InterruptRefused`), and nothing sent, outside Data Transfer, after the
session's goodbye, and on
a call with the `nointerrupts` option
(`Workarounds::NO_INTERRUPTS`, set by `Rose::params_through`); an INTERRUPT
that arrives on such a call is handed over and confirmed as on any
other.  One that is passing through a switched call is sent on whatever
the option (`Call::pass_interrupt`), and one that arrives while the call
awaits the confirmation of a reset waits for that.
REJ, which Linux does not send, is taken as RR plus a resend, and a
far end that rejects as many times in a row as the modulus has
numbers with nothing acknowledged since is not following the
sequence at all: the call is reset.  An acknowledgment
that arrives on DATA starts the count over as one on RR, RNR or REJ
does (`Call::acknowledge`).  T1,
T2 and a goodbye's 180 seconds running out clear the call, to end as
`Closed::Timeout`; T3
running out ends it as what it was cleared for; the far end's CLEAR
REQUEST is confirmed and ends it as `Refused` (in state 1) or `Peer`,
unless it crosses ours, when it ends the call with nothing sent (4.1.9);
its confirmation of ours, or its CLEAR REQUEST crossing ours, ends it as `Local`, or as
`Timeout` when ours went because one of those ran out, so that a user
whose call through the switch was never accepted is told it timed
out.  A call the idle timer clears ends as `Closed::Idle`.  Defaults are
Linux's: T1 200 s, T2 and T3
180 s, hold-back 5 s, window 7, no idle timeout, and a paclen of 253
bytes, which with the three of the packet header fills an information
field of 256.  What the session writes goes in one DATA packet when it is
no longer than paclen, and otherwise in several, all but the last with
the M bit set, as Linux cuts it when built with `M_BIT`.  A call's
paclen is the `rose` block's, or the client's when it asks for a shorter
one (`session::held_to_providers`).  A `rose` block whose paclen is as long
as the messages its calls carry sends each as one DATA packet with no M
bit, as Linux built without `M_BIT` sends every write.  A call with the
`message_per_packet` option
(`Workarounds::MESSAGE_PER_PACKET`, set by `Rose::params_through`) sends
each message as one DATA packet with no M bit whatever its paclen, if the
link carries one that long, and reports as its largest packet the most
one DATA packet carries on the link (`Rose::paclen_link_carries`), so a longer write is refused.  The
call keeps each message whole and cuts a packet from it when the packet
goes out (`Call::next_piece`), so a message written before the call is
accepted is cut for the neighbor that accepts it, with that neighbor's
options, whichever neighbor the call was first placed through.  The
call also keeps with each message the paclen that was in force when it was
written, so a new paclen applies only to what is written after the change.
What the link carries when a packet goes out can make the packet shorter
than that, and never longer.  A NET/ROM circuit keeps its messages by the
same rule, in the same type (`Waiting`).  On a stream circuit the
session's data is octets in a `stream::Stream`, and only qualified data is
messages.  Each message knows how many unsent octets were written before
it, and waits for them; the thread has the call cut the octets
(`Call::cut`) as [stream-circuits.md](stream-circuits.md) describes.
`Call::send_piece` takes data of which more follows,
and every packet cut from that has the M bit.  A DATA packet longer than the
link's N1 goes down it in AX.25 segments where the link segments
(`ax25::segment`), and is not sent on a link that does not.  What arrives
is held to the `rose` block's paclen, as X.25 holds a DATA
packet to its packet size (4.3.2): a longer one resets the call with
cause local procedure error and diagnostic 39 and is not delivered
(`Call::on_data`).  A paclen that the client asks for, when the call is
set up or later, does not move this limit.  It says how the client's own
data is cut, and the far end never learns of it.  So the call keeps the
two apart, as `Params::paclen` and `Params::client_paclen`, and a client
that shortened its paclen can lengthen it again, up to the `rose` block's.
On a call with
the `long_data_packets` option (`Workarounds::LONG_DATA_PACKETS`), a DATA
packet of any length is taken.  The pieces of one marked M are put back together, up to the
largest packet, 32,639 bytes.  Each half of a switched call is
held to the same limit, unless that half has
the `long_data_packets` option.

These five options work around the ROSE implementation at the far end
of a call, and an operator sets them on a neighbor or on a prefix of the
far end's address.  The prefixes are a table in the identity's
`rose.Node` (`rose::far_end::Table`), apart from the routes.
`Rose::params_through` finds a call's options when the call is placed,
taken or sent on to the next alternative.  It unites those of the
neighbor the call goes through, from the port's table, with those of
the longest prefix in the far-end table that matches the far end's
address (`far_end::Table::workarounds_for`): the called address of a
call this node places, and the calling address in the facilities of one
it takes.  Routes have no part in this, so a program that clears the
routes and adds its own leaves every address with the options the
operator gave it, whichever neighbor its calls then go through.  A call
keeps the options it was given, and a later change to a neighbor or to
the table applies to later calls.

The far-end table is the one part of the ROSE node's configuration that
changes without a restart.  Anything else in the node, its addresses or
its callsign, is what its calls were set up with, so `Stack::configure`
ends them and starts ROSE again.  A call takes its options from the
table once, when it is set up, and nothing that is running depends on
the table afterwards.  When the table is all that differs
(`RoseNode::differs_only_in_far_ends`), the stack hands the new one to
the running task (`Handle::far_ends_are`), and an operator who corrects
one prefix does not lose the calls that are up.

Each half of a switched call has its own options, found the same way
from the neighbor on that half and the address at its far end, as the
CALL REQUEST's address block gives them: the source address for the
caller's half and the destination address for the onward half.  The
onward half's are found again when the call goes to another neighbor
(`redirect_to_next`).

A DATA packet can be no longer than the link to the neighbor carries,
and its data three bytes less than that.  This binds every call, a
session's and each half of a switched one, whatever its paclen and its
options: a longer message goes in several packets, with the M bit on all
but the last (`Params::link_carries`), as X.25 has a network segment a
packet for an interface that takes only shorter ones (4.3.5).  The call
does the cutting, because the M bit belongs to the packet layer and an
AX.25 link that does not segment can only refuse what is too long for
it.

How long a frame may be depends on whose packet it is.  A call of this
station's own is held to the link's paclen
(`neighbor::Links::own_unit_carried`), as the rest of the station's own
traffic is.  Each half of a switched call is held to the link's N1
(`Links::unit_carried`), because its packets are passed on for others, and
cutting one that the link carries whole would only make more packets of it.
On a link that segments, its
XID exchange having agreed to it or its neighbor having the
`segment_unnegotiated` option, the most is what 128 segments of that
length carry (`ax25::segment::SegmentSession::largest_unit`), 32,636
bytes of data at 256; on one that does not, it is one frame, with 253 bytes
of data at 256 and 157 at 160.  The link says whether it segments, its N1 and its
paclen when it comes up.  Before then the figures are the port's for the
neighbor's mode and path, segmented only for a neighbor with
`segment_unnegotiated`.  NET/ROM's
circuits are held to the paclen in the same way, less NET/ROM's headers.
When a call is
accepted with a paclen longer than that, it reports that as its largest
packet, so a longer write is refused as too long, and that is its paclen
in force (`Params::paclen_in_force`); with a paclen no longer, it reports
the largest packet, and cuts what is longer at paclen.  A paclen set later goes no
higher than what the link carries.  A link may come to carry less while a
call is up, because its neighbor lost the `segment_unnegotiated` option,
so the call is told what the link carries before it takes a message
(`Rose::fit_to_link`), and before a packet from the neighbor that may let
what waits go (`Rose::fit_what_waits_to_link`).  A packet already cut and
sent once is sent again at its old length.

Only DATA can be cut.  Any other packet is one unit of the link, and the
length of a CALL REQUEST is not this node's to choose: X.25 lets it be 259
octets, and the digipeaters and the user data that the caller gave are all in
it.  Ours has 60 octets when both callsigns are of five characters with SSIDs
of one digit, and there are no digipeaters.  At most, with callsigns of six,
two-digit SSIDs, six digipeaters on each side and 16 octets of user data, it
has 184.  Since it cannot be cut, it is held to the link's N1 and not to the
paclen.  A frame of IEEE 802.15.4 carries 108, so a call
over one may fail with as few as two digipeaters.  One passed on for a
neighbor is as long as it came.  Nothing else this node sends is over 35
octets, the longest INTERRUPT, except DATA.

X.25 foresees this.  A call set-up packet that is not too long where it was
sent "still may not be compatible in size with all interfaces en route to the
remote DTE", for example because of the N1 of that DTE, and "in such cases,
the call is cleared" (5.2, NOTE).  Table C.3, list a, 35 gives the cause and the
diagnostic for an incoming call packet that would be too long when it is
constructed at the remote interface: incompatible destination (0x21) and 39.
Local procedure error (the same list, 8) is for a packet too long on the
interface it arrived on, where whoever sent it is at fault.  Here that is
nobody, whether a client placed the call or a neighbor did, so both are told
incompatible destination.

All packets go to a link through `Rose::apply_link`, and the check is there,
once for every type.  A packet for a call gets there only after the link has
been restarted, so the link is up and has reported what it carries, and a CALL
REQUEST that waited for the link is not refused for a figure that was only a
guess.  One that is too long is not
handed to the link, which could only drop it.  At the end of the same step the
call goes to the next alternative, whose link may carry more, as it does when
a link is lost.  When there is none, a client is told that this node cleared
the call and a neighbor is sent the CLEAR REQUEST, neither waiting for a timer
(`Rose::give_up_what_links_cannot_carry`).  The neighbor that was to be asked
hears nothing, having heard nothing of the call.  A call that is past CALL
ACCEPTED can have a packet too long only if the link has come to carry less
and DATA has to go again.  It is cleared at both ends with the same cause and
diagnostic, since the far end would never get what is missing.

The session's goodbye is `goodbye`, not `clear`, and it waits: the
CLEAR REQUEST goes when the far end has acknowledged everything the
session wrote, queued and sent alike, and has confirmed every interrupt
the session asked for, a reset awaiting confirmation
no different from Data Transfer, a call not yet accepted waiting
first for CALL ACCEPTED, and nothing the session writes after it is
taken, or the clear would wait for ever.  It carries the cause and
diagnostic the session gives, or DTE originated.  X.25 clears an
SVC abruptly and says undelivered data may go with it, which is what
the D bit is for and what Linux and FPAC do; the session interface
promises the other thing, that a goodbye follows what was written, as
it does on an AX.25 link (`disconnect_if_sent`) and a NET/ROM
circuit (`goodbye`), and a client cannot see which of
the three protocols is under its session.  The interface's promise
wins.  Every other reason to clear -- a refused call, an invalid
N(R), a timer, the idle timeout -- is `clear` and is abrupt, as X.25
has it.  A call refused while a goodbye waits tells the session it was
refused, and nothing it wrote was delivered.

The wait ends after 180 seconds in which the far end has acknowledged
nothing (`GOODBYE_WAIT`), and the call is then cleared with whatever is
left unacknowledged.  PLP does not retransmit data, and the ROSE
specification gives it no timer for data and an idle timer that is off
unless the operator sets one, so without this bound a call would stay up
for good when its last DATA packet was lost, when the far end never
confirmed an interrupt, as Linux does not (R5 of linux-ax25-errata.md), when the far end had lost
the call, when the far end stayed RNR, or when a switch on the way said
nothing.  The time is a constant and not a setting.  It starts with the
goodbye and starts again whenever the far end acknowledges something,
CALL ACCEPTED counting as the acknowledgment of the CALL REQUEST and
INTERRUPT CONFIRMATION as that of the INTERRUPT, so a
far end that is slow but takes what it is sent is given all the time it
needs.  Nothing else starts it again: not an RR or RNR that acknowledges
nothing, not a reset, not a second goodbye, and not a refusal that sends
the call to its next alternative.  The other bounds stand beside it, and
the first to run out ends the wait: T1 until the call is accepted, T2
while a reset is unconfirmed, the idle timer where there is one, and the
neighbor's restart.  The CLEAR REQUEST carries the goodbye's own cause
and diagnostic, but the session is told that the call timed out, since
some of what it wrote may not have been delivered.  A call that packetd
clears because it is stopping has the same goodbye and the same 180
seconds, and what its session is told is under Shutdown, below.  The first
goodbye said to a call is the one that counts, so a session that hangs up
with a cause and then goes, or whose call packetd then clears because it
is stopping, does not lose the cause.  The cost is that a
far end that is RNR for longer than 180 seconds loses what it had not
yet acknowledged (urf-ln5.19.34).

##### `rose::neighbor`

The link to one neighbor, `Neighbor`: nothing goes on it until it
is restarted, RESTART REQUEST on channel 0 answered by RESTART
CONFIRMATION or by the neighbor's own request, which is confirmed
(`rose_link.c`); packets for calls wait meanwhile and go when it
is; T0 (180 s) asks again while it is not; a lost link forgets what waited.  A packet
for a call that comes from the neighbor before then is discarded, and
the restart asked for if it has not been: the restart would end the call
at the neighbor, and a packet left from before it may name the channel
of a call that waits here (`Rose::discarded_before_restart`).  A link
that comes up asks only when no request is out and none has been
had.  The neighbor's RESTART REQUEST on an interface already
restarted clears every call on it, as X.25 and the descriptive
specification (section 3.2) have a restart do and as Linux does
(`rose_link_rx_restart`): the node ends its calls on that neighbor as a
link failure, the calls switched across it as a lost link ends them, and
ends those that waited for a confirmation (`Rose::apply_channel_zero`).  One that
answers or crosses ours comes before any call could be up.  The side
that asked is the DTE and takes new channels from the top of the
neighbor's range down (`new_lci`), the side that answered a DTE-originated
request is the DCE and takes them from the bottom, so the two do
not pick the same channel at once.  When the two requests cross, the
side whose address on the link sorts lower is the DTE, or this node is
if the neighbor has the `dce_when_restarts_cross` option
([rose-x25-interfaces.md](rose-x25-interfaces.md), "Calls").
`Neighbor` knows neither the addresses nor the option.  `Rose` works out
the role for a crossing each time a packet arrives on channel 0 and
passes it to `on_channel_zero` (`Rose::role_when_restarts_cross`), so an
option that is changed while the link is up counts from the next
crossing on, and does not change the roles of a link already restarted.

The crossing is settled when the neighbor's RESTART CONFIRMATION
arrives, and not when its request does.  A request that arrives while
ours is unanswered does not show that the neighbor has seen ours: it may
have been down when we asked, or its program may have stopped before it
answered.  Such a neighbor has asked and been answered, so it is the DTE.
This node therefore becomes the DCE on the neighbor's request, as it does
when it has not asked, and the link is restarted and carries calls.  T0
stops, since it only sends the request again on a link that is not
restarted, and a second RESTART REQUEST would clear the calls on this
one.  Our request is still unanswered, however long that lasts.  If the
confirmation arrives, each end has both asked and answered, and this node
takes the role for a crossing.  If it never does, this node stays the
DCE.  A RESTART REQUEST with a cause other than DTE originated makes this
node the DTE and counts as the answer to ours, so a confirmation after it
changes no role.

When the link starts over, nothing that ROSE wrote before goes on it, so
the restart packets may be among what was lost, and the calls may have
lost data.  ROSE is given a new end of the link, and
`Rose::link_started_over` takes it in place of the old one with a new
`Neighbor`, clears the calls on the neighbor, and asks for a restart.
X.25 requires the same of a link that recovers from a possible loss of
data (4.6.1 to 4.6.5).  A call that was not yet accepted goes to its next
alternative.  For a neighbor with the `calls_survive_link_reset` option
this happens only when the link was let go with DISC and asked for again
([rose-x25-interfaces.md](rose-x25-interfaces.md), "Restarts").

The range of channels belongs to the link with one neighbor, since a
channel number identifies a call on one link only (section 6.1 of the
descriptive specification).  It is 1 to 4095, all that the LCI field
allows, unless the neighbor's declaration gives a lower top as its
`max_calls`, beside its path and mode (packet-api.md, "Neighbors").  A
RATS switch needs one of 254 or less, because it accepts channels only up
to 254 (section 6.2).

The limit is kept with the port's other settings for the neighbor, and
`Neighbor` does not hold it.  `Rose` looks it up each time it chooses a
channel and passes it to `new_lci`, so a neighbor that is declared again
with another limit has it from the next call on, on a link that is
already up too, and the calls already up keep their channels.  The limit
bounds the channels this node chooses, for the calls it places and for
those it switches to the neighbor, and also those it accepts.  A channel
above it with no call on it is one that X.25 calls unassigned, and any
packet there is answered with a DIAGNOSTIC packet, diagnostic 36 (table
C.1, `Rose::diagnostic_for`).  Linux takes a call on any channel, whatever
its own limit is (`rose_new_lci`, `rose_route_frame`), so a Linux neighbor
needs no setting here.  One that is given a limit must be given at least
its own `rose_maximum_vcs`, 50 by default, because it may place its first
call on that channel.

##### `rose::far_end`

The workarounds a station has for the ROSE implementations at the far
ends of its calls, `Table`: each entry is an address prefix, as many of
an X.121 address's digits as it counts, from none to all ten, and the
workarounds for the addresses that begin with it.  A prefix has one
entry, and giving it again replaces its workarounds.  `workarounds_for`
gives an address the workarounds of the longest prefix that matches it
and no others, so an entry for a longer prefix stands in place of a
shorter one's and does not add to it.  A prefix of no digits matches
every address that no longer prefix does.

##### `rose::route`

The static routes, `Routes<N>`: an X.121 prefix, its mask in
digits, and the neighbors it is reached through in the order to
try them; `neighbors_for` gives the neighbors longest mask first
(`rose_route.c`, `rose_get_neigh`).

A call for another node is switched, as `rose_route.c` switches it
(`rose_route_frame`), but as two calls, the one this node answers from
the caller's neighbor and the one it places to the next
([rose-x25-interfaces.md](rose-x25-interfaces.md), A switched call).
Both are in `Rose::calls` with the calls that have a session, and the
user of each is the other (`User::Half`).  A CALL REQUEST whose called
address is not ours is checked against the calls placed for others for
one looping back (the same calling address, callsigns and call id, the
keys W2VY's ROSE switch checks, cleared not obtainable).  It is then held
unanswered, and a call is placed for it on a free channel of the first
neighbor the routes name for the address, other than the one it came
from, that can take it (`next_leg`: not marked out of order, a link up or
placed, and a free channel).  The CALL REQUEST sent there has the
addresses, the facilities and the user data as they came.  When the
placed call is accepted the held one is.  None can: not
obtainable when the routes name none, else the cause the last gave,
out of order for one marked or with no link to be had and network
congestion for no free channel, with the diagnostics in the table
below.  The
neighbors after it are the call's alternatives, as W2VY's switch
keeps them (`docs/packetd/specs/rose-cnc1989-w2vy.pdf`, Routing): a CLEAR
REQUEST from the neighbor the call was sent to, before CALL ACCEPTED,
for a network-level cause -- "No Path", which is not obtainable, the
cause a loop and a missing route are cleared with, or out of order
-- is confirmed there, and the call is sent to the next alternative
that can take it (`cause_to_pass_on`, `ask_next`).  Only when none is left does the
refusal cross to the caller, and then out of order, as W2VY has it ("If
it runs out of alternatives the call will be cleared with a cause of 'Out of
Order'"), with the facility that says where it failed kept; a call
this node placed ends the same way, its session told of the clear.
CALL ACCEPTED, or
any other clear, ends the trying, and so does a clear out on either
side: a refusal crossing the caller's own clear is not tried again.
A call this node places tries its alternatives the same way, with
the session told only how it ends (`redirect_to_next`, `Call::redirect`,
which asks again on the new channel with what the session wrote
still waiting).  A neighbor whose link goes, or which restarts its
interface, before it accepts a call has not established network-level
communications with this node, which W2VY's switch takes as the
neighbor out of order, and the call goes to the next alternative the
same way, switched or placed here, with nothing said to that neighbor
(`call_lost`); Linux clears it back as out of order
(`rose_link_failed`, `rose_del_route_by_neigh`,
`net/rose/rose_route.c`), leaving the trying to the switch before it.
Whether the neighbor is also marked out of order follows the link, as
below.  A neighbor is marked out of order, as W2VY's switch
marks one it cannot establish network-level communications with and
Linux starts a neighbor's `ftimer`, when a link to it cannot be placed
or comes to nothing, never coming up; a CLEAR REQUEST that says out
of order marks nothing, since W2VY marks a neighbor only when it
"can not establish network level communications" with it, and Linux
starts the timer only on a link failure, and a switch whose own
alternatives ran out says out of order of a call that never reached
it; routing passes over it, for a switched call as for one this
node places (Linux passes over a failed neighbor only for a call it
places, `rose_get_neigh`), until the `out_of_order` period has passed
or its link comes up.  It does not matter who asked for that link.  Two
stations have one AX.25 link between a pair of addresses, and NET/ROM may
have placed it, or the neighbor, or a client, while ROSE has no end of
it; that the neighbor answers is what the mark denies.  So the thread of
a link to a station the ROSE routes name says on ROSE's tap that the
link is up (`switch::FromLink::Up`), waiting for room if the tap is full.
The router is told the same of its own neighbors, and uses it for INP3
(see "INP3" below).  The word goes in the tap's order, behind the frames
that the old link carried and ahead of those of the new one.
The ROSE thread first reads what its own links have said, so that the end
of an attempt that failed before does not mark the neighbor again, and
then ends the mark (`Rose::neighbor_reached`, urf-knn.68.106).  The next call to the
neighbor joins the link that is up.  The link counts whichever of this
station's addresses it is at, since the neighbor is known by its own
address and the port; one at another address than the ROSE node's shows
that the neighbor can be reached, and the next call places ROSE's own.
A call this node places has a call id, the calls
placed so far (modulo 256) over a random byte, as W2VY's switch
numbers them (`docs/packetd/specs/rose-cnc1989-w2vy.pdf`), so that two calls
between the same two stations are not taken for one looping back.
The clear for a call this node cannot carry says why by its cause and
diagnostic.  Each pair is the one the descriptive specification, W2VY's
paper or X.25 gives for the case, and where Linux gives another,
linux-ax25-errata.md R13 says so:

| Situation | Cause, diagnostic | Source |
|---|---|---|
| no route to the called address | 0x0D not obtainable, 0 | specification 7.4 |
| nobody listening for the called address and callsign | 0x05 network congestion, 120 | specification 7.3 |
| no free logical channel toward the next switch | 0x05 network congestion, 71 | specification 7.4; X.25 annex E, 71 "No logical channel available" |
| the call has come back to a switch that relays it | 0x0D not obtainable, 120 | specification 7.5 |
| facilities longer than the rest of the packet | 0x13 local procedure error, 38 | X.25 table C.3, list a, 10 |
| a facility longer than what is left of the facilities | 0x13 local procedure error, 69 | the same list, 9 and 13 |
| facilities that cannot be decoded for another reason | 0x03 invalid facility request, 76 | specification 7.4 |
| a CALL REQUEST that ends inside its addresses | 0x13 local procedure error, 38 | X.25 table C.3, list a, 2 and 4 |
| a called address with a digit above nine, or not of ten digits | 0x13 local procedure error, 67 | the same list, 5 and 7 |
| a calling address with a digit above nine, or not of ten digits | 0x13 local procedure error, 68 | the same list, 5 and 6 |
| no address facilities in the CALL REQUEST | 0x03 invalid facility request, 76 | X.25 annex E, 76 "Facility not provided when expected" |
| the CALL REQUEST is longer than the link to the next switch carries | 0x21 incompatible destination, 39 | X.25 5.2 and table C.3, list a, 35 |
| every neighbor the routes name has its link down | 0x09 out of order, 0 | W2VY 1989, Routing: a switch out of alternatives clears with "a cause of 'Out of Order'" |
| the last neighbor there was to try refused the call, not obtainable or out of order | 0x09 out of order, the neighbor's diagnostic | the same sentence |
| the next switch cleared the call for any other cause, or after accepting it | as it came | specification 7.4 |

When neighbors could not take the call for different reasons, the clear
gives the last one's.  A client whose call no neighbor could be asked to
take is told no route for 0x0D and busy for 0x05.  For 0x09 it is told
that this node cleared the call, with that cause, because the port is up
and it is the neighbor that is out of order (`closed_for`).

Each half of a switched call runs its own call with its own neighbor, so
a packet that does not fit the state of its channel, or is wrong in
itself, is answered on that half as on any other call, and no packet is
forwarded.  What a half is told in the course of it is done to the other
half in the same step (`Rose::tell_partner`).

DATA that one half takes is sent by the other, with its Q bit, in
packets no longer than the other's neighbor and link take.  A packet that
is cut has the M bit on every piece but the last, which keeps the M bit
the packet came with, and two packets are never joined into one.  The
windows and the numbers are each half's own, so what a neighbor sends is
acknowledged by this node and not by the far end.  A half is told to say
RNR when the other holds a window's worth it has not sent, and RR when it
holds nothing (`Rose::tell_neighbors_of_room`).  A neighbor may have a
window on the way when it is told, so what is held stays within about two
windows.  One that goes on sending after RNR is cleared with network
congestion, as on any call, once 127 packets have been kept.  An
INTERRUPT is sent on outside the window, and the half it came in on
confirms it when the other half's neighbor has.

A reset of one half, whether its neighbor asked for it or this node made
it for a fault, resets the other (`Call::reset_with_partner`), with the
neighbor's cause and diagnostic for the first, and remote procedure error
and the diagnostic of the fault for the second (for a DATA packet with
the D bit, incompatible destination).  What either half held
and had not sent is discarded with what was not acknowledged.  Each half
then waits for its own neighbor's confirmation and for nothing else.
DATA that arrives on the half that has finished is kept by the other, and
goes when the other's reset is complete, so that nothing sent after a
reset is delivered before the reset is (X.25 4.5).  If a neighbor does
not confirm, T2 clears its half, as it clears any call.

A clear of one half ends the other.  The half the CLEAR REQUEST came in
on confirms it at once, and the other sends its own when its neighbor has
acknowledged what the half still holds, as a session's goodbye does and
within the same 180 seconds (`Call::goodbye_with`).  It has the cause and
the diagnostic of the one that came and the facility that says where the
call failed; no other facility of a CLEAR REQUEST or of a CALL ACCEPTED
is passed on.  A half that ends for a fault clears the other at once with
remote procedure error and the diagnostic of the fault, and one that ends
because a timer ran out does so with diagnostic 48, "Time expired"
(X.25 annex E).  For a half that is lost with its link, or whose neighbor
restarted, the other is cleared as out of order, saying that the call
failed here, but for a call not yet accepted with an alternative left.
Two halves of one call may be over at different times, and each is an
ordinary call in Awaiting Clear Confirmation, with nobody for its user,
until its own clear is confirmed or T3 runs out.  Neither waits for the
other.

A
call does with a CALL REQUEST on its channel what its state has it
do (`rose::annex_c`).  One awaiting CALL ACCEPTED has collided with the
neighbor's call.  The two ends take channels from opposite ends of the
range, so this is rare.  It happens when every channel between them is in
use, when each has a call that waited for the restart and so took the top
channel before the roles were settled, or when a Linux neighbor is the
DCE as this node is after a crossing.  The role on the link decides it
(`Rose::on_call_collision`), and since the roles of two packetd stations
differ, the two decide alike and both calls are placed.  If this node is
the DTE, its call keeps the channel and the neighbor's CALL REQUEST is
dropped.  If it is the DCE, its call is placed again on another channel
to the same neighbor, or failing that to the next alternative, and the
neighbor's is taken.  With neither to go to, its session is told that the
network is congested, or, for the placed half of a switched call, the
caller is cleared so.  A call that has looped and comes back on the
channel it was placed on is such a collision; if it is taken, it is then
refused as a loop.
A channel this node has sent a CLEAR REQUEST on is not free until the
neighbor confirms it or T3 runs out, since the
confirmation would end whatever call was placed on the channel in the
meantime.  A channel with a clear out and nobody left to tell has a
call in Awaiting Clear Confirmation whose user is nobody
(`User::Nobody`): a call this node refused, a channel it cleared for a
packet that did not belong there, a half of a switched call that was
cleared because the other ended, and a call whose session was told at
once that it ended for a fault.  That call is in `Rose::calls` with the
rest, and does with each packet what `rose::annex_c` says for its state,
so while the clear is out everything but a CLEAR CONFIRMATION and a CLEAR
REQUEST is discarded.  No channel has two clears out at once.

A CLEAR REQUEST that crosses this node's own ends the call, and no
confirmation is sent.  The channel is free, and a CLEAR CONFIRMATION
that arrives there is answered with a clear, diagnostic 20.  A Linux
neighbor confirms the clear it was sent even so (R15 of
linux-ax25-errata.md), so with the `confirms_collisions` option the
channel is not yet given to a call this node places.  One CLEAR
CONFIRMATION is discarded there, and T3 goes on running from when the
clear was sent.  A CALL REQUEST from the neighbor is taken there,
because a link delivers in order and a neighbor that calls on the
channel has done with the clear. Any other packet finds the channel
free.

A neighbor may never confirm a clear: Linux drops one for a call it no
longer has (`rose_unknown_lci`).  Every CLEAR REQUEST this node has out
is therefore timed by T3, with the `rose` block's `t3`.  When T3 runs out the channel is free, and the
CLEAR REQUEST is not sent again: the descriptive specification has T3
free the call (section 8), and Linux sends no second CLEAR REQUEST for
its own calls (section 7.8).  T3 starts when the clear is sent, and a CLEAR REQUEST from the neighbor that crosses this
node's does not start it again.  A confirmation, a call the neighbor
places after the clears crossed, and the loss or restart of the link each
stop it.

A confirmation may still come after T3 has run out.  On a free channel it
is answered like any packet for a call this node does not have (below).
If a call has been placed on that channel since, it is cleared for the
confirmation with diagnostic 22 (`rose::annex_c`).

A call that
rings an endpoint nobody listens on yet is not answered.  It stays in
Deferred Call Acceptance with nobody for its user and no timer until the
neighbor clears it, a packet that does not fit that state clears it, or
packetd stops and clears it with the rest.

Each half of a switched call, joined to the other or with its clear out, carries a record of the
call (`Switched`): the call's number in the order calls were switched,
which side the half is, the station at that end, and when the call was
switched.  The record goes with the half to the next alternative, and
stays with it until its clear is confirmed.  `Rose::switched_calls` puts the halves of one number
together, so a call one of whose halves is gone is reported with the
other alone.  A call that was refused without being switched has no
record.

A packet the codec refuses is answered as tables C.1 to C.4 say.  One
too short to name a channel, one whose general format identifier is
invalid, and one on channel zero of an unknown type or none are
answered with a DIAGNOSTIC packet on channel zero, diagnostic 38, 40 or
33, its explanation the first three octets received.  A packet that
belongs to a call is answered so on channel zero too, with diagnostic 36.
One of an unknown type, or with no type, that names a channel is given to
the call there (`Call::on_unreadable`), and clears a free channel with
diagnostic 33 or 38.  A DATA packet with the D bit, and an INTERRUPT with
too little or too much user data, is cleared on a free channel as any
other of its type is.  A CALL REQUEST the codec refuses is a call that
this node refuses, with the diagnostic in the table above, and on the
channel of a call it is answered as any CALL REQUEST is there, except
that it clears a call awaiting CALL ACCEPTED.  A DIAGNOSTIC packet from a neighbor is
logged with its code and explanation, and not answered.  A neighbor with
the `nodiagnostics` option is sent none (`Rose::send_diagnostic`).

A packet on a channel with no call means the
neighbor holds a call this node does not.  It is answered as X.25
answers a packet on a channel in the ready state (table C.3, state
p1): a CLEAR REQUEST is confirmed, and anything else but a CALL
REQUEST, a CLEAR CONFIRMATION included, is answered with CLEAR
REQUEST, local procedure error, diagnostic 20, or 41 for a restart
packet, and the channel has a call in Awaiting Clear Confirmation until
the neighbor confirms it or T3 runs out.  On a link not yet
restarted the answer is the RESTART REQUEST, which clears every such
call at once.  A Linux neighbor that does not route, before
mod-orphan's 7d6fb7e, answers any packet on a channel it does not know
with a CLEAR REQUEST, a confirmation included.  A clear of this node's
ends the exchange with such a neighbor, because the CLEAR REQUEST that
answers it crosses it and is not confirmed.  A confirmation would not end
it, so on a free channel two CLEAR
REQUESTs in a row are confirmed, and the ones after them are dropped
until another packet comes on the channel or a call is placed on it
(`Rose::repeats_a_clear`).  A neighbor that keeps to X.25 is
always answered, because it sends the CLEAR REQUEST of a call once and,
if the confirmation is late, once more (annex D, R23).

A half of a switched call has T1, T2 and T3 as any call has, and no idle
timer, since the ends of the call decide how long it lives.  With no
packet of its own unanswered it has no timer, as Linux has none.

A far end's clear reaches the session with its cause and diagnostic,
unless it is DTE originated with diagnostic 0, which is the far end
hanging up.

A switched call is modeled in two modules, checked with TLC.
`docs/packetd/formal/rose_transit.tla` has how the two calls are set up,
routed, cleared and lost, with neighbors that may send anything on any
channel, links that go down and come back, and neighbors that restart.
`rose_transit_data.tla` has what passes between the two calls once both
are up, with ends that keep to X.25.  They are apart because neither
needs the state of the other, and one model of both would have to
explore the product.

The first is checked with two neighbors of two channels each
(`rose_transit.cfg`) and with three of one each, so that a call has an
alternative (`rose_transit_alternatives.cfg`).  Two halves name each
other, are with different neighbors, and are either both joined or both
alone; a call not yet accepted has alternatives that name neither end; no
channel has two clears out, and a CLEAR CONFIRMATION is sent only for a
CLEAR REQUEST; the two are accepted in one step; a fault on one clears
both; a collision keeps this node's call or moves it, or clears its
caller; and every call placed is answered in the end and every clear
ends, because T1 and T3 run.  Four properties are shown to be able to
fail.  A network-level refusal reaches the caller only when no
alternative could take the call, and TLC finds one that does with the
retry taken out (`rose_transit_unretried.cfg`).  The same holds for a
loss before CALL ACCEPTED, and for a CALL REQUEST that its link cannot
carry (`rose_transit_lost_unretried.cfg`).  A call is
placed once, which fails when a loop is not refused
(`rose_transit_loop_unrefused.cfg`).  No half is left joined to one that
is over, which fails when the partner is not told
(`rose_transit_partner_untold.cfg`).

The second has one end that sends messages and an interrupt and may
clear, one that takes them, and resets from either
(`rose_transit_data.cfg`, and `rose_transit_data_held.cfg` for more
messages and no reset).  Messages arrive in order and once, and none is
missing but those a reset excuses; nothing sent after a half's reset is
complete is delivered before its partner's is; a half holds at most two
windows; an interrupt is confirmed to its sender only after the far end
has confirmed it; and a clear comes after what was sent before it.  TLC
finds the second of these violated when a reset leaves what was held
unsent (`rose_transit_data_unsent_kept.cfg`), the third when a half
never says RNR (`rose_transit_data_no_rnr.cfg`), and the fourth when this
node confirms the interrupt itself
(`rose_transit_data_confirmed_here.cfg`).

The virtual call is modeled in `docs/packetd/formal/rose_call.tla`, checked
with TLC: the window holds; a piece waits only when the window is
full or the far end is busy; the state's timer runs exactly in the
states that have one, and the hold-back exactly while an
acknowledgment is owed, and the idle timer exactly in Data Transfer
when one is set; data goes only in Data Transfer, and interrupts are
unconfirmed only there; a closed call has nothing queued, and no timer
but T3 after two clears crossed; one confirmation is discarded after a
crossing when the far end confirms collisions
(`rose_call_resend.cfg`) and none otherwise (`rose_call.cfg`), a CLEAR
CONFIRMATION only on a free channel and a RESET CONFIRMATION only in Data Transfer; a call has a user until the user is
told that it is over, which is before the CLEAR CONFIRMATION when the
clear was for a fault of the far end's; everything the session wrote is
acknowledged, out, queued or discarded by a reset; by default a reset
discards what was out (`rose_call.cfg`), so that TLC finds one that
loses data (`rose_call_unrequeued.cfg`), and with `resend_after_reset`
a reset loses nothing but what a far end's refusal of the packet
discards (`rose_call_resend.cfg`); a frame out
of turn is acknowledged up to the last in turn and resets the call; and a
goodbye waits only while a call is placed or up, taking nothing further from
the session, so what it waits on only shrinks, and its timer runs exactly
while it waits, so that a far end that acknowledges nothing cannot keep the
call up.  The model has no clock: that the timer runs for 180 seconds, and
what starts it again, is shown by the tests of `rose::state` and
`packetd`.

### Daemon Crate Design

#### `config`

KDL configuration file parsed into typed structs via `kdl` crate.
Digipeat aliases are parsed and validated as `Vec<station::Id>` at
config load time (parse, don't validate).

A port is numbered by its place in the file: the first `port` block is
port 1 and the next is port 2, to at most 65534.  The number is the
`port::Num` the switch routes by.
`packet.v1` names a port by its name alone (TY8), and the server turns
the name into the `port::Num` at the boundary; a name no port has is
refused as an invalid argument that says which name it was.

Ports are protocol-agnostic — they have both AX.25 and ARNGLL
identities.  Any protocol can arrive on any port; the frame classifier
determines what was received.

```kdl
node {
    max_links 1024          // optional: the AX.25 links held at once
    n2_restarts_on_progress #true   // optional: count retries from the last progress
    missing_frame_limit 20  // optional: polls answered with one frame missing, no limit when unset
    disconnect_within "30s" // optional: how long circuits and links have to disconnect as it stops
    remember_link "1h"      // optional: how long the switch remembers how a station's link opened
}

control {
    address unix "/run/packetd-control/control.sock"   // where the station is configured
}

clients {
    address unix "/run/packetd/client.sock"   // where clients reach this node
}

modem "tw" {
    address unix "/run/timberwolf/modem.sock"   // a timberwolf, on the sound cards
}

modem "udp" {
    address url "http://192.0.2.7:50061"   // an ipmodemd on another host
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"          // what the port sends; it hears every framing its modem does
    // AX.25 parameters (used when AX.25 frames are received)
    t1 "3s"
    t2 "1s"
    t3 "30s"
    n2 10
    max_frame_size 256      // N1, the longest information field; 256 or less when unset
    paclen 64 236           // what our own traffic is cut to, at least and at most; or one size
    window_size 7
    digipeat "on"           // every frame; "ui_only" as LinBPQ's DIGIFLAG -1, or "off"
    digipeat_trace "WIDE" hops=2   // n-N aliases repeated with our call inserted
    digipeat_flood "TEMP" hops=2   // n-N aliases repeated without it
    digipeat_preempt "mark"        // optional: APRS 1.2 preemption, "mark" or "drop"
    dama_slave {            // optional: a DAMA master coordinates this channel
        master_silence "3m" // how long the master may say nothing; "3m" when unset
    }
    compression #false      // offer LinBPQ's compression when negotiating
    options {               // optional: departures from AX.25 for every station on the port
        long_info_fields    // take information fields of up to 260 octets
    }
    arngll {
        ack_timeout "3s"     // how long to wait for a MAC-level acknowledgment
        retries 3            // sends again while none comes
        beacon_interval 600  // seconds between beacons; none when unset
        protocol 1           // the network protocol the beacons say
        network_name "9AM-TALK"
        netid 4919           // the network the port is on; 0 when unset
        max_frame_size 400   // the longest payload of an ARNGLL frame; the port's when unset
        security {           // when the port's frames are secured
            mic 8            // octets of MIC: 4, 8, 12 or 16
            counter_file "/var/lib/packetd/vhf.counter"   // begun by hand with 0
            key peer="VK2DOT" "000102030405060708090a0b0c0d0e0f"
            key index=1 "ffeeddccbbaa99887766554433221100"
            send_index 1     // seals what no pair key covers
        }
    }
}

port "uhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
    switch "lan"            // optional: frames pass between the ports that name one switch
}

port "axip" {
    modem "udp"
    channel "vk2rza"
    switch "lan"
    rate 64000              // bits per second: a wire has no modulation
    frame_lifetime "2s"     // how long a copy may live on the Internet path
    netrom {
        broadcast_interval "5m"   // between NODES broadcasts here; the node's when unset
    }
    flexnet {
        find_neighbors #true      // announce the node to FLXNET here and find neighbors
    }
}

switch "lan" {              // optional: a switch has no spanning tree without it
    spanning_tree #true     // default #false
    priority 128            // 0 to 255: the switch with the least is the root
}

netrom {
    quality 200
    broadcast_interval 3600
    ttl 7
    min_quality 10
    max_destinations 200
    obsolescence_init 6
    window_size 4
}

flexnet {                   // optional: packetd does no FlexNet without it
    version "v20"           // what FlexNet neighbors speak, as in peers; unset, they open as any station does
}

```

The file names no callsign, alias, HAM-64 or X.121 address and no route:
those are the station's identity and static routes, which stationd sets
with `Configure` and the `Route*` RPCs of `packet.v1.Control`
([packet-api.md](packet-api.md), "Identity" and "Routes").  On a station
without stationd, `packetctl` applies them from a file of its own.  A
port answers as the address the identity gives it, or the NET/ROM
node's, that of the ROSE node's links, or the lowest of the FlexNet
node's; its digipeat aliases are the identity's for it; and its ARNGLL
frames, acknowledgments and beacons are from the identity's ARNGLL
address.  Every port also answers at the address of the NET/ROM node, at
that of the ROSE node's links and at the FlexNet node's lowest, whatever
its own is, but it repeats frames only as its own address and its
aliases.  A port with no address repeats nothing and sends no beacon.

The NET/ROM, ROSE and FlexNet nodes may have one address or different
ones, and they share their addresses with AX.25 endpoints: a link to one
carries text as well, and a text call there rings the endpoint that is
bound to it.

Port numbers and modulation/framing are validated as the config is
parsed.

Ports whose blocks name the same `switch` are joined, and a frame heard
on one, ARNGLL or AX.25, is sent on to the others by the rules in
[packet-switch.md](packet-switch.md).  A port that names none is on a
switch of its own.  The summary that
`--check` prints lists each named switch with its ports.  A `switch` block beside
the port blocks turns the spanning tree of that switch on and sets its
priority.  packetd refuses a block for a switch that no port names, and a
second block for one switch.  A port's `bind` names the stations that are
always at that port, and packetd refuses a file that binds one station on
two ports of a switch.  The summary gives the priority of a switch
whose tree is on.

A port's `window_size` is 1 to 7, and 7 when it is unset.  It is the window
of a link that exchanges no XID.  A link that an XID settles at modulo 8 has
a window of at most 4 whatever the port says ("XID Parameter Negotiation").
At modulo 128 the port's figure stands, unless the peer names a smaller one.

A port has two sizes.  `max_frame_size` is N1: the longest information field
that the port sends at all, and what it tells a peer that it receives.
`paclen` is what the station cuts its own traffic to on the port.  That is
the text of its sessions, the frames of its NET/ROM circuits, its NODES and
RIF broadcasts, the datagrams it originates and the packets of its ROSE
calls.  It does not bound a frame that is passed on for another station, or
anything that the port receives.  It is written as two sizes, a floor and a
ceiling, or as one that is both.  The ceiling is what "paclen" means in this
document wherever the floor is not mentioned.  The size of a stream's frames
may move between the two, and nothing else uses the floor
([stream-circuits.md](stream-circuits.md) says how).  `paclen` and
`max_frame_size` are apart because the station chooses the length of its own
frames and not that of the others.  On an FX.25 port, for example, the
station's own frames should be short enough for one block and so have their
error correction.  A NET/ROM frame of 256 octets that has to go out there
for another node is better sent as plain HDLC than dropped, and a neighbor
that cannot reassemble segments can take it in no other way.

A session that asks for a paclen of its own, with the node's `PACLEN`
command or a client's option, can only shorten its frames.  It has the
smaller of what it asked for and the link's paclen, because the operator
chose the port's for the channel.  NET/ROM holds a circuit's to the node's
own, and ROSE holds a call's to the `rose` block's, by the same function
(`session::held_to_providers`).  A ROSE call sends a DATA packet longer than
that only with the `message_per_packet` option, which the operator gives for
Linux programs that read each packet as a message
([errata R3](../../design/linux-ax25-errata.md)).  On none of
the three does the paclen asked for limit what the circuit receives.

A packet that a client writes to be sent whole, under a PID of its
own or without a connection, is held to N1 as well, since paclen says where to
cut and such a packet cannot be cut.  A client that can choose how long its
unconnected packets are, because it packs a list into them or fragments a
datagram, needs the paclen to choose by, so the description of a port gives
the `paclen` beside the largest frame.  Both are figures for a frame with no
digipeaters, because the port does not know the path that a client will
choose.  A client that sends an unconnected packet through digipeaters
subtracts seven octets from the `paclen` for each one, with `Path::info_left`
in `urf::ax25::wire`.  A link's paclen already counts the digipeaters of the
link (`Mac::paclen_in`).  On a link that segments, a packet longer than the
paclen goes in segments of the paclen.  That is so of a packet passed on as
well, because the link thread is not told whose packet it is and the far end
puts the segments together in any case.

A port names one framing.  Its modem may hear several, and an FX.25
channel hears plain HDLC too, but the one the port names is what it sends
unless a frame has a mode of its own, so that one bounds both sizes.
`max_frame_size` is bounded only by a framing that cannot send a longer
frame: at 1006 octets for `IL2P` and `IL2PC`, and at 108 for `IEEE802154`.
`FX25` does not bound it, because a frame that fits no FX.25 block goes out
as plain HDLC, and neither do `HDLC` and a wire.  `paclen` is bounded by
`max_frame_size` and by the longest information field that the framing is
sure to carry, whatever its bits are, in a frame with no digipeaters.  For
`FX25` that is 178 octets, and for the others it is the figure that bounds
`max_frame_size`.  `--check` and the start both refuse a size over its bound,
and a `paclen` whose floor is above its ceiling.
When it is unset, `max_frame_size` is 256 or its bound, whichever is
smaller, and `paclen` is 64 to the most that it may be, or that size alone
if it is less than 64.  So an FX.25 port that sets neither has an N1 of 256
and a paclen of 64 to 178.

A port's largest ARNGLL packet is the longest payload of an ARNGLL frame.
An ARNGLL frame goes in plain HDLC on every port, so the port's framing
does not bound it, and `max_frame_size` in the port's `arngll` block sets
it.  Without that key it is the port's own `max_frame_size` as written, or
256 when that is unset too.  An IEEE 802.15.4 port that sets neither has an
N1 of 108 and a largest ARNGLL packet of 256.  An IL2P port at 9600 bit/s
whose `arngll` block says 1280 takes a whole IPv6 packet of 1280 octets,
which no AX.25 frame there could carry.

The key may be no more than the port can send in one HDLC frame, and a
larger value is refused.  On a radio that comes from timberwolf.  A
transmission there lasts at most 4.5 s (`LONGEST_BURST` in
`urf_protocol::framing`), which is 675 octets at 1200 bit/s and 5400 at
9600, and its HDLC encoder holds 8192 octets (`HDLC_ENCODED`).  Two flags,
the FCS and the longest ARNGLL header, which is 28 octets, leave 643 octets
for `AFSK1200` and 5368 for `G3RUH9600`.  The bit rate of `QPSK` and
`OQPSK` is set in the modem, so only the encoder bounds them, at 8160.  On
a wire the longest frame that packetd takes from a modem is 65,535 octets,
which leaves 65,507.  The security fields of a secured port lower each of
these figures.  They are what could go at best.  The bits that HDLC stuffs,
TXDELAY and TXTAIL take airtime too, so timberwolf may refuse a frame
somewhat shorter than the key allows.  Its receiver holds 4096 octets of a
frame, so another timberwolf does not hear a longer one.  A modem may also
have a limit that packetd does not know, such as the `mtu` of ipmodemd.  A
port whose modem is not a radio should give a `rate`, because a
`modulation` holds the key to what a radio can send.

`--check` prints the `max_frame_size` in force on the port's line, and the
`paclen` after it, as `paclen 160` or `paclen 64 to 236`, unless that is 64
to the `max_frame_size`, which is what most ports have.  NET/ROM's longest
frame is 256 octets, so a port that does NET/ROM and has a smaller paclen
has a line of its own.  It gives the most data that a circuit of this
station sends in a frame there on a link that does not segment.  If
`max_frame_size` is under 256 too, the line also says that a longer frame
passed on for another node is dropped.

`Framing::largest_sure_info` and `Framing::largest_info` in
`urf::packet::link` compute the two bounds, what the framing is sure to carry
and the most that it can send.  Each
takes the two addresses, the control field and the PID from the longest
frame of its kind, which `urf_protocol::framing` has once
for packetd and for timberwolf's encoders:
[fx25-framing.md](/docs/timberwolf/design/fx25-framing.md) derives it for
FX.25, [il2p-wire.md](/docs/timberwolf/design/il2p-wire.md) for IL2P, and
for IEEE 802.15.4 it is the 127 octets its length octet may count, less the
FCS.  The control field is taken as modulo 128's two octets, because any
port may have a link at modulo 128: a station's version is set in `peers`
or, for a FlexNet neighbor, in the `flexnet` block, or found when it is
called, and not by the port.  At modulo 8 one octet more would fit.

A link or an unconnected packet may be in another mode than its port's, and
each digipeater in a link's path takes seven octets more.  IL2P and IEEE
802.15.4 have no way to send a longer frame.  A link in one of those
framings therefore starts from the smaller of the port's `max_frame_size`
and what the framing carries with the link's digipeaters
(`Mac::params_in`), and a client's unconnected packet that names such a
mode is held to it as to an announced MTU.  A link in FX.25 keeps the port's
size, whatever the port's framing.  A link's paclen is the smallest of the
port's `paclen`, what the link's framing is sure to carry with its
digipeaters (`Mac::paclen_in`), and the link's N1, which the peer may have
lowered.  The floor is held to the same size.  With a `paclen` of 178, a
link in FX.25 has 171 through one digipeater, and with 160 it has 160
through two and 157 through three.  The link thread, NET/ROM and ROSE all
use this figure.  The AX.25 state machine knows only N1, which is what it
may send; the paclen is for whoever decides what to write.

Some frames can still be longer than IL2P or IEEE 802.15.4 carries: one
repeated for another station, an unconnected packet with digipeaters in its
path, and one that a neighbor's own mode puts in such a framing without the
client naming it.  timberwolf refuses such a frame and nothing goes on the
air.  packetd logs a warning for each, with the channel, the length and the
most the framing carries, and counts it as dropped for
`transmit_rejected`.

A port's frames go over a medium (`config::Medium`): a radio, which
names the modulation and framing it transmits with unless a frame has
a mode of its own ("Packet API Policy", LM1; it hears every way its
modem does), or a wire such as an AXIP path,
which gives `rate` in bits per second instead.  T1's floor is reckoned
from the radio's modulation or the wire's rate, and a wire asks its
modem for no modulation or framing, since it has neither.  A port that
gives both a rate and a modulation is refused.

**Modems and ports.**  A modem is a gRPC service that
speaks `modem.proto` at an address: a timberwolf driving one or more
radios, an ipmodemd whose stations are on the Internet, an ether in a test.
The `modem` table names each one; a port names its modem and the
channel on it.  The two are decoupled on purpose: a station's frames
come from more than one source, and one modem drives more than one
radio.  A port is one channel of one modem and hears everything on
it: timberwolf runs every framing on a channel at once and reports
with each frame the modulation and framing it was heard with, and a
port does not care a priori which -- a service listening on a port
is reached over IL2P and over plain HDLC alike (Dan, 2026-09-15).
What packetd owes in return is to answer a frame the way it came in,
below.  Parsing refuses a port whose modem is not in the table, a
modem no port uses, a table with nothing in it, and two ports on the
same channel of the same modem.  Nothing is checked against the
modem's own channel list; a frame on a channel no port names is
dropped with a warning.  There is no `--address`: the table is the
one place a modem's address lives, and no `--client` either: the
`clients` block says where the session interface is served, `address
tcp "host" port` or `address unix "/path"`, one or the other.  A station
that has no clients may leave it out.  The `control` block says where
packetd is configured and brought up.  It is required, and its address
is a `unix` one (`urf::dial::SocketPath`): whoever reaches it may
reconfigure the station, and a socket's file has permissions, which a
TCP port does not.  A modem's address is `unix:/path` for a
modem on this host, which is where one usually is -- a socket has no
port to allocate and is protected by the filesystem, not by trusting
loopback -- or `http://host:port` (`https://` with TLS) for one
elsewhere; a bare `host:port` is refused rather than guessed at.
`ether` takes `--listen` as a path or a `host:port` the same way
timberwolf does, and `ipmodemd` has a `listen` line in its file.

Any of these addresses may name port 0, which asks the kernel for a
free port, and `--port-file PATH` says which one it gave.  Once
everything is bound, which for packetd is when it is told to serve its
clients, the program writes `PATH`, a JSON list of service
names and addresses (`urf::port_file::Listeners`), so whoever started
it can wait for the file and then connect.  The program already holds
each port when it writes it down, so nothing else can take one in
between, as it can when a port is found free first and configured
afterwards.  packetd names `client`; `ether` names `modem`;
`ipmodemd` names `modem`, and `socket.NAME` for each socket of its
configuration file, so that no name chosen in the file can be `modem`.
A socket path is not listed, since whoever asked for it knows it.  The file
must not exist beforehand: the program refuses to start over one that
does, rather than leave a reader with an earlier run's ports.  The
tests start these programs this way, and choose a port themselves only
where it must be known before its owner starts: LinBPQ's, which are
in its configuration file, and those of two stations that each name
the other's.

A port's `modulation` and `framing` say how it transmits a frame it
originates -- a call it places, a beacon, a NODES broadcast -- and
the baud rate its timers are derived from.  A frame that answers
another goes out the way that one came in: the port remembers, per
station heard on it, the modulation and framing of the last frame
from that station, and a frame addressed to that station is
transmitted the same way.  A modem that does not say how it heard a
frame (`MODULATION_UNKNOWN`, as ipmodemd and ether report) leaves the
port's own choice in force.

`Ports` reports a port's name and what it offers; the modem behind it
is the config's business.

#### `modem`

Thin async adapter on the runtime the process owns (`main` makes
one; the session server shares it).  It connects once per modem in
the table, and for each modem:

- A single `ReceiveFrames` stream (the RPC takes an empty
  `ReceiveRequest` — there is no per-channel subscription).  A
  demultiplexer task reads from this stream and dispatches each
  frame, with the modulation and framing it was heard with, to the
  port's `crossbeam::channel::Sender` by the frame's `channel`.
- One `WatchDcd` stream per port, on its channel.
- Each port thread holds the `tokio::sync::mpsc::Sender` of a queue of
  outbound frames.  A dedicated tokio task per port takes them from the
  queue and sends them on the port's own `Transmit` stream, each with the
  port's channel name and the modulation and framing the port chose for
  it.  The task does not wait for the modem to answer one frame before
  it sends the next, so the modem can send a window of I frames in one
  transmission.

The modem answers each frame when it has sent or refused it, in the
order of the frames.  timberwolf answers all the frames of a
transmission once it has unkeyed.  `ipmodemd` answers a frame when it
has sent the datagram, has queued the frame for a TCP peer or has found
that it has no address to send it to, and `ether` as soon as it takes
the frame, since its carrier is up while the frame is on the air.  A
refusal is logged.

A request may say how long the frame may still wait to be sent
(`longest_wait_ns` in `TransmitRequest`), which the modem counts from when
it takes the request.  packetd gives one to the frames that its switch
sends on and to hellos when the spanning tree is on
([packet-switch.md](packet-switch.md)).  The adapter works it out when it
hands the frame over, from the time by which the frame has to go, so that
the time spent opening a stream counts too.  A modem drops a frame that it
has not begun to send by then and answers `too_late`.  packetd counts that
frame for `modem_too_late` and not for `transmit_rejected`.  timberwolf
drops the frame when the channel has not cleared
([channel-access.md](/docs/timberwolf/design/channel-access.md)), and
`ipmodemd` when it is still queued for a TCP peer
([ipmodemd-config.md](ipmodemd-config.md)).  `ether` holds no frame back,
so it drops only one that may not wait at all.

A refusal also says whether the modem has a route to the frame's next
station (`no_route` in `TransmitResponse`).  Most refusals say nothing of
the frames that follow: the frame is too long, or a TCP peer is not
connected at the moment.  `no_route` says that the modem can send no frame
to that station.
Only `ipmodemd` answers so, for a station that no route names and that it
has not heard.  A frame that a link sends carries a sender on which the
link can be told of this (`port::Leaving::link`).  The task keeps that
sender until the frame is answered, and if the answer is `no_route` it
tells the link, which ends at once.  A UI frame belongs to no link and
carries no sender, so its refusal is only logged.

The link then takes the transition that it takes when its retries run out
(`Event::NoRoute`): a call is given up, a link that is up sends DM and hands
out what it had received, and a DISC is not sent again.  No timer ran out,
so the link reports none of the SDL's errors G, H, I, T and U.  It reports
`Indication::NoRoute`, which is ours, since the standard has no error for a
modem that cannot reach a station.  The session is told
`Closed::NoRoute` where it would have been told `Closed::Timeout`, and a
caller sees the reason `NO_ROUTE`.  Without this the caller would wait
through every retry of the XID, the SABME and the SABM.  A link to a
NET/ROM or ROSE neighbor that ends this way is an ordinary failed link,
and one that is kept up is tried again after the usual wait.

The task tells the port thread when the modem has frames of the port's
to answer, and when it has answered them all, and T1 is paused in
between ("T1 is paused while the channel is busy", above).  Each port
has a stream of its own because the answers are in order, so on a shared
stream a frame for a clear channel would be answered only after the
frames ahead of it for a busy one.

At most 64 frames of a port are unanswered at a time (`MAX_UNANSWERED`).
The limit is packetd's because a frame that has gone to the modem waits
where packetd cannot see it.  Further frames wait in the port's queue, and
when that is full the port drops a frame and logs it.  The flow control of
the stream would not do instead, since it counts octets and lets thousands
of short frames through before it stops the sender.

Reconnection is per modem: each receive stream reconnects with its
own backoff, so one modem going away does not touch the others.  A
modem not there yet when packetd starts is one that has gone away:
its client dials lazily, the daemon serves NOT_SERVING, and its
ports carry frames once its stream opens.

A port opens its `Transmit` stream when it has a frame to send and none is
open.  If the stream cannot be opened after five tries, the frame is
dropped and the next one is tried.  When a stream ends, the frames that
the modem has not answered are counted as dropped and are not sent again.
packetd cannot tell which of them went out, and a UI frame sent twice
would be received twice, while a link recovers a lost I frame itself.  The
frames still in the port's queue go on the next stream.

No async types leak into port threads or protocol logic.  The
adapter and the `packet.v1` server (`v1`) are the two async
subsystems, both on that runtime, and both reach the threads over
crossbeam channels.

##### Modem state: reconnect, health and gauges

The adapter is the only thing that sees a modem's receive stream
die and come back, so it owns that fact: `ModemHandle::connected`
holds a `watch::Receiver<bool>` per modem, `false` from the moment a
stream breaks until the next `ReceiveFrames` opens, and the gauge
`packetd.modem.connected` records the same transitions.  Three things
follow from it:

* **Health.**  `grpc.health.v1` is served on the client socket beside
  `packet.v1.Packet`, and so only once packetd serves its clients; the
  overall service and the named one say SERVING only while every modem's
  stream is up.  A probe (`grpc_health_probe`, or a systemd/monit check
  built on it) reads the daemon's state without differencing counters.
* **A modem that comes back takes its links down.**  A link that was up
  across a modem restart has state the modem no longer shares (a carrier
  it never saw, frames it never passed), and its T1 retries were burning
  against a dead stream.  `main::watch_modems` turns a down-then-up
  transition (`modem_adapter::came_back`) into
  `switch::Handle::modem_reconnected`, and the management loop sends
  `Control::Disconnect` down each affected link's control channel (the
  third receiver in `Inbox`, beside frames and attachments), which
  carries nothing but word to come down, so that one dropped for another
  still waiting says nothing new; the link thread raises
  `DisconnectRequest`, so the peers establish afresh.  Nothing happens
  on the way down: the outage may be short, and a link's own N2
  exhaustion is the honest end for one whose peer is really gone.
* **NODES goes out on a port when its modem is there.**  Each port's
  `Mac` has a receiver of its modem's state, and
  `switch::Handle::can_send` says whether the ports are started and that
  modem's stream is up.  The router asks it on every pass of its loop
  ("NODES", below).

A modem that is not there detects no carrier and sends nothing, and N2 is
reached only if T1 runs.  So when a port's `WatchDcd` stream ends or
fails, the adapter tells the port thread that no carrier is detected,
over the channel that carries the modem's own reports, and says it again
after every attempt to reopen the stream that comes to nothing.  A modem
that last reported the channel busy therefore holds T1 no longer than
until its stream goes (urf-73c.42): the time up to then counts as busy,
and the links are woken as they are when any carrier drops.  The first
message on a stream that is opened again is the channel's state at that
moment, which the port follows as before.  When a `Transmit` stream ends,
the adapter tells the port thread that no frame is unanswered.  A frame
that waits in packetd for a stream to be opened does not make the channel
busy.

A modem can also stop without its streams ending: the process hangs, or
the host it runs on is cut off, and the connection stays open.  packetd
therefore asks each modem for an answer with HTTP/2's keepalive
(urf-knn.68.537).  It sends a PING when it has read nothing from the modem
for 20 seconds, and it closes the connection when the answer has not come
in 10 seconds more.  All the streams to a modem share one connection, so
they end together: the port has no carrier and no frame unanswered, and
its links' T1 runs.  These are the times that packetd's client socket
uses for its own clients.  The PING travels inside the connection, so it
works over a Unix-domain socket as it does over TCP.  It shows that the
modem's process answers, and no more: a modem that answers while its
transmitter is stuck keeps its frames unanswered and the channel busy.

Gauges beside the counters: `packetd.links.active` (an up-down counter,
by port) moves with `record_link_created`/`record_link_torn_down`,
and `packetd.port.queue_depth` (by channel) is recorded as the demux
hands a frame to a port's thread.

#### `port` and `port_thread`

Per-port OS thread (`port_thread`).  A thin I/O wrapper with no knowledge of the protocols it carries.
The port owns its `Mac` (`port`, shared with the switch via `Arc<Mac>`)
and handles three channels:

```
crossbeam::select! {
    recv(modem_rx) -> frame => switch.route_frame_at(port_id, &frame.payload, reception(&frame), now),
    recv(port_rx)  -> leaving => hand_over(leaving),   // to the modem, or held under a DAMA master
    recv(from_masters) -> report => hear(report),   // a turn, or a master that speaks or is gone
    default(1s) => check_shutdown(),
}
```

All frame classification, digipeating, relay, and link dispatch
happen in the switch via `route_frame_at`.  The port's job is
modem I/O, shutdown, and keeping to a DAMA master's turns.  It gives the switch each frame with the mode
the modem heard it in, and `transmit_to_modem` asks the modem for the
mode that came with the frame to be sent.  The switch chose that mode by
LM1 ("Packet API Policy"); the port remembers nothing of how a station
was heard, and chooses none.

A mode, which is a modulation and a framing, belongs to a frame and not to
its port.  The modem is given the mode of each frame that it is to send and
reports the mode of each that it hears, so frames of several modulations and
framings share a channel.  A port has only a default mode, for a frame that
is given no other.

An ARNGLL frame is not an AX.25 frame.  FX.25 and IL2P are framings of AX.25
frames, and ARNGLL is beside them, not inside them.  The framings that an
ARNGLL frame can have are therefore a type of their own,
`urf::arngll::link::Framing`, and raw HDLC is the only one there is today.  A
framing that corrects errors in ARNGLL frames would be another member of it.

Whoever sends an ARNGLL frame names its framing with it, by
`Handle::transmit_arngll` in the switch, and the framing has no default.  The
modulation may be left out, and is then that of the port's default mode.  An
Ack is given the modulation in which the frame it answers was heard, a
client's packet has the one that its client names, and every other ARNGLL
frame goes in the default one.  The modem's report of how a frame was heard is
passed on as it came, whatever framing it names, and an Ack takes only the
modulation from it.  A client that names a framing which an ARNGLL frame
cannot have is refused when its request is parsed, and nothing is sent.  For a
client that names no mode, the code that sends its packet names raw HDLC.  A
frame on a wire has no mode.

A channel hears the framings that its `framing` list in timberwolf's
configuration runs, so a channel that is to hear ARNGLL frames has to run the
HDLC decoder, which it does when it lists `hdlc` or `fx25`
([fx25-framing.md](/docs/timberwolf/design/fx25-framing.md)).

#### `link_thread`

Each AX.25 data-link connection runs in its own OS thread.  Owns:
- The link state machine (`Link` enum).
- `LinkContext` (params, RTT estimator, version override).
- Timer store: `BTreeMap<(Instant, u64), TimerId>`.
- A `switch::Handle` and its `port::Num` for transmit routing.

State machine dispatch: the link thread calls
`link.handle(&mut ctx, Event::FrameReceived(frame))`.  The `Link`
enum matches the current state against the frame type and dispatches
to the appropriate typed transition.  The result (new `Link` + effects)
is stored; effects are processed (transmit, timers, indications).

#### `router`

One OS thread (`src/router.rs`) that owns everything NET/ROM in the
daemon: the routing table (`netrom::routing::Table<port::Num>`), the
circuits (`netrom::transport::Circuits`), the node's links to its
neighbors, and the timers.  The node does NET/ROM when the config
has a `netrom` block and the identity names a NET/ROM node; without
them there is no router.

**Ports.**  NET/ROM runs on every port unless the port's own `netrom`
block says `enabled #false`, and where it is off it is off altogether.
The stack holds the ports that do NET/ROM, each with its policy
(`stack::Netrom::ports`), and everything else learns from there whether
a port is one of them.  The router is given that map.  A port that is
not in it is told of no NET/ROM address when the stack tells each port
what it answers at.  It answers at the node's address only if that is
also ROSE's address or the port's own, as it is where the identity gives
the port none, and a link on it is never taken for a NET/ROM
neighbor's.  NET/ROM that arrives there all the
same, on a link that a text service or ROSE accepted, or in a NODES
broadcast, is dropped and counted, and the link stays up for what else
it carries.  Nothing is announced or learned on such a port, a call
cannot name a first neighbor on it, and `NeighborAdd` refuses NET/ROM
settings for a neighbor there with `PROTOCOL_NOT_OFFERED`, since a
static route by that port could carry nothing (urf-knn.68.359).

**Inputs.**  NET/ROM frames come off links as `switch::Tapped`,
through the tap every link is given at birth.  A NODES broadcast comes
on no link, so the switch itself puts it in the same tap, as
`switch::FromLink::Broadcast`, with the station and port it was heard from.
The switch knows a broadcast by its PID and destination, and passes it
on only while the port that heard it has a NET/ROM node.  FlexNet's
broadcast, to `FLXNET`, goes to FlexNet's tap by the same rule, from the
ports that find FlexNet neighbors.  The channel in
the tap belongs to one run of the router: a router that starts opens the
tap anew (`switch::Tap::open`), and what one that stops has not read is
dropped with its end of the channel, along with the link's session if a
frame brought it, so that no router reads what was tapped for the one
before it.  The taps of ROSE and FlexNet are the same.  A broadcast does
not wait for room: one that finds the tap full is dropped and counted.  The switch
also says there, and on ROSE's tap, when the channel of a port that has
the node clears (`switch::FromLink::ChannelClear`), because a stream circuit is cut when
the channel is clear.  That word is not kept for a full tap: the router
wakes for a frame that is in it, and looks at the channel then.  The session
server sends commands through `router::Handle`: a circuit to place, an
application to advertise or withdraw, the addresses that are the
station's own, the table to read, shutdown.
Circuit sessions' requests come on their attachments.  The router
selects on the tap, the commands, and every served circuit's
requests while that circuit has room; the neighbor links' readers
are polled every 200 ms.

**A frame off a link** first teaches the table the way it came
(`Table::learn`, LinBPQ's CHECKL3TABLES).  A frame for a callsign an
open circuit was answered at goes to its circuit by
`Circuits::on_frame`, whatever the table says of that callsign, so a
circuit outlives the listener that took it and the advertisement
that listener held.  Otherwise `Table::route` says where it goes:
`Local` to its circuit, `Forward` one hop older down the link to the
next neighbor, `Expired` or `NoRoute` dropped and counted.

**Neighbor links.**  A link is named by `Via { id, port }`.  The
first NET/ROM frame tapped off a link a neighbor opened brings the
router its end of that link; a frame for a neighbor the router has
no link to has one placed (`Handle::place_trying`, no text
session) and waits, queued up to 64 frames, until the link says it
is up.  Writes never wait: a link that has all it can hold has the
frame queued.  A frame for a link with 64 waiting is dropped, and
NET/ROM's own retransmission covers it.  Our RTT requests are queued
whatever is waiting, because a dropped one would count against a neighbor
that never saw it; there are at most three before the neighbor is lost.
A place for the next RIF, of which there is one at a time, is not subject
to the bound either (see "INP3", below).
A link that closes derates its routes (`Table::link_lost`), unless the
router had let it go for being quiet.  A circuit that went by the link
carries on over another neighbor's route if the table has one.  A
circuit that has none ends at once (`Circuit::cut_off`), and its session
is told that the link failed, which the packet interface calls
`PORT_DOWN`.  A call still being placed is left to its own tries, each
of which places the link again.

The link to a neighbor that a static route names is kept up.  It is
placed when the router starts (`Router::begin`), or when a route first
names the neighbor (`Router::on_route`).  When it goes, or could not be
placed, for any reason, it is placed again 30 s later (`RELINK`), and it
is never let go for being quiet (DP8).  Keeping it up costs less than
letting it go would: LinBPQ sends a keepalive on a NET/ROM link after
840 s and calls again 30 s after a link drops, so a link to it that
packetd ended after five quiet minutes would be called again without
end.  When the route is removed, the call that was due is canceled, and
the link is let go once it has been quiet for five minutes from then.

**Circuits.**  What a circuit produces (`Effects`) is applied here:
its frames go to its node by the best route, under a network header
from this node with the configured TTL; its timers T1 and T2 are
kept by circuit; its indications go to its session.  An inbound
`ConnectRequest` is offered to the listeners as `Incoming::Circuit`
(node, user, what was dialled, the link it came by, the session's end)
before it is accepted: taken, `accept` sends the acknowledgment and the
session is told `Connected`; not, `refuse` sends the acknowledgment with
choke.  Data is written to the session while it has room, and kept, with
the circuit choked, while it has none; a session that catches up
unchokes it.  The link beneath a circuit is named to its session by a
`LinkKey`, with the address at each end, because a neighbor may have
links to several of the station's addresses and each may be in a mode of
its own; ROSE names the link beneath a call the same way.  A session
that lets go brings its circuit down.  `Closed` ends the session with
why: `Timeout`, `Idle`, `Reset` and `Local` as such, `CutOff` as
`LinkFailure`, and `Peer` and `Refused` as `Normal`, except while packetd
is stopping (see Shutdown, below).  A write counts as acknowledged when the
far end has acknowledged the last frame it was split into.  The router
takes a circuit's session's writes only while the circuit has fewer than 8
pieces waiting for its window.

An information frame can be no longer than the link to the neighbor
carries, and its data 20 bytes less than that, for the network and
transport headers.  What a link carries is a fact about the link, which
both network layers need, so one rule has it (in
the `Links` that the router, ROSE and FlexNet share): what the link reported
when it came up, or before that the port's figures, segmented only for a
neighbor with the `segment_unnegotiated` option.  It gives three answers.
`Links::own_unit_carried` is for what this station originates and goes by
the link's paclen, and `Links::unit_carried` is for what it passes on and
goes by the link's N1.  Each layer takes off its own header.  A circuit of
this station's is held to the first, so on a port with a paclen of 160 its
frames have at most 140 octets of data.  On a link that segments, both are
far above NET/ROM's 256.  The `netrom` block's `paclen` then decides how
much data a circuit's frame has, and the link cuts the frame into segments
of the link's paclen.  `Links::stream_unit_carried` is for a stream.  It is
the effective packet size of the link when that has fallen below the paclen,
and what the first answer is when it has not.  A circuit that carries a
stream is held to it for the link that its next frame goes by
([stream-circuits.md](stream-circuits.md) says why).

A circuit differs from a ROSE call in that it has no link of its own.  Its
frames go by whatever route is best when each is sent, and the route can
change at any time.  A frame that has been sent cannot be cut again: the
far end may have it already, with only the acknowledgment lost, and would
then take the second half of it for new data.  If a circuit followed only
the route in use, then on a change to a route that carries less, the frames
still unacknowledged would be too long for it, and the link would drop
each repeat until N2 ended the circuit.  The spare route would thus be
useless just when it is needed.  So a circuit is held to the least that any
of its node's routes carries, NET/ROM's and INP3's alike (`Router::fit`),
or, when its caller named the first neighbor, to what the link to that
neighbor carries.  The cost is small: with 158 octets of data in a frame of
178, the paclen of an FX.25 port that sets none, the headers take 11% of
it, and 8% of a frame of 256.  The case that is
left is a route that carries less and is learned after longer frames have
gone.  If the circuit has to move to it before they are acknowledged, it
ends as it would with no answer.

The figure is taken anew each time the circuit may send, and what waits for
the window is cut only then, so the data that waits follows the routes as
they change.  Nothing has to be cut before the circuit is up, because
nothing goes before the connect acknowledgment, and by then the link it
came by has reported.  A link that is not up, on another route, counts at
its port's paclen.  The paclen that a session reads is the one in force.  The
size that a stream is cut at now is in its status and is not an option.

The size of a frame from another node is not ours to choose, and the paclen
does not bound it.  One passed on
is segmented by a link that segments.  On a link that does not, it goes whole
if it is no longer than the link's N1, and is otherwise dropped by the link,
with a warning in the log and under the reason `link_cannot_cut` in the
counter `packetd.frames.dropped`.  The node that sent it sends it again, and
each repeat is dropped, logged and counted as the first was, because a
forwarding node keeps nothing by which to know a repeat.

A datagram that a client sends is one frame and is never split.  It goes by
the best route at the time, and the router refuses it if it is longer than
the link to the first hop carries of this station's own traffic
(`NotSent::TooLong`).  The client is told
`TOO_LONG`, with the field and, as data, the most that goes, as it is for
any other unconnected packet that is too long.  The figure is the client's
own part: on an ARNGLL network of several protocols it leaves out the
protocol number that packetd puts before the packet.  Before the link is
up, the port's paclen decides, so a datagram may be refused that the link would
segment once it is up.  Taking it would mean telling the client that it was
sent when it may yet be dropped.

The link thread drops what it cannot cut, but it has no way to tell the
writer, who may have told its own client already that the write was taken.
So whatever makes a frame that cannot be split asks `Links` what the link carries
first, and does not hand the link a longer one.  This leaves the link thread
to drop frames in transit, and frames that waited while the link started
over and came to carry less.  ROSE asks where it hands a packet to the link
(see `rose::state`).

**NODES.**  `Table::nodes_for` goes out on every port that does NET/ROM and
can send, as UI frames from the node's address to NODES under PID 0xCF.
Each such port broadcasts at an interval of its own, the
`broadcast_interval` of its `netrom` block, or the node's if the port has
none, because what a broadcast costs depends on the channel.  An
hour suits a radio channel at 1200 bps, while on a port over the Internet a
broadcast every five minutes costs next to nothing, and a neighbor there
learns of a change that much sooner.

The table ages at the node's `broadcast_interval`, whatever the ports'
are.  The obsolescence count of a route says how many broadcasts of the
neighbor's may be missed before the route is dropped, and how often the
neighbor broadcasts has nothing to do with how often this node does.  If
the table aged each time any port broadcast, a port with a five-minute
interval would drop, after half an hour, the routes heard from neighbors
that broadcast every hour.  So the router has one timer for the age of the
table (`NodesTimer::Age`) and one for each port
(`NodesTimer::Broadcast`).  A port's timer only marks the port as due.  The
broadcast goes out at the end of the same turn, when every timer that was
due has run, so it has no route that aged out at that moment.

The first broadcast on a port does not wait for the interval, which may be
an hour.  It goes out as soon as the ports are started, the port's modem
is there and something answers at the node.  A broadcast sent before
then would be lost, and the neighbors on that port would know the node
by its bare address, or not at all, until the next one.  The router
keeps the set of ports that it has announced the node on
(`Router::announced_on`), and broadcasts on each port that is not in the
set and can send.  A port leaves the set when its timer runs out.  It also
leaves when its modem goes away, so the node is announced again on that port
when the modem comes back, since the neighbors may have dropped its routes
meanwhile.  A broadcast that is sent early in this way does not move the
port's timer.
A new `Configure` that restarts the router with other aliases has every
port announced on again.

A broadcast, NODES or RIF alike,
is split at the smaller of the port's `paclen` and the
`netrom` `paclen`, since it is neither's to overrun: an operator who
lowers a slow or noisy port's paclen means it for these most of
all, a broadcast being the frame most likely to be lost there.  A RIF goes
down a link, so it is also held to what that link carries
(`Links::own_unit_carried`), which is less than the port's paclen where the
neighbor's mode has a smaller one or the neighbor announced a smaller N1.
NODES heard on such a port teach the table at the port's quality, its own
or the node's, normalized where the port says so.

The whole table can take many frames, which is a lot of air time on a
1200 bps channel.  A port whose `netrom` block says `broadcast "own"`
therefore announces only the station itself.  Its broadcast is
`Table::own_nodes`, which is headed by the node's alias as any other is
and lists the aliases that the station's endpoints advertise, but no
destination learned from a neighbor.  The stations heard on that port can
then reach this node and its services, and they learn of no other node
from it.  The port still learns neighbors and routes from what it hears.
Linux's `nrbroadcast` has the same choice in its per-port `verbose` flag.
A RIF goes to one neighbor on one port, so it follows the setting of that
port: with `"own"` it has this node and its applications, and says that an
address is unreachable only if the neighbor was told of it as the
station's own.

**INP3.**  With an `inp3` block the node does INP3 with the
static routes whose `inp3` is set.  Each has its interlink
measured once its link is up: an RTT request (`inp3::RttMessage`, an
Information frame on circuit 0/0 to L3RTT with TTL 2, the 236-byte
text LinBPQ sends) every `rtt_interval`, and `rtt_retries` more,
`rtt_timeout` apart, before the neighbor is lost.  INP3 fills the text with
blanks "to reach MTU" and has the receiver scan it only for flags, so on a
link that carries less than 256 octets, ours has fewer blanks, and so has a
neighbor's that is reflected.  If what is before the blanks is still too
long, the message is not sent, and a warning in the log says so.  For ours,
the router then stops measuring the neighbor until its link comes up again
or the neighbor asks.  A measurement that could never be answered would
otherwise have the neighbor taken for lost, and its link ended, over and
over.  Ours is up to 99 octets, 119 with the headers, so INP3 over IEEE
802.15.4, whose frame holds 108, may need a link that segments; NET/ROM's
own routing works there without it.  A neighbor's
request makes it an INP3 neighbor at once (`Table::interlink`, as
LinBPQ's INP3Node), at a provisional transport time of half what it
reports measuring of us, or one tick, so that what it tells us before
ours has measured it is taken, and is reflected with our transport
time added; a reflection measures ours, smoothed 80/20
(`inp3::Probe`), and the measurement, like any later change past
LinBPQ's thresholds, moves every route through the neighbor
(`transport_changed`).

Nothing sends a RIF directly.  The router keeps for each measured
neighbor which news is due.  Worse news is due as soon as there is some,
because INP3 has it propagated "immediately after arrival".  Nothing that
changes the table has to say so.  At the end of each of its steps the
router compares what every such neighbor was last told with what the table
has for it now (`Router::tend`), so a route lost to a neighbor's RIF, a
slower round trip, a link that failed, `RouteRemove`, an endpoint that
closed or a table that was full is told in the same way
(urf-knn.68.538).

The rest is news that can wait, and the timers make it due: new
destinations and names every `negative_delay`, better news every
`positive_delay`, and a refresh every `rif_interval`.  `negative_delay`
therefore delays no negative news.  It is how long a new destination may
wait, so that several are told in one RIF.  A new interlink makes everything
due to that neighbor at once.  Better news is told with whatever worse and
new news there is by then.  News stays due until `next_rif` has none left
of it.

While a neighbor has news due, one place in its link's queue is kept for
the next RIF.  The RIF itself is made only when that place has come to the
front and the link has room for a frame, so it says what is true as it
goes, and what is down as told has been handed to the link.  If there is
more to tell after it, another place is taken.  A table of any size thus
goes out as fast as the link takes it: a route that is lost while a long
telling is under way goes in the next RIF, and one that came and went
meanwhile is never mentioned.  The place is taken behind the frames that
wait there, and the frames that come after it wait behind it, so neither
the circuits nor the routing can keep the other from the link.  Worse news
is the exception.  As soon as some is due, the place moves to the front of
the queue, ahead of the circuits' frames.

INP3 gives negative information a limit, about 10 s, in which it has to
reach the neighbor, and has the interlink made again if the link is too
busy for that.  packetd does the same.  The limit runs from when the place
for a RIF with worse news is taken until the link takes that RIF, and
begins anew for the next one.  A link that has taken nothing by then is
given up, and a neighbor that a route names is called again after 30 s like
any other.  The link is disconnected, or starts over if a text circuit, a
circuit under a PID or ROSE uses it too.  Either way the reset delivers the
news by itself, since the neighbor drops every route it had through this
node, and what it is told on the new interlink is all new.  Leaving the
link would not: the neighbor would keep the lost route, and this node, which
forgets what it told a neighbor along with the interlink, would never
withdraw it (urf-knn.68.535).

The limit does not run from the loss of the route until the neighbor has
the news, which would be the plainer reading.  Up to eight frames in the
session's queue and a window of them in the link are ahead of any RIF, and
at 1200 bps they alone take longer than 10 s.  With that reading, one loss
can keep two slow links resetting each other for good (urf-knn.68.503).
Suppose this node has slow interlinks to B and C and tells each the routes
it has through the other:

1. B's link fails once.
2. The routes through B are gone, which is worse news for C.  C's link is
   carrying frames, the news waits longer than the limit, and C's link is
   reset.
3. B is up again by then and has been told of some routes through C.
   Those are gone now, which is worse news for B.  It waits behind what B
   is being told and behind the circuits, and B's link is reset.
4. C is up again and has been told of some routes through B, and the
   sequence goes on from step 2.

A simulation of these two links, with frames of 256 octets at 1200 bps
and at a faster rate, went on in this way for as long as it ran when the
limit was counted from the loss.  It did so too when the limit was counted
from when the RIF was made, but the RIF waited behind the circuits'
frames.  With the limit as it is here it stopped in every case, because
the wait then depends neither on the size of the table nor on the
circuits.  It lasts only until the link next has room.

A link has room when the neighbor acknowledges, which can be a window at a
time.  At 1200 bps a window of 4 such frames, the default, takes about
9.8 s, just inside the limit.  A window of 7 takes about 16 s, and in the
simulation it cost one or two more resets before it stopped.  Frames sent
again and a channel shared with other stations, which were not simulated,
make the wait longer.

So the limit is a setting of the neighbor, `negative_limit`
(`urf::netrom::wire::NegativeLimit`), kept with the rest of what a static
route says of INP3.  It is 10 s unless given, and 10 s for a neighbor that
no route names and that started INP3 itself.  A slow link with a large
window can be given more.  With `none` there is no limit, and packetd then
does as LinBPQ does, which does not make an interlink again because
negative news is late.  The interlink is kept, and with it the record of
what the neighbor was told, so the news waits at the front of the queue and
goes in the first frame that the link takes.  Until then the neighbor may go
on using a lost route.  A link that takes nothing at all is found by the RTT
request, as below, and is then given up with `none` too.
The limit is part of the INP3 settings and not beside them, so there is no
way to write one for a neighbor whose link is not measured.

News other than worse has no limit.  A link that takes none of it is
noticed at the first RTT request that goes unanswered: the request waits
on the same link, and after `rtt_timeout` and its retries, 180 s with the
defaults, the neighbor is lost.

A neighbor lost because its RTT went unanswered has its link given up in
the same way (`Links::forget`), as LinBPQ does (BPQINP3.c, "No Response
- Kill all Nodes via this link", which forces the DISC) and as the
INP3 specification's interlink failure has it: the neighbor, whose
own probe of us may never have failed, then drops what we told it as
we drop what it told us, and both start the interlink over.  Without
that, its own RIP, which goes only in a full RIF, would not come
again until its hourly refresh.

The interlink also starts over whenever the link does, even if this end
never saw the link go.  A neighbor that restarts asks for its link again
while we still have the old one, and it has forgotten both what it told
us and what we told it.  It would never withdraw a route that we kept
from before.  So when the link thread says on the router's tap that the
link is up (`Router::link_started_over`), the routes through the neighbor
and the record of what it was told are forgotten, the other neighbors are
told of the loss, and an interlink that was being measured is measured
and told everything again (urf-knn.68.500).

A link that is lost is placed again as the link to any neighbor that a
static route names is, and the new link is measured and told everything
as the first was.  A neighbor
configured for INP3 while its link is up is measured on that link at
once.

LinBPQ's schedule for this, as BPQINP3.c's `SendRIPTimer` has it:
the timer runs every 10 s (`INP3TIMER`, `RIPTimerCount`), and calls
a neighbor with no link when `REALTIMETICKS - LastConnectAttempt`
reaches `INP3Delay`.  `REALTIMETICKS` counts 100 ms (cMain.c), so
`INP3Delay`'s 30, 120 and 300 are 3 s, 12 s and 30 s: while
`ConnectionAttempts` is under 5 the neighbor is called every 10 s,
and after that every 30 s for a locked route and every 20 s for one
that is not, with no further backoff.  `ConnectionAttempts` goes back
to 0 only when a UA answers our SABM (L2Code.c, the UA in state 2).
Ours is LinBPQ's steady state for a locked route, which a configured
neighbor is: every 30 s (`RELINK`), from the first.  Each call sends
at most two setup frames, XID and SABM(E) counted together, as
LinBPQ's `L2SETUPCROSSLINKEX(Route, 2)`, which starts `L2RETRIES` at
N2 less 2: the call is given up at its second T1 expiry
(`RELINK_TRIES`, `LinkContext::with_call_tries`).
A refused SABME's wait for T1 does not count, and a link asked for
again after an FRMR has its full N2, as LinBPQ's FRMR recovery
resets `L2RETRIES`.  `begin` places the first call the same way,
since LinBPQ makes every activation of an INP3 route from
`SendRIPTimer`.  `ax25_negotiation_call_tries.cfg` checks that a
call is given up at its tries.
A name is news as a route is: a destination whose alias arrives after its
route, or this node's own alias or an application advertised after a
neighbor was told everything, goes out with the next new news, so a name
reaches the next hop without waiting for the periodic refresh.
A RIF off a link, an I-frame starting 0xFF, teaches the table
(`heard_rif`).  `Routes` reports an INP3 route at `inp3_quality`
with its hops and round-trip time, and a NET/ROM route as locked or
with its obsolescence count (`router::Word`).  INP3 is routing, not transport:
a circuit placed by an INP3 route is a NET/ROM circuit at both ends,
offered to NET/ROM endpoints, and says nothing of how its route was
learned.

**Config.**  The alias the identity gives the node heads its NODES
broadcasts and names it in its RIFs.  If it gives none, one that an
endpoint advertises for the node's address does, and with none advertised
they say a blank alias.  KZPAD
is the name of a NET/ROM endpoint the session daemon serves, not a
setting of packetd (Dan, 2026-09-15).  A node announces itself
only while something answers at its callsign: what nothing listens
for is not advertised (Dan, 2026-09-27).  An endpoint bound
there counts from the time its client listens, and so do the aliases an
endpoint advertises, though it reserves them from the time it is bound.  NODES and RIFs
name the node by that callsign and a neighbor places circuits there,
so while no listener of any kind names it the router sends neither.
News that becomes due meanwhile stays due, and the difference is told once
something answers.
A pure router therefore runs something at its callsign, as a session
daemon's node does.  A station whose node answers at an address other
than the station's configures that address as the NET/ROM node's, and
its ports may keep addresses of their own: the node's address is the one
that NODES and RIFs advertise.  The node's callsign and alias
are the identity's `netrom.Node` (packet-api.md, "Identity"): the station ID
the node's circuits and broadcasts name and that a circuit to it is
dialled at.  A far end decides what an arriving AX.25 link is for by
the callsign that sent it, and LinBPQ takes a link from a station it
knows as a node to be an inter-node link and expects NET/ROM on it, so
a node that is also to be reachable as a plain station keeps the two
apart.  A neighbor reaches the node by placing a link to the address it
was advertised at, so every port that does NET/ROM answers at the node's
address, whatever the port's own is, and the links packetd places to its NET/ROM neighbors
are from it on every port.  A neighbor therefore knows the node by one
address however many ports it hears the node on.  The `netrom` block holds `quality`, `broadcast_interval`, `ttl`, `min_quality`,
`max_destinations`, `obsolescence_init` (1 to 255), `window_size` (1 to 127),
optional `paclen` (236), `n2` (5) and `ack_delay` (1000 ms).  Its
configured neighbors, locked, are static routes (`NeighborAdd`,
packet-api.md, "Neighbors"), each with its own `negative_limit` if INP3
measures it.  Its `inp3` block: `max_hops` (4),
`max_rtt` (90 s), `rtt_interval` (240 s), `rtt_timeout` (60 s),
`rtt_retries` (2), `negative_delay` (10 s), `positive_delay` (300 s)
and `rif_interval` (3600 s), the seconds as LinBPQ counts them.
Every timer key, here and on a port, takes either a bare integer of
seconds or a string with units as jiff reads them (urf::kdl's one
duration grammar):
`kill_timeout "10m"`, `t1 "2s"`, `ack_delay "250ms"`,
`broadcast_interval "1h30m"`.  A port's `t1` is 1 to 300 seconds and its
`n2` 1 to 31, as the session interface has them, and packetd refuses to
start with a value outside those limits, naming the key, the value and
the limits (urf-knn.68.366).  An interval whose timer starts itself again
must be greater than zero, or it would be due again as soon as it had
passed, so
`broadcast_interval`, `negative_delay`, `positive_delay`, `rif_interval`
and a port's `beacon_interval` are refused at zero where the file is read
(`nonzero_duration`), and so is a port's own `broadcast_interval`.  A
port block's `netrom { enabled; quality; normalize; broadcast;
broadcast_interval }` is the
port's policy, and `enabled` is whether NET/ROM runs on the port, as
described under "Ports" above.  `broadcast` is `"all"`, the default, or `"own"`, and says
what the port announces, and `broadcast_interval` how often, the node's
when the port has none, both as described under "NODES" above.  `--check`
prints a port's interval where it differs from the node's.  A port block's
`flexnet { find_neighbors }` says whether the port announces the FlexNet
node and finds neighbors for it, as "Finding neighbors" in
[flexnet.md](flexnet.md) has it.  It is `#false` when left out, and
`--check` prints a line for each port that has it.

**The station's own addresses.**  The identity's further addresses come
with the router's `Setup`.  When all that `Configure` changes is to add
to them (`NetromNode::only_gains_addresses_on`), the stack hands the new
list to the running router (`Handle::addresses_are`) and no circuit ends.  An
address taken away restarts NET/ROM, as any other change to the node
does, and the endpoints that name it are closed
(`Service::close_endpoints_elsewhere`).  The same is done for a ROSE
endpoint whose X.121 address the ROSE node no longer has.  A call to one
of the station's NET/ROM addresses is dropped without a reply while an
endpoint is bound there and nobody listens on it, as packet-api.md has
it, and is refused with choke while there is no endpoint.

**The session interface.**  An endpoint is bound to a node address of
the station or to none, and each advertisement it makes is an
application of the node under that alias at that quality.  Several
endpoints may advertise the same address, under the same alias or
different ones, and the router is told every alias that any of them
names.  An alias is withdrawn when the last endpoint that names it
closes or goes with its client's registration; while another remains,
the alias has the quality the latest of them gave it.  An alias that the
identity gives the node is told to the router for no endpoint.  An
endpoint with no address (`netrom::Name::CallsOnly`) only places calls,
so it has no listener and holds no name.  AX.25 and ROSE have the same
kind of endpoint (`ax25::wire::Role::CallsOnly` and
`rose::wire::Name::CallsOnly`), and all three are bound by
`Service::bind_calls_only`.  The AX.25 and ROSE ones do name an address,
since that is where their calls come from, and the ROSE one is closed if
the ROSE node no longer has its X.121 address.  Closing an endpoint leaves
the circuits it took up.  A
circuit is placed for the user that `Connect` names, and comes from the
endpoint's address, or from the node's address if the endpoint names no
whole address.  The user goes into the CONNECT REQUEST and is compared
with nothing, so a user whose callsign is also a node's can call that
node, or come in from it, and the routes to it stay.  A circuit is
called to a node or to an alias, and the two are not confused: a node is
called by its address and reached by the table's route to it, and an
alias is looked up and the circuit goes to the node that advertises it.
A name somebody types or configures may be either, as both are a few
letters and digits, so `call LEMCHT` and the station call the node of
that name, and then, if there is no route to one and the name
has no SSID, the alias.  Nothing has been sent when a route is found to
be missing.

**Links a neighbor opens.**  A NET/ROM neighbor's link arrives as
a SABM to the node's address, before anything says what it is for,
so a node that does NET/ROM answers a neighbor's SABM to that address,
on any port, whether or not an AX.25 listener would take a text session
on it; text arriving with nobody to take it disconnects the link, as
before.  A neighbor's SABM to a port's own address, where that is not the
node's, is a call like any other station's.

#### `rose`

One OS thread (`src/rose.rs`) that owns everything ROSE in the
daemon, as the router owns NET/ROM: the links to the neighbors, the
virtual calls on them, the static routes, and the timers.  The node
does ROSE when the config has a `rose` block and the identity names a
ROSE node; without them there is no thread.

**Neighbor links.**  A link is named by `Via { id, port }`.  A call
to a neighbor the thread has no link to has one placed
(`Handle::call_for_rose`: no text session, ROSE's end of the link as
`Served::Layer3`), and a neighbor's ROSE frame off a link it opened
brings the thread its end of that link by the ROSE tap.  A link
thread thus has up to three owners besides its text session, the
router, ROSE and FlexNet, and stays while any of them uses it.  Once a link
is up it is restarted on channel 0 (`rose::neighbor`), and packets
for calls wait until it is.  A neighbor that a ROSE route names
(packet-api.md, "Neighbors") has its link placed without a call: when
ROSE starts, when a route first names it (`Rose::begin`,
`Rose::routes_are`), and again after the link is lost, once the
`out_of_order` period has passed (`Linked::relink_due`).  The router's
links to the neighbors that static routes name are kept by the same code
(`neighbor::Links`).
The period is there so that a neighbor
nobody can reach is called once a period and not without pause.  The
first call has all the tries the port allows, but one placed after a
period sends at most two setup frames, XID and SABM(E) counted together
(`RELINK_TRIES`), as every call the router places to keep a link up does,
so a neighbor that is gone for days takes little of the channel.  That
link is never let go for being quiet (DP8).  When the last route
through the neighbor goes, the relink is canceled and the link is let
go once it has been quiet for five minutes from then, so that a route
removed and added again, as `packetctl apply` does to change the order
of alternates, costs no link.  ROSE
frames go down the link under PID 0x01; what the link has no room for
waits for it and is not dropped while the link lasts, since a CLEAR
REQUEST that went missing would leave a call up at one end only.  While
more than a high-water mark (64) waits for a link, the sessions of the
calls on it are not read, so a slow link slows its callers rather than
growing a queue.

That holds back only what this node's own calls write.  A neighbor whose
AX.25 receiver stays busy can go on sending packets that are answered,
such as an INTERRUPT, a RESET REQUEST or a packet with an invalid
general format identifier.  So at most 1024 packets may wait for a link, counting
those that wait for its restart (`LINK_LIMIT`).  That is a full window
for each of 146 calls, and 1024 packets of 256 octets take half an hour
at 1200 baud.  A neighbor with more waiting is out of order, and its
link is given up as a lost one is (`Rose::give_up_overfull_links`): ROSE
lets go of the link, which is disconnected, or starts over if something
else uses it, and the calls on it end or go to their next alternatives.
Routing passes over the neighbor for the `out_of_order` period, or until it
opens a link itself.  The limit counts every packet that waits, whatever
its type, so no packet that a neighbor can cause is outside it.

The tap is bounded the same way from the other side: a frame the tap has
no room for is held by the link thread, what is behind it fills that
link's receive window, and the neighbor hears RNR (`link_thread`,
`pending_tap`), so no ROSE frame is lost between the air and this
thread.

A link that closes
ends every call on it as a link failure, but one not yet accepted
with an alternative left, which is asked of that alternative.

**Calls.**  A call is `(Via, Lci)` to a `rose::state::Call` and the
session it serves.  A CALL REQUEST on a free channel for this node's
X.121 address, or for an address a listener names, with the callsign
called there or alone, is
offered to the ROSE listeners as `Incoming::Rose` (the called and
calling addresses, the calling operator and both sides' digipeaters from
the facilities) before it is accepted: taken, CALL ACCEPTED goes and the session is told
`Connected`; not, CLEAR REQUEST goes, with the network congestion cause
and diagnostic 120 that Linux gives a call nobody listens for.  One for
any other address is switched (`rose::route`, above).  A
call placed through `Handle::connect` takes the first neighbor the
routes give for the address that can take it (`next_leg`), a free
channel from the neighbor's allocator, keeps the rest as its
alternatives, and sends CALL REQUEST with facilities naming the called
address under the callsign the endpoint calls there (the operator's
own when it names none) and this node's under the operator's, each with
the digipeaters the client gives for that side.  Data goes to the
session while it has room and is kept, with the far end told RNR,
while it has none; a session that lets go clears the call.  The
call's timer, its idle timer and its goodbye's timer, and each
neighbor's T0, are kept here.

#### `flexnet`

One OS thread (`src/flexnet.rs`) that owns everything FlexNet in the
daemon: one `flexnet::routes::Table`, a `flexnet::peer::Peer` for each
neighbor, the `flexnet::discovery::Discovery` that finds neighbors on the
ports set to do so, and the links to the neighbors (`neighbor::Links`).  The node
does FlexNet when the config has a `flexnet` block and the identity names
a FlexNet node; without them there is no thread.
The thread starts again when that node or its list of neighbors changes.
A neighbor that it finds is added to those of the list, and forgotten
again, while the thread runs.  The thread tells the switch which stations
are its neighbors, at its start and whenever they change.
The table, the peers and the discovery decide what the protocol says, and
the thread carries what they say between them, the links and the clock.
[flexnet.md](flexnet.md) is the design.

The thread also has the connections through the node.  The switch gives it a
held call with `FromLink::Call`, over the tap that brings it the neighbors'
frames.  It chooses the way onward from the configured neighbors, which the
stack tells it of when they change, from its table, and from the port the
next station was last heard on.  It places the onward link with
`Handle::dial_through` and keeps the pair as a `splice::Splice` until both
links have ended, as the ROSE thread keeps a user's link and its call.
A UI frame through the node comes to it as `FromLink::Ui` and leaves by
`Handle::send_through`, which keeps nothing.
`docs/packetd/formal/flexnet_through.tla` models the pair.

The clock counts ticks of 100 ms from when the thread was built.  On each
the table is told the time first, and then each peer, which may ask for its
link to be placed or dropped.  A peer that places its link again after a
failure has its own time for that, so the thread does not use the relink
timers that the router and ROSE have.

A FlexNet neighbor sends its hello at once on a link that it was called on,
and waits for ours on one that it placed.  Whoever hears of a new link has
to know which it is, so the link thread says it with `FromLink::Up`: the
owner's own SABM(E) brought the link up and the peer had sent none
(`CameUp::Called`), the peer called (`CameUp::Answered`, which is also said
when both called at once), or a link that the owner was already on started
over (`CameUp::StartedOver`).  The neighbor that called sends nothing until
it has our hello, so no first frame would bring FlexNet its end of that
link.  It joins the link as soon as it is told of it
(`neighbor::Links::ride`), which never places one.

**Timers due in one wake.**  Of those due in one wake the earliest is
fired, and what is due is asked again before the next is, so a timer that
the first one stopped or started again does not fire.  This holds for the
ROSE switch and the router (`Timers::take_due`), for the neighbors to be
linked to again, and for a link thread (`Deadlines::take_due`).  On ROSE a
hold-back due in the wake that clears a call is such a timer: it is the
call's one timer, which the clear starts as T3.  On NET/ROM it is T2, when
what T1 sends again carries the acknowledgment that T2 would send.  On
AX.25 it is the frame lifetime, when T1's last try gives up a link that was
asked for again after an FRMR: the lifetime then starts over, at twice its
length, to wait out late answers.  Each pass ends because it compares with
one time throughout, and no timer that starts itself again runs for zero
(urf-ln5.19.39, urf-ln5.61, urf-ln5.63).

**The session interface.**  An endpoint is bound to one of the node's
X.121 addresses and the callsign called there, or to the address alone.
A call is offered to an endpoint bound to its address and callsign that
takes it, one that lists the first octet of its call user data before
one that lists none, and only when there is none to an endpoint bound
to the address alone, by the same rule: in the listener table a ROSE
address with no callsign is as specific as an AX.25 callsign with its
SSID open, and among listeners equally specific one that lists the
octet comes before one that takes the rest (`Listeners::offer`).  The
call's `Caller` names the callsign called, and an endpoint bound to the
address alone places no call.  A call nobody takes goes to the user
port, or is cleared, as before.  `call <x121>` places one, and
`call <x121> <callsign>` names the callsign called there.

**Config.**  The `rose` block holds the call's timers in seconds,
`t1`, `t2`, `t3`, `hold_back`, `idle` (0 for none) and `window` (1 to
7), Linux's defaults when unset; `paclen`, the paclen of a call, placed,
answered or made for a user through the switch, whose client asks for no
shorter one, and the longest DATA packet that any call takes (1 to
32,639, 253 when unset; a node whose neighbors are Linux
nodes sets it as long as the messages its calls carry, so each goes as
one packet); `reset_limit`, how many times in a row a call is reset for an
error of the far end's, with no DATA packet taken since, before it is
cleared instead (1 to 255, no limit when unset);
`out_of_order`, how long a neighbor that cannot be reached is passed
over, 60 to 600 seconds and 120 when unset, Linux's `link_fail_timeout` bounds and default;
`user_access`, whether packetd gives users access to the network itself,
`#true` when unset; `user_port`, the port a call for this switch
that no listener takes is put through to its user on (W2VY's
USERPORT), none when unset, when such a call is refused as before; and
`user_link_resets`, whether a reset of a user's call, or the loss of
something the user sent, starts the user's AX.25 link over, `#true` when
unset.

A node that refuses a call says where it failed.  A CLEAR REQUEST it
sends for a call it cannot take -- facilities it cannot read, an
address that is not ours, or nobody listening -- has the national
family's fail callsign and fail address in its facility field, naming
this node and this node's X.121 address, after an address-lengths byte
of zero, where a call request has its facilities after the addresses
(`cleared_here`, `Failed::encode`).  A caller told only a cause learns
nothing about how far the call got.  A reader that wants only the
cause reads the clear's first five bytes and is unbothered, which is
what Linux does with one, and a clear an end simply hangs up with is
those five bytes as before.  A clear that arrives saying where it
failed is reported, and `Failed::parse` is what reads it, since a
clear's block names no parties and the call parser refuses one that
does not.

A node's ROSE identity has two parts: the X.121 addresses it answers
for, and the AX.25 address its links to ROSE neighbors use
(`RoseNode::ax25`).  A link packetd places to a ROSE neighbor is from
that AX.25 address, on whichever port the neighbor is, and a neighbor
that opens a link to it on any port is answered there, so a neighbor
knows the node by one address however many ports the node has and
whatever each port's own address is.  When a `Configure` changes the
address, the ROSE thread is built again: its calls are cleared, its
links from the old address are disconnected unless something else uses
them, and the new thread places its links from the new address.  A
link at any address but the node's is none of ROSE's: a ROSE frame that
arrives on one is dropped, and the link's end that came with it
(`Rose::on_tapped`), so that a link at the old address is disconnected
as soon as its neighbor sends ROSE on it, unless text or NET/ROM uses
it.  A caller's own callsign is separate from both parts and belongs to the
client: it is the calling party of the call, beside this node's X.121
address (`connect_rose`, `--from`).

**User access.**  A user with a plain TNC reaches the network as W2VY's
switch lets one (`docs/packetd/specs/rose-cnc1989-w2vy.pdf`, Addressing and
applications): `C VE7APU V N2DSY-3,3020,617385` names the switch as a
digipeater and the called address after it, a four-digit DNIC field,
when there is one, merged with the address field that follows.  When
the next unrepeated digipeater of a frame is the ROSE node's address or
one that a port repeats as, and the field after it is all digits, the
node does not repeat the frame, whatever the port's digipeat setting: it
answers the
link as its destination, places a ROSE call to that address for the
called callsign, and puts the call through to the user's link.  A station
with no ROSE node has nothing to place the call, and the hop is a
digipeater like any other.  A call
for this node's address or coverage that no listener takes goes the
other way, to the user on the user port.  Linux does neither in the
kernel: `rose_route_frame` (`net/rose/rose_route.c`) takes only PID
0x01 frames from neighbors, and `ax25_listen_register(&rose_callsign)`
(`af_rose.c`) lets only the ROSE callsign accept links, so its user
access is in userspace.  Both directions are packetd's, applications
first, then the user port.

A station whose ROSE user access is a client's, such as FPAC's `fpad`
through lsockemud, sets `user_access #false`, and packetd then does
neither, whether the client is running or not.  A client's digipeater
endpoint and its ROSE listeners are offered what they always are, since
both come before packetd's own user access.  What they do not take is
handled as by a node that has no user access.  The hop that names this
station in a user's request is a digipeater like any other: a port that
digipeats repeats the frame, one that does not ignores it, and either
way nothing answers, so the user's TNC gives up after its retries.  A
call for this node's address or coverage that no listener takes is
cleared at once as network congestion, diagnostic 120, as it is when no
`user_port` is set, and a call placed at this node to such an address is
refused in the same way.  `user_access #false` with a `user_port` or a
`user_link_resets` contradicts itself and is refused when the
configuration is read.  The three keys are read into one value,
`Option<UserAccess>`, which holds the user port and whether links are
reset; the switch is given the way to the ROSE thread for users'
links only when there is one (`switch_over`), and the ROSE thread the
user port (`Stack::restart_rose`), so neither looks at the setting
again (urf-ln5.19.18).

`docs/packetd/formal/digipeat.tla` models the decision of a switch that
gives user access, checked with TLC: a
ROSE switch takes a frame as a user's link exactly when the next hop is
the node's address or one the switch repeats as, with an address after it
(`TakenExactly`), such a frame is neither delivered nor retransmitted,
and no hop of its own is repeated toward an address
(`HopsBeforeAnAddressAreNotRepeated`), where a switch without the rule
(`digipeat_no_user_access.cfg`) repeats it.  A node address that no port
repeats as gives user access and is never repeated
(`OnlyOurHopsAreRepeated`): a switch that leaves it out of user access
(`digipeat_takes_only_a_repeating_hop.cfg`) and one that repeats it
(`digipeat_repeats_the_nodes_hop.cfg`) are both found.  The switch's
routing tests check both rules over every three-hop path
(`routing_properties_of_user_access`).  With `Endpoints` set
(`digipeat_endpoint.cfg`) the model also has a client's digipeater
endpoint listening at one address and a link whose route was last
repeated by one: the link takes each frame other than a UI frame whose
next hop is the one its route was last repeated by (`LinkedExactly`),
the endpoint rings for a connection request whose next hop is its
address when no link takes it (`RungExactly`), user access takes a frame
only when neither does (`TakenExactly`), and no hop that the link or the
endpoint takes is repeated (`ClaimedHopsAreNotRepeated`).  A switch that
repeats the endpoint's hop (`digipeat_repeats_an_endpoints_hop.cfg`),
one that lets user access answer first
(`digipeat_user_access_first.cfg`), one whose endpoint takes any frame
(`digipeat_rings_any_frame.cfg`) and one whose link takes frames through
another hop (`digipeat_link_past_its_hop.cfg`) are each found.  The code
follows the model in these steps:

| Step | State |
|------|-------|
| The decision, modeled | `digipeat.tla` |
| Uplink: answer a user's link whose path names a ROSE address | built |
| Splice the user's AX.25 link to its ROSE call | built |
| Downlink: put a call for our address or coverage through to the user port | built |
| Insert the caller's DNIC as a digipeater field for a call from another DNIC | built |

The splice of the user's link to its call is modeled in
`docs/packetd/formal/rose_splice.tla`, checked with TLC for the uplink
(`rose_splice_uplink.cfg`) and the downlink (`rose_splice_downlink.cfg`):
a held call is accepted only while the link to its user is up, where a
splice that accepts it early (`rose_splice_accepts_early.cfg`) is found;
the call is cleared for the user's link only once all the user wrote
has gone into it; a user whose call is refused before it is up is told
why before the link is disconnected; data goes each way in order; a side
that data was lost to is told of a reset before the data that follows
the loss, where a splice that says nothing of a reset
(`rose_splice_reset_untold.cfg`) is found; and
once either side has ended the other does, where a splice that leaves
the link up (`rose_splice_leaves_link.cfg`) is found.

The switch does the uplink's routing (`route_ax25`, `user_access`,
`answer_user`), and only while a ROSE thread takes users' links, which
is to say while the node has a `rose` block without `user_access #false`,
and no client's digipeater
endpoint listens at the hop, since one that does is rung instead
(packet-api.md, DG4): the run of its hops next in line is repeated as
usual up to the hop with an address after it, which is not.  A SABM, or
an XID before one, on that path builds a link from the user to the
station called, whose frames go back by a `Route` whose
hops from the switch's on are marked repeated already, so that they
reach the user as though from the station called, and whose hops before
it, the user's own digipeaters, are still to repeat.  The link's session
goes to the ROSE thread by its tap, as a `UserLink` with the call the fields ask
for (`rose::access::Access`: a six-digit national field at the switch's
own DNIC, or a four-digit DNIC field and then it, and the called side's
digipeaters after, `FAC_NATIONAL_DIGIS` as Linux sends them,
`net/rose/rose_subr.c`).  Fields that are no address, or a ROSE thread
that cannot take the link, are answered DM along the same route.  The
user's later frames on the path find the link by its key.

The ROSE thread places the user's call as it places a session's, from
this node's address under the user's callsign and to the called
callsign at the address, and splices the call's session end to the
link's (`splice`, which FlexNet uses too, with ROSE's side of it in
`rose::splice`): what either says goes to the other while it
takes it, so a slow side slows the other as a slow client does, and a
side that ends ends the other once all it said has gone.  The user's
SABM is answered at once; a call that is not put through, refused, out
of time, its link lost with no alternative left or with no route at
all, first tells the user one line naming the station called and why,
`*** Failure with VE7APU: number busy`, as LinBPQ tells a connect that
failed (`*** Failure with`), and then the link is let go.

A reset of one side is a reset of the other.  X.25 has the higher layer
told whenever an error recovery may have lost data (4.6.1), and to the
far end of the call the user's link is part of the call.  So when the
user's TNC starts its link over with a SABM(E), the call is reset with
the cause DTE originated, which is what a reset by the user is.  When the
link starts over after an FRMR, the call is reset with the cause Remote
Procedure Error.  The diagnostic is 0, no additional information, in each
case.  The other way, a reset of the call starts the user's link over.  A
link has no other way to say that data was lost: a line of text would be
taken for the far user's, and a disconnect would end a call that goes on.
The user's TNC discards what it had not sent, and tells its user what it
tells of any link that is reset.

A user's link may also lose a unit without starting over: segments, or a
compressed batch, that do not make a whole.  To reset only the call then
would drop what the far end had on its way without a word to the user, and
to ask the link to start over after the call was reset would lose more of
what the user sent, behind the one reset that the far end was told of.  So
the link thread that finds the gap starts the link over there and then,
before the user reads anything from behind the gap, and says so once, as it
does after an FRMR; the splice sees a link that started over and nothing
else.  What the receive window still holds for others on the link was
acknowledged, and they are given it, as at any restart.  A unit that
somebody else on the link lost does not start it over.
The start is an event of its own, after the frame that showed the gap has
been handled (`LinkThread::drain_to_session`).  The switch marks a user's
end of a link for this (`Carries::RoseUser`); any other client is told of
the loss, and its link goes on.  A link that is ending, or that the peer
starts over, is not started over for a gap found in what it still held:
the loss is told, and then the end or the reset.

With `user_link_resets #false` in the `rose` block, a reset of the call
is not passed to the user's link.  Linux tells a program nothing of a
reset (linux-ax25-errata.md, R17), and a station that wants its users to
see what they saw through a Linux node sets it.  The user then reads on
past the gap and is told of no loss; packetd logs the reset at debug.  A
user's link that starts over or loses data still resets the call, but a
link that loses data is not started over for it.  It is a setting of the
switch and not of a neighbor or a prefix, because a user is any station
that names the switch as a digipeater, and has no entry in the
configuration.

The splice asks each side with the same request (`Request::Reset`), and
the request goes in order behind what was said before it.  A user's link
takes a request once its window has taken everything written before, so a
user whose TNC is busy reads that first, and the link then starts over.
What the TNC had not acknowledged by then is dropped.  The side that
is asked says nothing of the reset to the splice, so a reset crosses a
splice once, and two switches with a user each do not answer each other's
resets for ever.  A reset is heard by the side that lost data when it
happens, and that side may still be sent some of what was written before
it, ahead of the gap.  A call not yet accepted cannot be reset (X.25
4.4.3).  What the user wrote into it before the reset is dropped, and the
far end gets what the user writes after.

A client asks for a reset with the same request, and is answered
(`session::Resetting`).  A client that joins two circuits can therefore
pass a reset from one to the other as the splice does.  A ROSE call is
reset the same way for a client as for its other half or its splice
(`Rose::reset`).  A request while a reset of the call is under way is part
of that reset: what was written before the request is discarded, and
nothing more is sent.  The answer is that the circuit is not ready when
the call is being cleared or has ended (`Call::may_be_reset`).  A client
that asked is told of the reset by the answer alone.  If the far end's
RESET REQUEST crosses the client's, the two are one reset (X.25 4.4.3.3)
and the client is not told of the other.

A NET/ROM circuit has no reset that leaves it up, and an AX.25 circuit
under a PID does not own the link it is on, whose reset would lose what
the link's other users had sent.  The session interface refuses both
itself (`Rings::may_reset`), and neither the router nor the link hears of
the request.  On a call within this station the loopback delivers the
reset in order to the other end, as a reset by the peer on an AX.25 link
and with its cause and diagnostic on a ROSE call.

An INTERRUPT for a user is confirmed and dropped.  AX.25 has nothing that
corresponds to it, and its octets, sent as text, would be taken for the
far user's.  What a DTE says when it confirms an INTERRUPT is that it has
received it (X.25 4.3.7), and the DTE at this end of the call is this
switch and not the user's TNC.  An INTERRUPT left unconfirmed would keep
the far end from sending another, and a clear that waits for it would run
out its timer.  A reset would say that the INTERRUPT was lost, but it
would also discard the text on its way in both directions and start the
user's link over.

A call between two users is transparent to the PID of their frames, so
that two NET/ROM nodes or two IP stations can use one as they would a
link (W2VY and N2DSY, 1992, Transparent PID Support,
`docs/packetd/specs/rose-cnc1992-w2vy-n2dsy.pdf`).  A frame from the user
with PID 0xF0 crosses the call as ordinary DATA.  A frame with any other
PID crosses as Qualified data that holds an identifier octet, the PID and
then the frame's data, and the switch at the far end sends its user a
frame with that PID.  The paper does not give the identifier's value;
FPAC sends and expects 0x7F, and so does this node.  In the other
direction ordinary DATA reaches the user with PID 0xF0, and Qualified data
of this form reaches it with the PID it carries.  `rose::qualified` in the
protocol crate reads and encodes the form (`Qualified`, `Carried`), and
the splice only matches on what it read.  The same holds for the downlink
described below.

Qualified data that does not begin with 0x7F, or that ends before the PID,
is dropped, and the call goes on.  The Q bit marks data for the switch or
program at the end of the call and not for its user (X.29 uses it so for
the messages that control a PAD), and the paper defines only one use of it
here.  Sent to the user as text, it would put octets on the screen that
the far user never sent.

A message longer than one packet crosses as a sequence marked with the M
bit, every packet of it Qualified, and only the first packet holds the
identifier and the PID.  The call's session puts a sequence together before
the splice reads it (`served::assembly`), so the PID applies to the whole
frame.  The two octets matter for a full frame: 256 octets from a user
become 258, which is two packets at the default paclen of 253.  A far end
that takes each packet as a message by itself, as a program on Linux's ROSE
sockets does, reads the second one as Qualified data with no PID, and needs
the `message_per_packet` option (linux-ax25-errata.md, R4).

A link gives its text session only the frames with PID 0xF0, and hands
NET/ROM, ROSE and the PIDs that clients listen for to others.  A user's link
is different.  Its session carries every PID
(`Carries::RoseUser`, which `Handle::open_user_link` and
`Handle::place_for_user` give it), except a PID that a client's circuit or
the router already has on that link (`LinkThread::taker`), so a user's
NET/ROM frames go into the call and not to this node's router.  Text too
long for the link is cut into several frames, but a frame with another PID
is a unit of its protocol.  If the link does not segment, one that is
longer than N1 is dropped with a warning.

The Qualified form is that of a call between users only.  A switched
call's packets cross with the Q bit they came with, and a client of
packetd's own interface reads and writes Qualified data as it is,
identifier and PID included, even when the far end of its call is a user
on this node.

The downlink is the same splice the other way.  A CALL REQUEST for this
node's address or one it covers is offered to the listeners first, W2VY's
applications; one that none takes, with a user port set, is held
unanswered (Deferred Call Acceptance) while a link is placed on the user
port to the station called, from the calling station, its path the
calling address's fields and this switch's callsign on the port, marked
repeated, then the called side's digipeaters: `617385*,3020*,NJ7P-3*`
for a caller at 3020617385, the DNIC field there only because it is not
this switch's (W2VY, Addressing).  The user's answers come back through
this switch and that address, which is the uplink's path, and so reach
the link.  The call is accepted when the link is up, and cleared when
the link ends first: number busy for a user that refused it, ship
absent (0x39, Linux's `ROSE_SHIP_ABSENT`, `include/uapi/linux/rose.h`)
for one that never answered or a link that failed.  Neither is a
network-level cause, so no switch before this one tries another route
for it.  When the caller clears first, the link to the user is let go,
and what becomes of that link is no answer to any call: the neighbor may
have placed another on the same channel by then.

A call placed at this node, by a client or by a user through the switch,
is treated as one off the air is when the address is this node's own or
one it covers: the listeners have it first, and then the user on the
user port, the calling address being this node's.  It is never sent to a
neighbor.  The caller is told it is connected when the link to the user
is up, and is cleared number busy or ship absent as a far end would be
(`loopback::hold_for`).  With no listener and no user port there is no
route.

A call to an address of this station runs on a thread of its own.  If
the system has no thread to give, the call ends at both ends with
`NO_ROOM`, and packetd logs an error and keeps running.

```kdl
rose {
    paclen 1024             // a message up to 1024 bytes goes as one DATA packet
    reset_limit 3           // a far end that repeats a refused packet is cleared
    out_of_order 120        // seconds a neighbor that cannot be reached is passed over
    user_port "vhf"         // where calls no listener takes reach their users
}
```

A station that leaves its ROSE users to a client has this instead:

```kdl
rose {
    user_access #false
}
```

The node's X.121 address, the addresses it covers besides (W2VY's
COVERAGE, whose exchanges are six-digit national numbers), its L2
callsign and the options of its far ends, by address prefix, are the
identity's `rose.Node`; its static routes, prefix, digits, neighbor and
port, are `RouteAdd`'s (packet-api.md, "Routes").  Whether an address is
the node's own or one it covers is asked of `urf::rose::Addresses`, which
packetd's `RoseNode` and the interface's `rose.Node` each make
(`all_addresses`), as they do `urf::netrom::Addresses` for NET/ROM.  The
ROSE thread holds one and asks it about the address called when a call
arrives or is placed (`Rose::takes_calls_for`).  The session interface
makes one from the identity in force when an endpoint is bound, when a
call is placed from an address, and when the identity changes.

### Data Flow

```
                         ┌─────────────────────┐
                         │     Timberwolf       │
                         │   (gRPC / Layer 1)   │
                         └────────┬─────────────┘
                                  │
                    ReceiveFrames (single stream, all channels)
                           Transmit (stream per port, frames name the channel)
                                  │
                         ┌────────┴─────────────┐
                         │   modem.rs (tokio)    │
                         │   async gRPC adapter  │
                         │                       │
                         │   demux by channel →  │
                         └──┬────────────┬───────┘
                            │            │
                    crossbeam channels (per port)
                            │            │
             ┌──────────────┴──┐  ┌──────┴──────────────┐
             │  port "vhf"     │  │  port "uhf"         │
             │  (OS thread)    │  │  (OS thread)        │
             │                 │  │                     │
             │  classify() →   │  │  classify() →       │
             │  AX.25:         │  │  AX.25:             │
             │   - digipeat    │  │   - digipeat        │
             │   - state mach. │  │   - state mach.     │
             │  ARNGLL:        │  │  ARNGLL:            │
             │   - relay       │  │   - relay           │
             │   - MAC ack     │  │   - MAC ack         │
             │  - timer store  │  │  - timer store      │
             └──────┬──────┬──┘  └──┬──────┬────────────┘
                    │      │ bridge │      │
                    │      └───────→┘      │
                    │                      │
                    └──────────┬───────────┘
                               │ AX.25 PID=0xCF
             ┌─────────────────┴─────────────┐
             │  router (OS thread)           │
             │  - routing table              │
             │  - NODES broadcasts           │
             │  - circuit manager            │
             └───────────────────────────────┘
```

### Interop Strategy

Version detection and fallback is per-link, handled entirely within
the state machine types.  The daemon does not need to know which version
a peer uses; it simply delivers events and executes output actions.
An operator names the version a station speaks in the `peers` block, and
the version of the addresses in the ranges of the FlexNet neighbors with
`version` in the `flexnet` block.  An entry in `peers` comes first, then
the `version` of a FlexNet range, and the port's Mac gives the answer
(`Mac::named_version_of`, a `protocol::ax25::Version`).  A link placed to
a station that neither covers opens as the switch remembers the last one
to have opened, and as `auto` when it remembers nothing
(packet-switch.md, "What a link settled").  An entry of `auto` counts as
naming the version, so the link asks an XID first whatever is remembered.
A call from the station is answered by the named version alone, or as
`auto`, because what is remembered says how to ask a station and not what
to accept from it.  Five values, each with a station behind it:

| value | XID first | opens with | XID on the link | who it is for |
|-------|-----------|------------|-----------------|---------------|
| `auto` | yes | what the answer says, or SABME | where the first settled nothing and the SABME is taken | anyone unknown; the default |
| `v20` | no | SABM | no | a TNC that ignores or chokes on SABME |
| `v20+` | no | SABME | no | a station that takes a SABME and answers no XID, as Linux does |
| `v22-` | no | SABME | yes | a station that answers an XID only on a link that is up, as Direwolf and JNOS2 do |
| `v22` | yes | what the answer says | no | a station known to negotiate before the connection |

`v22-` changes only how long a call takes to open, because `auto` comes
to the same link by asking twice.  A station under it that refuses the
SABME, or never answers it, has refused the call, as under `v20+`.  Where
`v20+` or `v22-` is only remembered the call goes on, with the SABM that
`auto` would send next.

What the stations actually do, read from source or measured on the
wire rather than assumed:

| Peer | XID command | SABME | so |
|------|-------------|-------|-----|
| LinBPQ 6.0.25.39 | FRMR in the figure's order; answers one in its own | FRMR | `auto`: two XIDs to v2.2 at modulo 8.  It sends its own XID before its SABM, which is the 2017 order |
| Linux `net/ax25` | no XID code exists: DM to one for the port's own callsign or a NET/ROM or ROSE node's, silence to one for a listening socket's, and silence on a link that is up | UA at modulo 128, unconditionally | `auto`: XID and DM, or two XIDs unanswered, then the tentative SABME, at modulo 128, and two more XIDs unanswered on the link; `v20+` skips them all |
| JNOS2 2.0q with VE4KLM's 2026 v2.2 work | DM with no link up; on a link that is up, its own fixed values, reading none of ours | UA at modulo 128; never sends one | `auto`: XID, DM, the tentative SABME, at modulo 128, and an XID it answers on the link; `v22-` skips the first |
| Direwolf 1.8.2 | silence with no link up; the values it accepts on a link that is up | UA at modulo 128 | `auto`: two XIDs unanswered, the tentative SABME, at modulo 128, and an XID it answers on the link; `v22-` skips the first two |
| TM-D710, silent TNCs | silence | silence | `v20`: no exchange, no timeout; `auto` reaches SABM only after N2 unanswered SABMEs |
| Old TNCs | both C-bits 0 | -- | pre-v2.0 compatible mode |
| ARNGLL nodes | N/A (different protocol) | N/A | ARNGLL relay/bridge only |

Linux is the case that shaped `v20+` and the tentative SABME.
`ax25_in.c` sets modulo 128 and the extended window on any SABME that
arrives, with no version gate and no way to refuse, while `AX25_XID`
is defined in `include/net/ax25.h` and referenced nowhere in the tree
-- so an XID command with no link falls into the arm that answers
anything but SABM(E) and DM with a DM, where the frame is for the
port's callsign or a NET/ROM or ROSE node's, and drops it where the
callsign is only a listening socket's.  Taking that DM for v2.0 landed us at
modulo 8 with a station that would have given us 128; the tentative
SABME that follows it now gets the 128, and `v20+` saves only the XIDs,
the first before the link and the two on it that Linux ignores.
Its
window defaults are 2 at modulo 8 and 32 at modulo 128
(`AX25_DEF_WINDOW`, `AX25_DEF_EWINDOW`).  The second is
`NegotiatedParams::defaults_at`'s at modulo 128, which is where a
`v20+` link runs, so it agrees on the window without negotiating it;
at modulo 8 `defaults_at` has 4, but a `v20+` call never asks for modulo 8.

### Testing Strategy

**`hamaddr` crate**: unit tests with known callsign→address conversions
from the ARNCE spec (N6DRC → 5CAC-70F8, etc.).  Round-trip property
tests.

**Protocol crate**: unit tests with exact byte sequences from the specs.
The AX.25 spec includes worked examples (Figures 3.4, 3.5, 3.6, 3.7,
3.8, 4.6) with hex values — these become test vectors.  ARNGLL test
vectors from the reference implementation.  State machine tests
exercise specific SDL transition sequences by calling typed transition
methods directly — no runtime dispatch needed in tests.  Property
tests for frame round-tripping (parse → encode → parse = identity).

**Daemon crate**: the switch, link thread and session server are tested
with crossbeam channels in place of the modem adapter; the session
server's tests are gRPC clients of it over loopback.  Two binaries stand
in for hardware: `ether`, a modem with no radio in it (every frame
transmitted on a channel reaches everyone listening on it, at once and
without loss unless asked: `--loss channel=p` with `--seed` loses that
share of a channel's frames by a pure function of the seed and the
frame's number, so a run repeats exactly; `--link a:b` makes two
channels hear each other, for partitions and hidden terminals;
`--delay ms` holds every frame that long, with carrier detect up on the
channel while a frame is on the air; `--jitter channel=ms` adds a share
of that drawn for each frame, so frames overtake one another, and
`--duplicate channel=p` delivers that share of frames twice, the copy
with its own jitter, both decided by the seed as the losses are
(`interop/tests/ours/packetd/reorder.rs` holds every mode to hearing its
data once and in order over such a channel); and
`--udp channel=listen,a,b` relays AXIP datagrams between two UDP peers
on a channel, impairing them as that channel does, which is the only way
a station that speaks AXIP rather than this modem -- LinBPQ -- can be
put on a channel that loses).  The calls are placed with `call`
(call.md, "Without a screen"), and the datagrams sent and printed with
`packetctl send` and `packetctl recv`.
The tests in `interop/tests/ours/packetd` run two or three packetd
against both, one per protocol (`ax25.rs`, `netrom.rs`, `inp3.rs`,
`arngll.rs`, `rose.rs`): the binaries are in the directory that
`PACKETD_BIN` names, and the logs are kept under `PACKETD_TEST_LOGS`
when asked.  What the tests share -- the child that dies with the test
and keeps what it said, the ports nothing else holds, the log directory,
a telnet client, and the ether, packetd and `call` fixtures a station
test stands up -- is the `testkit` crate in this workspace, which
stationd's live tests use by path as well, so the two stations' tests
ask their processes questions the same way.
`negotiate.rs` reads what two stations settle on off the wire through
`Monitor`, which reports every frame in and out with its bytes: SABME,
the UA, the XID each way and what it proposes, and the mod-128 I-frames
that follow, against the same line read as mod 8, which does not find
it.  A station told its caller is v2.0 answers the XID saying it can do
modulo 8 and nothing more, so the call is made with SABM and no SABME
goes out to be refused; LinBPQ sends FRMR to the XID in
`interop/tests/linbpq/packetd.rs` and the SABM follows that.

What `packetd.rs` and `packetd/digipeat.rs` in `interop/tests/linbpq`
put to a real LinBPQ, fifteen tests:
a call each way and the node's answer; a second call, which asks at
most twice however LinBPQ answers; version negotiation; a NET/ROM
circuit each way; all five digipeat geometries, LinBPQ repeating for
packetd and packetd for LinBPQ, cross-port and same-port; a call over a
channel losing a fifth of what crosses it and delaying the rest, where
two implementations' retransmission must recover together; two links at
once, one each way on one port, with separate windows and sequence
numbers neither end may confuse; two hundred numbered lines in one
direction, which is a dozen window-fulls and proves both ends' flow
control by the acknowledgments it takes to pass them; and LinBPQ hanging
up first, which is the only place `Connected::on_disc` answers a real
peer's DISC.

Two things a test asks LinBPQ for it does not hold itself to, and it
takes both without complaint: a 256-octet I-field where its `PACLEN`
says 236, and seven outstanding frames where its `MAXFRAME` says four.
Neither is negotiated, since its FRMR to the XID leaves the v2.0
defaults standing, and `MAXFRAME` and `PACLEN` are what it sends rather
than what it will receive.
stationd's interop tests run packetd
the same way.

A third modem without a radio is `ipmodemd`, an IP modem, whose stations
are on the Internet.  A frame goes to one of them as LinBPQ and ax25ipd
send it: its bytes and then a CRC-16/X.25 trailer, low byte first, in a
UDP datagram.  The trailer is checked and stripped on receipt, so packetd
sees what was on the air.  AX.25 and ARNGLL bytes are received alike,
which is what ARNGLL over UDP means, neither specification defining an
encapsulation.  They are sent alike too, each to the address of the
station that has to handle it next.

ipmodemd reads its sockets and channels from a file of its own, which
[ipmodemd-config.md](ipmodemd-config.md) describes.  A channel has a
route for each station on it, named for the station, which says where
the station is.  So one port of packetd's reaches every station of a
channel, and ipmodemd chooses where each frame goes.  An AX.25 frame is
for the next station that has to handle it, the first digipeater that
has not repeated it or else the destination.  If a route is named for
that station, or for its callsign with any SSID, the frame goes there.
If none is, it goes to the address the station was last heard from,
since ipmodemd learns from each frame it receives that the source and
the digipeaters that repeated it are at the address it came from.  It
forgets a station after an hour without a frame from it, and remembers
at most 1024 on a channel, dropping the one heard longest ago for a new
one, so that a sender of invented addresses cannot fill its memory.  A
UI frame for a destination that the channel's `broadcast` line names, as
it does `NODES` on a channel that carries NET/ROM, goes to every address
of the channel, once to each.  Any other frame for a station that is
neither named nor learned is not sent, and the answer to packetd names
the station.  No frame of a link can therefore reach more than one host.
An ARNGLL frame is for its relay, if it has one that has not sent it, or
else its destination, and goes to the address that station was last
heard from.  One for a group address goes to every address of a channel
whose `broadcast` line says `arngll=#true` and is refused on any other.
An acknowledgment goes to the address that the frame it answers came
from.  `Routes` in `ipmodemd/routes.rs` makes the
choice, without I/O.

A route gives its host by IP address or by DNS name, as many AXUDP
stations have only a dynamic DNS name to be known by.  A task for each
such name looks it up at the start and every five minutes, and frames go
to the address found last (`ipmodemd/peer.rs`).  ipmodemd serves its modem
interface once the first lookup of every name has ended, so that the
NODES broadcast that packetd sends when it reaches the modem finds the
peers' addresses known.  A failed lookup leaves
that address in place, because a name server that does not answer says
nothing about the station.  Until the first lookup succeeds the route has
no address, and a frame that could go only there is refused.

A datagram is from the routes whose address and port are its source.  When
no route has both, it is from the ones at that address, if the routes
there all have one port (`peer::peers_at`), because NAT and some
implementations send from a port other than the one they listen on.
If those routes are of several channels, the frame is received on the one
whose route names the station that sent it most specifically, by the names
that choose where a frame goes (`names_of` in `ipmodemd/routes.rs`) and
then by `"*"`, and is dropped if none does.
Frames still go to the configured port.  A datagram that is from no route
is dropped, unless a route on the socket has the host `"*"`.  That route
takes strangers: the address becomes one of the channel's, to be learned
from and sent to, until an hour passes with nothing from it.  A socket has
at most 64 strangers, and a new one takes the place of the one heard least
recently.  Strangers and learned stations are kept in the same kind of
table (`protocol::heard::Table`).

An error in receiving on a UDP socket ends ipmodemd with that error, and
stationd starts it again.  If it stayed up it could still send, but it
would lose every frame that came to that socket.

A route may instead be one TCP connection, as LinBPQ's `TCP-Master`
and `TCP-Slave` reach a peer: ipmodemd makes it (`tcp connect`) or
takes it (`tcp listen`).  Each frame on the stream is a KISS frame of
its bytes and trailer, the connection is made again when lost, after a
wait if it was lost within five seconds of being made, and a frame
transmitted while there is none is refused
(`interop/tests/ours/packetd/axtcp.rs`).
A `kiss listen` route serves a channel to a KISS host as a KISS TNC's
TCP port does, JNOS2's `winrpr` interface being one: each frame is a
KISS data frame for TNC port 0, with no trailer, and a KISS command or
a frame for another port is dropped.
An `xaxtcp connect` route connects to an XRouter AXTCP server, where each
frame has a two-octet length before it and its trailer after it, and the
first frame of a connection says who this station is.  [The design of
ipmodemd's file](ipmodemd-config.md) says what of that is known and what is
assumed.

A route has one TCP connection at a time.  When the peer of a `tcp listen`
or `kiss listen` route connects again, the new connection takes the place
of the old one, which ipmodemd closes.  A peer that lost power, or whose
NAT device forgot the connection, is therefore served as soon as it is
back, although nothing told ipmodemd that the old connection had ended.
Each connection has its own queue of frames to write.  The frames that
were still in the queue of the old one are lost with it, as frames on the
air are, and a frame that is accepted after the change goes to the new
one.

A peer may also vanish and not come back.  TCP on its own notices only
when it has something to send, and then takes many minutes, so
ipmodemd sets two limits on every connection that it makes or accepts
(`PEER_LIMITS`, which `urf::tcp::end_if_gone_or_unread` applies).
Keepalive asks the peer's host whether it is there when nothing has come
from it for 30 seconds, and every 15 seconds after that.  The TCP user
timeout ends the connection when the host has answered nothing for 90
seconds, or has left what was sent to it unread for as long.  ipmodemd then
connects again, or waits for the peer to, and refuses frames for the peer
until there is a connection.

That shared wire form is what lets `interop/tests/linbpq/packetd.rs` put
packetd against LinBPQ itself, the switch these protocols came from:
packetd's `ipmodemd` talks to LinBPQ's BPQAXIP port over loopback, so
what is under test is the protocol rather than the medium.  LinBPQ is
not built here, so these tests are in the package `interop`, which the
default nextest profile leaves out, and `tools/interop.sh` is what runs
them: it builds LinBPQ, points `LINBPQ_BIN` at it, and runs every test
of that package.  `verify-build.sh` runs none of them.  A test that
finds no `LINBPQ_BIN` fails rather than skipping itself and reporting
that it passed.  stationd's live tests, which treat `PACKETD_BIN` the same
way, are in `interop` too.  The test generates LinBPQ's `bpq32.cfg` and
drives its node over its telnet port, which is how an operator would.
It shows that a caller which waits for a banner waits for
ever, and that holding N(R) back for
what the session has not read reads as lost frames to a peer, after
which LinBPQ stops accepting our data altogether.  What crosses today is an
AX.25 call to LinBPQ's node with its answer to a command, LinBPQ learning our
node from our NODES broadcasts, and a NET/ROM circuit placed to it with its
greeting coming back down.  `interop/tests/linbpq/packetd/digipeat.rs` puts
three stations in a row and calls from one end to the other through the
middle, in every arrangement of the two implementations: packetd through
packetd (in `interop/tests/ours/packetd/digipeat.rs`), LinBPQ through
packetd both ways round, packetd through packetd to LinBPQ, and LinBPQ
through packetd to packetd; packetd through LinBPQ is in
`interop/tests/linbpq/packetd.rs` with the rest of its configuration.
The two repeat differently, which is the point: LinBPQ resolves each
destination callsign to its own AXIP peer and so reaches both stations
from one port, while packetd in these tests has a port per neighbor and
each repeats to the other.

`interop/tests/jnos2/packetd.rs` puts packetd against JNOS2 2.0q with
VE4KLM's AX.25 2.2 work of 2026, gated on `JNOS2_BIN` as LinBPQ's tests
are on `LINBPQ_BIN`, and `tools/interop.sh` builds it when that is
unset.  The source is `/home/cross/reference/jnos2` (`jnos2-dev` holds
only a subset of the same files, the XID code identical): copy its
`2.0q` tree, unpack `jnos_ax25_v2.2_patch.3.tar` over it, make the files
writable, copy the loose `lapb.c` (XID, 5 August 2026), `ax25dump.c` and
`trace.c` over those, append
`-DAX25_V22_Sep2017 -Wno-error=implicit-function-declaration -DLOCKDIR=\"/tmp\"`
to the makefile's `PATCHES`, run `./configure`, change `#undef HEADLESS`
to `#define HEADLESS` in the `config.h` it writes, and `make`.  It needs
gcc, make and the ncurses and OpenSSL headers, all installed here.  Each
change has a reason: gcc 14 and later refuse the implicit declaration of
`sendxid`; a serial port's UUCP lock goes in `/var/lock`, which only
root may write; and a headless JNOS2 needs no terminal, where the
default wants one for curses.

JNOS2's network interfaces, `winrpr`'s KISS over TCP among them,
reach only its own TCP/IP stack, which needs a tun device to reach
the host's.  So it attaches a pseudo-terminal as a KISS TNC, and
testkit's `SerialLine` joins the master to `ipmodemd`'s `kiss listen`
route, a KISS TNC's TCP port.  It is driven through its mailbox, as
from the air: a call to it, and its `C` command, which places a call
from its gateway.  Two more traps: it overruns a 128-octet buffer
building its log's path from a root longer than about a hundred
octets (`main.c`, `nos_logfile`), so it runs from a short link in
`/tmp`; and it reads an AX.25 caller's rights from `ftpusers`'
`varaperm` rather than `ax25perm`, since its mailbox falls from the
AX.25 case into the VARA one.

`interop/tests/linux/packetd` puts packetd against the Linux kernel's
AX.25, NET/ROM and ROSE: the out-of-tree modules at the commit that
`docs/design/linux-ax25-errata.md` names, in a QEMU guest whose
directory `LINUX_VM` names, with a README there saying what the image
holds.  `tools/linux-vm.sh` reports, starts and stops the guest.
`tools/interop.sh` starts it when it is down, names it to the tests, and
stops it at the end if it started it; a guest that is not there, does
not come up or is in use by another run is a missing dependency, as
LinBPQ is.  The guest's ax25ipd sends every frame to `ipmodemd` on the
host at UDP port 10294 and takes frames at 10193, so packetd reaches the
kernel over AXUDP as it reaches LinBPQ.  There is one guest with one set
of ports, so these tests are in nextest's `linux` group and run one at a
time.  Each begins by reloading the guest's modules through the guest's
own `up.sh`, which leaves no link, route, node or program from the test
before.  The first two frames the guest sends after `up.sh` never reach
the host, for a reason not found, so the reset ends with four beacons.
The guest's half of each test is `interop/src/guest/files/sock.c`, a
program of ours built in the guest against the kernel's socket interface,
which prints each `read` on a line of its own so that record boundaries
show.  It is kept with the scripts that set the guest up, beside the
module of the library `interop` that copies them there, because the
Direwolf tests use the guest too.  The calls
cross each way in each protocol, and the errata's steps under "To
reproduce" are run entry by entry; the entries that need packets packetd
does not send use a ROSE peer of the test's own, an AX.25 station on the
channel that sends what it is told.  The errata document records what
each test saw.  Another set of tests puts the guest and packetd in the
same situation, such as a neighbor restarted, a call in progress or a
call switched between two neighbors, and compares `/proc/net/rose`,
`rose_neigh` and `rose_routes` in the guest with what packetd reports.

The tests in `interop/tests/linux/packetd/audio.rs` reach the kernel
over audio.  timberwolf and Direwolf run in the guest, as they do for
the tests over audio described below, and Direwolf's own link layer
takes no part.  Direwolf is started with `-p`, so that it offers its
KISS TNC on a pseudo-terminal, and `kissattach` puts a second port of
the kernel's, `dw0` with the address VM1LNX-8, on that terminal.  This
is how a station that uses Direwolf as a sound card TNC for Linux is
built.  A call crosses each way and so does a UI frame, at 1200 bit/s
with plain HDLC.  The tests wait as long as the others over audio, and
for the same reason do not assert every frame.

`interop/tests/direwolf/packetd` puts packetd against Direwolf's link
layer, `ax25_link.c`.  `tools/interop.sh` builds Direwolf and names it
in `DIREWOLF_BIN`.  Direwolf's `NCHANNEL` command maps one of its
channels to a KISS TNC over TCP, and that TNC is `ipmodemd`'s
`kiss listen` route, so there is no audio between the two.  Direwolf
allows connected mode only on the channels of its own modems, so the
script corrects its copy to allow it on a network channel too;
[tools.md](/docs/design/tools.md) says what the correction changes.
`ax25_link.c` is not changed.  The test drives Direwolf from a client of
its own on Direwolf's AGW port, which places and answers the calls and
reads and writes the data.  Two of Direwolf's limits shape the harness:
it takes an AGW port no higher than 49151, and it cuts a configuration
file's path short at about a hundred characters, so the file goes in a
short directory in `/tmp`.

`interop/tests/rax25/packetd.rs` puts packetd against rax25, an AX.25
link layer in Rust written from the same standard.  rax25's example
programs connect as a KISS host over TCP to `ipmodemd`'s `kiss listen`
route.  packetd calls `async_server`, which sends back what it reads,
and answers `async_client`, and about 7 KB crosses each way, all of
which has to arrive in order.  The tests assert the unnumbered frames of
each call: a call at version 2.0, one that settles modulo 128 or modulo 8
by XID first, and one that sends its XID once the link is up.  Five
calls go through `kiss_loss_proxy`, which drops a tenth of the frames
each way by a fixed seed, so that both ends recover by REJ or by SREJ.
rax25 sends no acknowledgment of its own accord for a frame that does
not poll: it waits until it has data to send or is polled.  A call on
which it only receives therefore moves one window for each T1 of
packetd's, which is why these tests set a T1 of two seconds.

The tests in `interop/tests/direwolf/packetd/audio.rs` put the two on
the same audio instead.  packetd's port is a channel of timberwolf, and
timberwolf and Direwolf both run in the Linux guest, so that the tests
need no sound card of the host's and find the same one on every machine.
Each opens one end of the card that the guest's `snd-aloop` module
provides, where what one program plays the other captures.  The card
keeps time as a real one does, which timberwolf's capture needs.
packetd stays on the host.  ssh forwards timberwolf's socket and
Direwolf's AGW port to it, and `Modems` in the library `interop` is the
one type that knows where the two programs run.  The timberwolf is the
one built on the host, copied with the loader and libraries that `ldd`
names for it, because the guest's glibc is older.  The Direwolf is
Debian's, unmodified, on a channel of its own modem.  At 1200 bit/s a
frame takes up to a second or more of real time, and each end waits for
the channel to clear, so these tests wait three minutes for what the
others give one.  They do not assert the whole exchange of frames,
because a timer that expires over a slow channel repeats some of it.

packetd also calls Direwolf in FX.25 and in IL2P, and there timberwolf's
channel lists only the framing under test.  A channel that lists FX.25
also decodes plain HDLC, and an FX.25 block has a plain HDLC frame
inside it, but timberwolf reports a frame that it finds in a block as
FX.25 and one sent without a block as HDLC
([fx25-framing.md](/docs/timberwolf/design/fx25-framing.md)).  The test
checks the mode that packetd's monitor gives for every frame, so it would
notice Direwolf sending plain HDLC.  IL2P has
no HDLC inside it, so a call that completes shows that each end read the
other's IL2P.  In the FX.25 test Direwolf may have read the HDLC frame
inside packetd's FX.25, which the test cannot tell.

What the Direwolf tests found.  Direwolf makes link state only for a
SABM or a SABME, and it ignores an XID command from a station it has no
link with, where C4.1 has a station answer DM.  A call packetd places
under `auto` therefore goes XID, XID, SABME, UA, XID and Direwolf's XID
response, and the link runs at modulo 128 with what the two agreed.  An
operator who names Direwolf's callsign as `v22-` gets the same link
without the first two XIDs, and one who names it `v20+` gets SABME, UA
and modulo 128, with no XID in either direction.

Direwolf's own call is SABME first.  Once it has packetd's UA it sends
its XID command, as C5.3 describes, and packetd answers it on the
connected link.  The SABME has already settled modulo 128 by then, and
both XIDs name it.  Direwolf offers REJ, SREJ and SREJ multiframe with a
window of 32, and packetd's answer settles SREJ with the multi-frame form
and its own window of 7, with I fields of 256 octets, T1 at 3000 ms and
ten retries.

Direwolf segments a message longer than N1 on every modulo 128 link,
whether or not XID was exchanged.  After an exchange packetd reassembles
the segments, and 600 octets sent in fields of 256, 256 and 92 arrive as
one packet.  The exchange raises the circuit's largest packet too, and a
packet longer than N1 then goes out in segments, so packetd's 600 octets
reach Direwolf's client as one message.  `Connected` was sent at the UA,
before the exchange, and gave N1 as the largest packet, and nothing on
the circuit's stream says that it has risen.  `CircuitStat` does, and
`urf`'s `packet::Writer` asks for it when it is given more than the
largest packet it knows of, and before the first write after a reset,
which can lower the figure.

On a `v20+` link there has been no exchange, so packetd acknowledges the
segments and drops them, and the message is lost with no more than a
debug line in the log (urf-73c.7).  Direwolf's entry as a neighbor
therefore needs the `segment_unnegotiated` option wherever it is named
`v20+`.  With the option, 600 octets cross whole in both directions.

The tests lose one or two I frames of four by putting a relay between
Direwolf and `ipmodemd` that drops each once.  After an exchange both ends
recover with SREJ, and the sender sends again only what was lost.  Where
frames 1 and 2 are lost, whichever end missed them asks with one SREJ
whose N(R) is 1 and whose information field lists 2, and the other sends
the two in that order.  Each sets F in its SREJ, because its N(R) is its
V(R).  On a `v20+` link there is no
exchange, but Direwolf uses SREJ by its own default for version 2.2, and
packetd answers it by sending the lost frame alone.  packetd itself asks
with REJ there, since nothing was settled.  The same holds early on a
link Direwolf called: packetd may send I frames as soon as it has sent
UA, before the XID command arrives.  The tests of loss after an exchange
wait for packetd's response.

The LinBPQ tests lose one frame of five that packetd sends on a link its
XID exchange settled.  LinBPQ asks for it with SREJ, F clear, and
acknowledges all five once packetd has sent that one again, either
unasked or in answer to packetd's poll, whichever comes first.  They also
lose the second of four frames LinBPQ sends.  packetd asks for it with
SREJ, F set, and LinBPQ sends it at once.  LinBPQ had set P in the last of
the four, and the first SREJ has gone out by the time packetd hears that
poll, so the answer is a second SREJ for the same frame.  LinBPQ sends a
copy for every SREJ it hears with F set, so the missing frame goes twice
and the two after it do not go again.  An RR in answer to the poll had
LinBPQ send all three from the missing frame once more (urf-73c.14).

What the JNOS2 tests found.  JNOS2 answers XID only on a link it already
has, and places its own calls with SABM and no XID; to an XID from a
station it has no link with it answers DM.  So packetd's call goes XID,
DM, then the tentative SABME, which JNOS2 answers with UA, and that
link runs at modulo 128.  packetd's XID on that link is answered at once
with JNOS2's own values, REJ as the only reject mode and a window of 7,
and the link takes them.  JNOS2's call to packetd is SABM with no XID,
and packetd, called, sends none either, so that link runs at v2.0.
JNOS2's PI 6 is `ax25 window`, 2048 octets of
receive buffer, and `xid/tests.rs` holds that packetd keeps its
own N1, the smaller; on the air our I fields to JNOS2 are 256.
Data crosses both ways in full I fields.  A NET/ROM circuit to
JNOS2's node reaches its mailbox, which over NET/ROM greets at once
where over AX.25 it waits to be spoken to, and one between two packetd,
each on a serial port of JNOS2's, crosses its node, which learns
both from their NODES and says each to the other.  When both ends
hang up at once, packetd answers JNOS2's DISC in awaiting release
with UA, as AX.25 2.2 has it.

### Out of Scope

- User-facing application layer (BBS gateway, node shell, program spawning)
- Higher-level protocols over ARNGLL (6LoWPAN, CoAP, etc.)
- Cross-protocol frame translation (AX.25 ↔ ARNGLL rewriting)
- APRS
- IP encapsulation over AX.25 (PID 0xCC/0xCD)
- Monitoring / sniffer mode
- Dynamic channel discovery (startup validation only)
- ARNGLL security (AES-OCB): see [arngll-security](arngll-security.md)
- ARNGLL coordinator/TSA assignment — deferred

## Flow Control and Session Architecture

### Receive Window

The `VecDeque<PendingIframe>` on the send side is adequate (drain from
front on ack).  The receive side uses a bounded ring buffer indexed by
sequence number — `seq::ReceiveWindow`, generic over the modulus and
what a slot holds, which NET/ROM's circuit uses for its own
resequencing at modulo 256:

```rust
struct ReceiveWindow<M: Modulo, T> {
    buf: Box<[Option<T>]>,  // sized to window_size; (Pid, Bytes) for AX.25
    head: usize,            // buf index of read (ring index)
    read: Seq<M>,   // first unconsumed
    vr: Seq<M>,     // V(R): what N(R) reports, at read or ahead of it
    high: Seq<M>,   // one past highest received; read == high means empty
}
```

`low` and `high` form a half-open range `[low, high)`.  When
`low == high`, the window is empty.  The `head` counter increments
modulo capacity independently of the sequence modulus, avoiding
slot aliasing when `window_size` does not divide the modulus.

The receive window is the data delivery interface between the link
(producer) and the session (consumer).  `on_i_frame` never emits
`Indication::Data`; it inserts frames into the window and sends
protocol responses only.  The session pulls data via `take_next()`.

#### Frame receipt (`on_i_frame`)

After processing N(R) to acknowledge outgoing frames:

1. **N(S) outside the window** — the window is counted from V(R): a
   frame is inside it when its number is V(R) or less than k past V(R).
   The distance is taken from V(R) and not from what the session has read,
   because the peer sends new frames from V(R) on however far the session
   lags (urf-knn.68.564).  A frame outside the window is a copy of one
   that has been received and acknowledged, since a peer that keeps to its
   window can send nothing else there.  Its information field is discarded,
   no REJ or SREJ goes, and a reject exception is neither begun nor
   changed.  If the frame has P set it draws an RR with F set and N(R) at
   V(R), or an RNR while we are busy, and otherwise it draws nothing.  This
   is 4.4.2 and 6.4.4 of the draft of AX.25 2.3, whose rule is 2.4.6.4(a)
   of X.25, and it holds alike in timer recovery and in every reject mode.
   The published 2.2 has every frame out of sequence rejected, copies among
   them (4.3.2, "REJ ... Out of Sequence or Duplicate"), as Linux does.
   A REJ for a copy has the peer send again what we already have, and
   the exception it begins would hold back the REJ for the next real loss.
   A copy of a frame buffered past V(R) is inside the window, and is
   rejected as any frame out of sequence is.
2. **Window full** — cannot accept.  One RNR per busy episode, as
   LinBPQ and Linux send it and AX.25 2.2 §6.4.2.2 has a busy TNC
   ignore I frames "without reporting this condition, other than
   repeating the indication of the busy condition": the frame that
   fills the window, or the first refused while the receiver is not
   yet marked busy, sets `Busy::RX` and owes the peer its
   acknowledgment, which T2 sends as RNR rather than RR; a frame with
   P set has it at once, as the RNR with F set that answers the poll.
   Frames refused while busy are dropped without a word, and each
   P=1 among them draws one RNR F=1 (SDL C4.4c, C4.5d).  An RNR for
   every refused frame would cost up to k
   frames of airtime per burst and two RNRs for a frame with P set.
   If the one RNR is lost, the peer sends on until
   its own T1 asks.
2a. **N(S) in the ambiguous band** — a legitimate frame is at most
   k − 1 ahead of V(R) and a stale copy at most k behind, so once k
   passes half the modulus the distances `[M − k, k)` ahead of V(R)
   could be either (at mod 8 with k = 7, every one of them).  Filing
   such a frame as ahead would deliver a stale copy in a later
   frame's place, which the reordering ether showed: lines
   heard twice and others never.  It is treated as out of sequence
   and answered with REJ(V(R)) once, right either way: the sender
   goes back to V(R), and a stale copy's data is acknowledged by the
   N(R).  At k ≤ M/2 the band is empty and nothing changes; at k = 7
   and mod 8 the link is go-back-N, as AX.25 2.0 is.  A link that settled
   selective reject has k ≤ M/2, so the band is one of implicit reject.
   The exception is a link that ran implicit reject with a larger window
   until an XID settled selective reject on it: while it still holds frames
   past the smaller window, the band is reckoned from how far they
   reach.
2b. **No room for N(S)** — a frame inside the window that the peer may
   send, and that cannot be kept because the room is counted from what the
   session has read.  It draws REJ(V(R)) unless a REJ stands or a frame
   asked for by SREJ is missing ("REJ and SREJ kept apart" below).  The
   lag is our session's and no error of the peer's, so nothing is
   reported.
3. **Room for N(S)** — capture old `high`, call `insert(ns, data)`:
   - **N(S) = V(R):** the frame a REJ asked for, if one stands, so
     the reject exception clears (4.3.2.3, SDL C4.4c) and the next
     loss is rejected in its turn.  Nothing else clears it; the
     peer's REJ is about our frames, not this one.
   - **REJ mode:** if `ReceiveWindow::has_gap()` (any `None` slot
     in `[low, high)`) and no REJ stands, send REJ(`low`), which
     then stands.
   - **SREJ mode:** if `ns > old_high`, compute the newly revealed
     gap range `old_high..ns` (always contiguous, because nothing
     above `high` has ever been received).  While a REJ stands, send
     nothing.  If the range exceeds
     half the window size or 8 frames (whichever is smaller), and no
     frame asked for by SREJ is still missing, fall
     back to REJ(V(R)) — either threshold alone triggers fallback.
     Otherwise, send SREJ for each sequence in the range, or one that
     lists them all where both ends agreed to the multi-frame form.
   - When `high == low`, the window is empty: no gaps possible.

#### An SREJ that names more than one frame

An SREJ names one missing frame, in its N(R).  Figure 4.5 has a bit for
a form that names several, SREJ multiframe, which it marks as belonging
to ISO 8885 only, and the text of AX.25 2.2 never says what such a frame
looks like.  The form packetd uses is the one Direwolf sends
(`ax25_link.c`, `send_srej_frames` and `resend_for_srej`): N(R) names the first
missing frame and an information field names the others, one octet each,
with the number where N(R) sits in the control field, which is the top
three bits at modulo 8 and the top seven at modulo 128.

Where the XID exchange settled the form, a newly revealed gap of more than
one frame draws one SREJ that lists the whole gap, in order, in place of
one SREJ for each frame: three frames lost cost one S frame of two octets
more than the plain one instead of three S frames, each of which has the
channel to win.  A gap of one frame draws the plain SREJ, and a gap past
half the window or eight frames draws REJ, unless an SREJ stands.  Where the form was not
settled each missing frame has an SREJ of its own.

An SREJ has F set when its N(R) is V(R) at the moment it is built, and F
clear when its N(R) is further on, in either form.  AX.25 2.2 says two
things about the bit.  6.4.4.2 has it set on the first SREJ of an
exception and clear on those sent while one is pending, and 4.3.2.4 makes
an SREJ with the bit set acknowledge every frame before its N(R).  The two
agree exactly when N(R) is V(R): it is the first frame missing, and
everything before it has arrived, so the acknowledgment is true.  An SREJ
for a later gap names a frame with another still missing before it, and
with F set it would acknowledge a frame that never came.  Direwolf sends
by the same rule (`ax25_link.c`, `send_srej_frames`).  LinBPQ acts on an
SREJ only when F is set, and then sends N(R)'s frame alone, never reading
a list (`L2Code.c`, `SFRAME`), so the bit is also what has LinBPQ send a
lost frame when packetd asks rather than when a timer runs out.

A peer's SREJ is read, at the link's modulus, into the list of frames it
names (`srej::Selected::of`), and the link sends each again, N(R)'s
first and then the others in the order listed, once each however often
it is named.  A number that is not outstanding is passed over.  An octet
with a bit set below the number is not of this form, and nothing says
what the rest of the list then means, so only N(R)'s frame goes again,
the link thread logs the field at warn
(`Indication::SrejListUnreadable`), and T1 recovers whatever else was
missing.  At modulo 128 such an octet is how ISO HDLC's own list opens a
span of frames.  AX.25 2.2 does not define that, Direwolf neither sends
nor reads it, and packetd reads it as a list it cannot read.  A list is
read whether or not the form was negotiated, since reading one costs
nothing and an SREJ with an information field has no other meaning.

In timer recovery an SREJ with F set acknowledges what comes before its
N(R), and N(R)'s frame goes again with any the list names, and no other.
T1 starts over on them, and the link stays in recovery until a response
acknowledges everything outstanding.  Figure C4.5e of the 2017 text has it
this way: where the figure once invoked retransmission, which sends
everything from V(A), the revision marks that step as removed and pushes
the one frame onto the queue.  The figure starts T1 over for an SREJ with
F clear as well.  packetd lets T1 run on there, since such a frame
acknowledges nothing, and a peer that sent one after another would
otherwise keep the link from ever reaching N2.  T1 runs on for the same
reason when a REJ that is not the final response has frames sent again
in recovery.  Outside recovery an SREJ starts T1 over whichever way F is
set, as "T1 and T3 follow acknowledgments" above describes.

An SREJ sent before the peer heard the enquiry can cross it, and the peer
then asks for the same frame once more in its answer: Direwolf answers an
enquiry with SREJ while a frame is missing.  So the send window remembers
which outstanding frames an SREJ has had sent again since the last enquiry
went out, and an SREJ with F set in timer recovery passes over them, as
4.4.4 has it.  What it acknowledges still counts.  4.4.4 speaks of a first
SREJ with F clear, and packetd applies the rule whatever the first one's F
bit was, because the frame is on its way either way.  If that copy is lost
too, T1 runs out, the next enquiry clears the record, and the answer to it
has the frame sent again.

An SREJ's N(R) acknowledges what comes before it only when F is set; with
F clear it "does not indicate acknowledgement of I frames" (4.3.2.4), and
V(A) stays where it was.  A peer that lost frames 1 and 3 sends SREJ(1)
and SREJ(3), both with F clear.  If the second were taken to acknowledge
frame 1, that frame would leave the send window, and were its second
copy lost too, nothing could send it a third time.

#### REJ and SREJ kept apart, and the answer to a poll

A REJ has the peer send again everything from its N(R), so an SREJ sent
while the REJ stands asks for a frame that is already coming, and so does a
REJ sent while a frame asked for by SREJ is on its way.  4.3.2.4 forbids
both.  The link therefore records what it has asked for and not yet had, in
`Conditions::rejected`: nothing, a REJ, or the frames named by SREJ.  One
value holds all three, so the two cannot stand together.  A frame leaves
the record when it arrives, and an XID that settles implicit reject empties
it of selectively rejected frames, since the peer has then said it does not
read SREJ.

While a REJ stands, a newly revealed gap draws nothing, because the frames
the REJ has sent again fill it.  While a selectively rejected frame is
missing, no REJ goes: a gap too wide for SREJ is asked for by SREJ after
all, since the alternative is to leave every frame of it to a timer, and a
new frame for which there is no room draws nothing when it comes.  A peer
that keeps to its window can send such a frame, because the room is counted
from what the session has read and the peer's window from what has been
acknowledged.  The frame is not kept, and it may be the last the peer sent,
so that no later frame shows it missing.  The record of what SREJ asked for
therefore also names the frames dropped meanwhile, each until it comes
again and is kept.  When the last selectively rejected frame has arrived,
4.3.2.4 no longer holds REJ back, and if a dropped frame is still missing
then, REJ goes at V(R).  With a window of four and a session that has read
nothing, frames 0, 2, 3 and 4 draw SREJ(1), 4 being dropped, and frame 1
then draws REJ(4).  REJ rather than SREJ has the peer go back
to V(R), which it can always do and which also brings whatever it sent
after the dropped frame (urf-73c.20).

A poll heard while a frame is missing, whether it comes in an enquiry or in
an I frame, is answered with one SREJ whose N(R) is V(R) and whose F bit is
set.  4.4.4 asks for that: a station about to send a response with F set
while its SREJs are unanswered sends an SREJ with F set for the oldest of
them.  It also says what an RR would have said, that everything before V(R)
has arrived.  In the multi-frame form the SREJ lists every other missing
frame, and any SREJ still waiting in the transmit queue is withdrawn, since
the answer names what it named.  In the plain form the answer asks for
V(R)'s frame alone, and only a waiting SREJ for that frame is withdrawn.
The others keep the SREJs they drew, and the next poll asks for the oldest
still missing.  An SREJ for each would have a frame sent twice: the peer
passes over a repeated SREJ with F set by 4.4.4, and those for the later
frames have F clear (urf-73c.16).  A poll in a frame outside the window is
the exception.  The draft's figures C4.4 and C4.5 answer it with RR whatever
is missing, because such a frame may not add to a reject exception, and the
next enquiry draws the SREJ.  A busy receiver answers RNR, and one with
nothing missing, or with a REJ standing that has gone to the peer, answers
RR.

An RR in place of the SREJ costs a peer that sends again on the answer to
its poll, as LinBPQ and packetd do, everything from V(R) once more
(urf-73c.14).  The enquiry response of figure C4.7a has an SREJ go when
frames are held out of sequence and then the RR as well, and calls it an
error at modulo 8.  packetd follows the text and sends no RR, at either
modulus.

Figure C4.4c has the REJ drawn by a polled frame carry F and be the answer
to the poll, and packetd's does (`Connected::waiting_rej`).  The same holds
for a REJ that an earlier frame drew and that has not gone yet, as happens
on a DAMA slave port, where the link holds what it has to say until the
master polls it: the REJ leaves the outbox and goes as the answer with F
set.  Were it sent with F clear and an RR with F set after it, a peer in
timer recovery would send everything from V(R) twice, once for each
(urf-73c.21).  A busy receiver still answers RNR, and leaves the REJ where
it is.

`docs/packetd/formal/ax25_srej_recovery.tla` models this recovery, checked
with TLC in all three reject modes over a channel that loses and copies
frames, and in REJ mode with a window past half the modulus as well.  It
assumes that the window is at most half the modulus under selective reject.
`ax25_srej_recovery_band_repeats.cfg` shows what the larger window costs in
REJ mode: with nothing lost, frames sent again after a poll draw a REJ.
The model states that no frame leaves the send window before the
receiver has it, that an SREJ with F set is true, that a REJ and an SREJ
never stand together, that a frame dropped while an SREJ stands is
remembered only until it is asked for or comes again, that recovery ends, and that where only I frames are
lost no more of them go again by SREJ than were lost.  With N2 small it also
shows a sender giving up with nothing lost, and the same sender recovering
with `n2_restarts_on_progress` on (urf-73c.11).

#### Stale copies and the frame lifetime

The ambiguous band protects the receiver from a stale I-frame at most
k behind; nothing in a frame protects the sender from a stale
acknowledgment.  Over a channel that duplicates and delays, a copy of
an RR from the last cycle of sequence numbers can arrive with an N(R)
that has come round again inside [V(A), V(S)].  It is taken as an
acknowledgment of frames the receiver never had, the sender moves on,
and the next frame it sends has the number the receiver is
waiting for: a window's worth of data is lost, and the link goes on
as though nothing happened.  The reordering ether showed it under
load: the sender held lines 04 to 10 at V(A) 3 and V(S) 2
when a copy of an earlier RR 1 arrived, and eight lines never reached
the caller.

A sequence space this small cannot tell a stale copy from a fresh
one, so the fix bounds age instead, as TCP does with its maximum
segment lifetime.  A port whose medium may hold a copy of a frame for
a while declares how long (`frame_lifetime`, a duration such as `"2s"`): an AXIP
path, or a ring of digipeaters, rather than a radio.  A link on such a
port sends a new frame only while the frames outstanding, the window,
and the frames acknowledged within one lifetime come to less than the
modulus.  Then no stale N(R) lies inside the window, and no number the
peer's receiver could keep has a copy of an earlier use in flight: the
receiver keeps a frame up to k - 1 ahead of V(R) until the gap before
it fills, so the window counts, not only the frame being sent.
Counting only the new frame lets the simulation find a stale copy kept
ahead and handed up in a later frame's place.  `TransmitWindow` counts the
acknowledgments in two epochs of a lifetime each, turned by a lifetime
timer (`TimerId::Lifetime`) that starts with a new frame and runs while
anything is outstanding or counted, so each is forgotten no sooner
than a lifetime after it was taken; a window it holds shut opens when
the timer turns, and the link thread offers its held data again then.
The cost is throughput: at modulo 8 with a window of four, at most
three frames a lifetime once the window has cycled, so the lifetime
should be the medium's and no longer, and modulo 128 is the better
answer where both ends have it.  A port that declares none runs as before.
`docs/packetd/formal/ax25_frame_lifetime.tla` models the channel: without the
guard TLC finds the loss, and it showed the bound must be strictly
less than the modulus.

The guard is the sender's, and it protects two things: the receiver
at the other end, which then never holds a number with a copy of an
earlier use of it in flight, and its own sender, which then never
takes a stale N(R) inside its window.  Nothing at a receiver can do
it.  The only filter our receiver has is the ambiguous band
[M - k, k) (`Connected::on_i_ns`), which is empty for k <= M/2, and
a frame inside the window is kept whoever sent it.  So a link whose
ends both guard is protected both ways, and a link to a peer that
does not -- LinBPQ and Linux keep no frame lifetime -- is protected in
what we send and not in what we receive: a stale copy of the peer's
I frame can still be kept and handed up in a later frame's place.
Both ends must guard.  `ax25_frame_lifetime_unguarded.cfg` is that
peer's sender, and TLC finds the loss there.

The same age bound keeps an old call's answers out of a new one.
A U frame has no identifier either, so a DM or UA
answering a request a station gave up can complete its next call: in
`ax25_collision_stale.cfg`, the DM that refused a collided SABM(8)
turned the next XID into a SABM(8) and the UA to an abandoned SABME
completed it, one end up at 128 and the other at 8, and the first I
frame was read at the wrong width.  So a link that gives up a call
with no link made -- refused by DM or FRMR, collided, or N2 expiries
of its XID or SABM(E) -- settles for two frame lifetimes
(`Link::Settling`, the lifetime timer running for 2L): it takes nothing from
the air, a SABM(E) or XID from the far end included, since one may be
a request the peer has given up, and a call placed on it meanwhile is
held and goes when the two lifetimes run out, never refused.  The link
thread lasts while it settles, and a caller placed on it asks for the
held call (`call_if_settling`).  With it the stale and misread
configurations hold.  A port with no frame lifetime settles for
nothing, so set `frame_lifetime` on a medium that duplicates or
delays; as with the send guard, there is no default.  The wait covers
both directions: waiting only for what the far end sent, the model
found a station's own abandoned SABME, still in flight at MaxDelay 3,
bring the far end up at 128 and its UA complete the next SABM(8).
One lifetime is not enough.  A request sent at t0
can reach the far end as late as t0 + L and be answered then, and
the answer can live until nearly t0 + 2L; a station that gives up at
g with g - t0 < L, as the early give-ups on a DM or a different
SABM(E) do, would end a one-lifetime settle at g + L with the answer
still in flight.  The model said otherwise only because its settle
waited for empty air, frames sent after the give-up included, which
no timer can know.  Bounded by time instead, a settle ending once
nothing sent before the give-up is in flight,
`ax25_collision_stale_one_lifetime.cfg` finds exactly that at
MaxDelay 3: a SABME in flight when its sender gives up at N2 is
answered UA after it, the settle ends, and the UA completes the next
call at the wrong modulus.  Two lifetimes, the second marking what
the first left in flight, hold at MaxDelay 2 and 3, as the SABM(E)
copy record already waits two.  A
tentative SABME given up with no link settles like any
other call; one refused falls to SABM after T1 rather than to
Disconnected, and the model finds no harm there at MaxDelay 3.  The
model's channel copies frames as well as losing and delaying them:
a copy is as old as its frame and dies with it, and
with the hold `AgreeOnModulus` holds (`ax25_collision_copies.cfg`);
without it a copy of an answer to the call given up completes the
next (`ax25_collision_copies_unheld.cfg`).  The operator's version
settings meet in `ax25_collision_auto_v22.cfg`, `_v22.cfg`,
`_v20plus.cfg` and `_v20plus_v20.cfg`, and `_v22_stale.cfg` lets a
frame outlive one T1 expiry between two V22 stations, whose DM to an
XID and XID give-ups are new ways into the settle; all hold.
`ax25_negotiation` states that a V20Plus station
never sends an XID (`V20PlusAsksNothing`).

A copy of the SABM(E) that
brought a link up is answered again and does not start it over, for
two turns of the lifetime timer.  So is a SABM(E) of the
link's own kind that reaches a link its peer's UA brought up, for as
long after the UA.  When both ends call at once the peer's own SABM(E)
is on the way too, and a medium that reorders frames can deliver it
after the UA and the peer's first I frame.  Taken for a new request, it
would start this end over while the peer went on with the numbers it
had.  The caller's XID, which reaches an answering station right after
its UA and resizes the windows, leaves that record and the
acknowledgments counted with it: the medium holds the same copies
whatever window was settled.  Whatever the port, a
SABM(E) of the link's own kind before the peer's first I or
supervisory frame is the peer asking again because the UA was lost,
as LinBPQ takes it (L2Code.c, a SABM on an existing session, case 4):
it is answered again and nothing is reset, the peer having
acknowledged and sent nothing.  LinBPQ counts only an I
frame, and that is too few: a peer that took our data, acknowledged
it on arrival and was then told FRMR before its RR went out asked for
the link again, had its SABM answered as a copy, and heard our data
twice on the new link.  An RR counts too.  LinBPQ
does not count it: it sets `SESSACTIVE` only on an I frame (L2Code.c,
`SDIFRM`, line 2547) and repeats the UA to a SABM while that is clear
(lines 1283-1287), so a LinBPQ far end asked for the link again before
it has had an I frame of ours keeps its numbers, and sends again what
we had taken, which the session would hear twice.  An RR sent ahead
of the SABM(E) does not reach LinBPQ's rule, and reaches no rule
at all when it is lost.  So a link asked for again after an FRMR
asks with SABM(E) only once the peer has acknowledged an I frame of
ours, and otherwise releases the link with DISC and calls again, as
the FRMR paragraph above has it; no station keeps its numbers across
a DISC.  `link/tests.rs` has the peer that hears only the unnumbered
frames, and the model has the rule as
`AskedAgainOnlyWhenAcknowledged`, which
`ax25_connected_frmr_unacknowledged.cfg`, asking at once, violates.
`ax25_collision.tla` checks the rule
as `NoStaleReset`, which fails without it
(`ax25_collision_copies_reset.cfg`).  What a later reset does to
copies from before it is not covered: the counts start again with the
windows.

In its own FRMR state LinBPQ was worse: it checks a SABM on an up link
(line 1249) before its FRMR
state (line 1995): it answers UA, stays in that state and FRMRs our
next I frame, and a link that asked for itself again on every FRMR
would loop.  The DISC that now goes to a peer that has taken nothing
of ours clears that state.  A link asked for again, by
SABM(E) or by DISC and a new call, and brought up by the peer's UA or
by its own SABM(E) crossing ours (`Asking::bound`), still remembers it
(`Asking::asked_again`, `Taken::NothingSinceAskedAgain`) until the peer
acknowledges an I frame of ours on it, and an FRMR before then gives
it up, as N2 expiries would: DISC goes, the session hears error K and
then that the link failed (`Indication::Failed`, closed as a link
failure), and nothing asks for it again.  A peer that is simply
refusing a frame it cannot read takes the next one, and never sees
the bound.  `ax25_connected.tla` has it as `ReestablishBounded`, which
`ax25_connected_frmr_loops.cfg`, without the bound, violates.

#### Session consumption

The link thread calls `take_rx_data()` to pull deliverable frames:

- Returns `Some((pid, data, effects))` if `buf[0]` is occupied,
  advancing `low` and freeing a slot.  The `effects` restart T2 for
  the acknowledgment now owed, and may hold the RR that reopens a
  busy condition this drain cleared, so the caller must process them.
- Returns `None` if the head slot is empty (gap or window empty).

**The link thread pushes; the session does not pull.**  This is a
change from an earlier draft of this document, which had the session
issue a read that the link thread held on a oneshot until data
arrived.  Pushing is what `src/session.rs` does, and the reason is
that a session lives in another process across a streaming interface
([packet-api.md](packet-api.md)): a request per frame
would cost a round trip per frame, and the link thread would still
have to hold the pending read, so the oneshot bought nothing that the
channel's capacity does not already provide.

The link thread drains in Connected and in TimerRecovery alike, as
the model's `SessionConsumes` does: recovery is about the peer
answering our poll, and what it sent before is the session's.  A
session's writes wait for Connected, as the model's `SendData` does.

The link thread drains **only while the session's channel has room**,
which is what makes the flow control below work.  It never blocks on
that channel — it also runs the link's timers — so it asks for a slot
first and leaves the rest in the receive window.  One message is owed
whatever the session does: `Closed`, the last thing a link says.  It
does not go through the channel, which a session that has stopped
reading may have filled.  A link that ends gives the session, in one
piece and without waiting, everything it had no room for, in order, and
`Closed` after it; the session reads what is in the channel first and
then that.  The frames the receive window held were acknowledged, so
they are part of it, whichever end took the link down, and so is a
reset or a loss that was still waiting: a session never reads a close
without having been told of every reset before it (the model's
ResetHeard).  The link's thread is then
done, and a far end that calls again makes a new link, whatever the old
session has still to read.

What a session reads are packets, whole.  On an AX.25 link, segments
are put back together and a compressed batch is inflated before the
session sees either; on a circuit or a ROSE call,
`served::Served` joins the pieces that more-follows or the M bit marks,
up to 32,639 bytes, the largest packet packetd sends on either.  The Q
bit is the packet's: a ROSE call's qualified packets are told apart from
its data, and a piece whose Q bit differs from those before it does not
belong with them.  Pieces that cannot make a whole were acknowledged
and are gone, so the session is told once that they were `Lost`: a
packet that runs past the largest, the rest of which is passed over; a
piece that does not fit what came before it; and a packet that a reset
or the end of the link, circuit or call cut short, which is said before
the reset or the close is.

A session ends its link in one of two ways.  Disconnecting is orderly:
it waits its turn behind what the session wrote, the link goes down
once the far end has acknowledged all of that, and the session goes on
reading until it does.  The wait is bounded under each of the
protocols, and a far end that takes nothing more ends it as one that
never answers does, with `Timeout`.  Aborting does not wait its turn: what is
queued or unacknowledged is dropped, the far end is told at once, by
DISC, a NET/ROM disconnect request or a ROSE CLEAR REQUEST with the
cause the session gives, and the session is closed without waiting for
the answer, after what had already come for it.  A circuit on a link
that something else still uses, whether it carries text or a client's own
PID, ends either way without a DISC, and what the transmit window had
already taken of it still goes.  One that disconnects is closed once the
far end has acknowledged what it wrote, and reads until then.  If it is
the last circuit on the link and neither NET/ROM nor ROSE uses the link,
DISC goes when everything sent on the link has been acknowledged, and the
circuit is closed when the far end answers.  When the last circuit on a
link is aborted, DISC goes at once, unless a circuit or a network layer
that finished before it is still owed the acknowledgment of what it
wrote; then DISC waits for that.

These rules are the same for every user of a link: a text session, a
circuit under a client's PID, and the end that NET/ROM or ROSE has.  A
user that drops its end without a word is one that asked to disconnect.
What it wrote is still sent, and DISC waits until that is acknowledged
(urf-knn.68.432).  What arrives meanwhile for a session or circuit that
has gone is dropped, so it holds up nobody else on the link
(urf-knn.68.434).  An abort closes only the user that asked for it.  A
network layer that has finished with the link but still has its end hears
`Closed` when the far end has answered the DISC (urf-knn.68.435).

What a session asks of its link waits in a queue until the link takes
it.  A write needs one of eight places in that queue
(`session::DOWN_CAPACITY`), which is how a session that writes faster
than its link sends is made to wait.  A disconnect needs no place.  It
comes after the writes that were asked before it, but asking for it
always succeeds at once, however many writes are waiting.  That it was
asked is known at once as well, before the writes ahead of it have been
taken (`Attachment::leaving`), since a far end that takes nothing may be
what keeps them waiting, and the bound on the wait has to run all the
same.  A session that has gone counts as having asked.  NET/ROM, ROSE
and the loopback read at once what a session that is leaving still has
queued, instead of as the circuit has room for it, so that the goodbye
begins (`Serving::requests`).  The router and
the ROSE thread depend on this.  Both ask for disconnects from the loop
that serves all their neighbors, and when a user's link is spliced to a
ROSE call, the ROSE thread is also the one that takes requests from the
call's queue, so if it waited for a place there it would wait forever.

`Closed` says which way the link went and who ended it.  `Normal` is the
far end's DISC or DISCONNECT REQUEST, or a call it refused with DM, and
`Local` is a disconnect of this end's that has finished.  `NoLink` is a DM
on a link that was up.  `Reset` is a SABME this end does not speak or a
NET/ROM reset of a circuit that was up; `FrameReject` is an FRMR the link
was given up on; `Timeout` is N2 tries unanswered; `NoRoute` is a circuit or
call with no way to its destination, or a link whose modem has none to the
next station; and `Idle` is a link,
circuit or call taken down for being idle, however the far end then
answers.  `LinkFailure` is the loss of the port or of the link beneath, and
of a link disconnected because its modem came back without it
(urf-knn.68.515).  On a ROSE call `Cleared` carries the cause and
diagnostic, whether the CLEAR REQUEST was this end's, as it is when the
session hangs up or when a far end that ignores RNR is cleared for
congestion, and where the call failed when the far end's facilities say so.
On a link that carries on, `Reset` tells the peer's SABM(E) apart from an
FRMR that this end recovered from by asking for the link again.

**A session hears how its call is going.**  Before `Connected`, a link,
a circuit or a ROSE call tells its session what happens on the way, as
`Progress`.  An AX.25 link reports each SABM or SABME it sends, with
its number and the most there can be under N2 and the tries the call
was given; what an XID exchange settled, or the v2.0 values where none
was answered; and each digipeater of its path heard repeating the
request, which the switch recognizes as a frame of this station's own
come back and hands to the link that sent it.  A NET/ROM circuit
reports each CONNECT REQUEST, and it and a ROSE call report the first
neighbor whose link carries them, when that link comes up or at once
if it is up already.  A ROSE call also reports each CALL REQUEST, with
the neighbor it goes to and its channel, before it reports that
neighbor's link, and a call sent to its next alternative reports the new
neighbor and channel.  Progress is a report about now.  It is dropped where the
session has not read what came before it, and it never takes the last
free slot, so a session that reads no progress is still told
`Connected`.

`Connected` says what was established, in the terms of the layer that
established it: an AX.25 link's modulus, window, N1, compression,
whether it segments, and largest packet, which is what 128 segments
carry at modulo 128 on a link that segments and N1 otherwise; a NET/ROM circuit's window, as accepted, and first
neighbor; a ROSE call's channel and first neighbor.  A call over the
loopback established nothing of the kind, and says so.

#### Flow control

- **Window full** → `own_busy = true`, and T2 sends one RNR to the
  peer (or the answer to its poll is RNR F=1).
- **Session drains, space opens** → `own_busy = false`, send RR to
  resume flow.

The chain from a slow application to a quiet peer is therefore:
session stops reading → its channel fills → the link thread stops
draining → the receive window fills → `own_busy` → RNR → the peer
stops.  Every link in that chain is a bounded buffer, and what can
be queued between the application and the radio is their sum: the
gRPC stream window the application offers, the session channel, and
the receive window.  Note that the session channel's capacity must
be crossed *before* the receive window's for RNR to fire at all: a
generous channel would absorb everything the window could hold and
the busy condition would never arise.
- The peer's T1 timer provides retransmission as a backstop; SREJ
  accelerates gap recovery but is not required for correctness.

The transmit direction is the same chain run the other way, and it has
the same rule: nothing between the application and the radio queues on
the link's behalf.  The link thread holds at most one write, or one
compressed batch, from each of the link's users, and takes the next
request from a user only when it holds nothing that user wrote
(`LinkThread::requests_of`); a full window
therefore fills the session's request channel, the task pumping the
request stream waits on that channel, the stream window the daemon
offers (`api::service::STREAM_WINDOW`, 16 KiB per circuit) fills, and gRPC's flow
control stops the client.  The peer's acknowledgment opens the window,
the held pieces go out, and the chain moves again.  A client can have
at most the stream window, one message in the pump, the request
channel, the held write, and the transmit window ahead of the
radio.  The writes the link thread holds go to the transmit window in
the order it took them.  Because each user's requests wait only for that
user's own writes, a circuit that has nothing of its own waiting can
still disconnect, or change a setting, while the peer is busy and
another circuit's write is held (urf-knn.68.386).

The connection window stays at hyper's default: it is shared by
every circuit on the connection, and sizing it to one circuit's window
would let one stalled circuit stop the rest.

The receive window belongs in the protocol crate.  It is pure data —
no blocking, no I/O.  Blocking/waking semantics live in the daemon's
per-link thread.

### DataPayload Enum

**Future**: delivered data will be discriminated by protocol, making
the PID implicit in the type rather than a raw value.  Not yet
implemented.

Note that no indication holds it either: there is no `Data`
indication to hold, since received data never leaves that way.  It
leaves through `take_rx_data`, which returns the `Pid` with the bytes,
and `src/session.rs` delivers that pair to the session.  Demultiplexing
by protocol is a matter of routing on that `Pid`, and today there is
one consumer per link to route to.

```rust
pub enum DataPayload {
    Netrom(Bytes),              // PID=0xCF
    Text(Bytes),                // PID=0xF0
    Rose(Bytes),                // PID=0x01
    Arp(Bytes),                 // PID=0xCD
    Ip(Bytes),                  // PID=0xCC
    Other { pid: Pid, data: Bytes },
}
```

`Indication::Data(DataPayload)` holds this.  The link thread routes by
variant, not by inspecting a raw PID byte.

### Switch Architecture

The switch is the central routing entity.  It is a shared data
structure (`switch::Handle`) held by all port and link threads, not a
single-threaded bottleneck.  Ports are thin I/O wrappers; all
classification, digipeat, bridge, and link dispatch happens through
the switch.

```
Modem A ←→ Port A ←→          ←→ Link Thread (N7LEM ↔ NJ7P)
                      Switch   ←→ Link Thread (VK3RR ↔ NJ7P)
Modem B ←→ Port B ←→          ←→ ...
```

#### Port Mac Abstraction

Each port presents a `port::Mac` to the upper layers — the port's
typed interface, like a hardware MAC sublayer between PHY and LLC.
The port owns its Mac and shares it with the switch via `Arc<Mac>`.
Upper layers interact with ports by calling methods on the Mac, not
by sending on channels directly.  The channel implementation is hidden.

```rust
// port.rs
struct Mac {
    name: String,              // human-readable (for logging)
    local_id: station::Id,
    hamaddrs: Vec<HamAddr>,
    digipeat_ids: Vec<station::Id>,
    default_params: NegotiatedParams,
    baud_rate: NonZeroU32,
    kill_timeout: Option<Duration>, // no data this long: DISC once no network layer uses the link; none, never
    peer_overrides: BTreeMap<station::Id, VersionOverride>,
    tx: Sender<Bytes>,         // hidden behind transmit()
}
```

**Construction:** `Mac::from_config(&PortConfig, node_id, hamaddrs,
peer_overrides, tx)` derives identity and link params from config.
The link params are `NegotiatedParams::from(config.ax25.link)`, the
`Configured` value the file was parsed into, so a port hands every
link the same value the operator wrote rather than a list of its
fields.
Port callsign overrides node_id when present.

**Methods:** `transmit(Bytes)`, `name()`, `local_id()`,
`digipeat_ids()`, `hamaddrs()`, `default_params()`, `baud_rate()`,
`kill_timeout()`, `peer_overrides()`.

**Ownership:** Port constructs Mac from its config, wraps in
`Arc<Mac>`, keeps a reference, and gives one to the switch at
registration.  Port reads identity from `self.mac` — it has no
duplicate identity fields.

Ports are identified by `port::Num`, the port's place in the
configuration file (see `config`), not by name strings.  Names are for
logs and `Ports`; routing uses the number.

#### switch::Handle

**`switch::Handle`** (Clone, shared by all threads):
- `links: Arc<RwLock<Table>>` — read-heavy, write-rare.
  `lookup_link` clones the sender and releases the lock before the
  caller sends.  The table has at most one `Entry` for a `LinkKey`,
  and the entry is one of three things.  `Link` is a link, whichever
  end placed it.  `AwaitsCall` is a link that has answered a peer's XID
  for a text service, and whose peer has yet to call.  `Held` is a call
  that rings while its listener decides, and has with it the link that
  has answered the caller's XID, if there is one.  That is an
  `AwaitsCall` link to which the caller's SABM(E) then came, or one
  opened for an XID that the caller sent after its SABM(E).

  A link is placed, whether for a session, the router, ROSE or FlexNet, only
  where there is no entry, or by joining the `Link` or `AwaitsCall` that
  is there.  Where a call is held, placing one fails with
  `CallRefused::AlreadyLinked`.  The far end is already setting up the
  one link that the two stations may have, and whether it comes up is
  for the listener to say, so the network layers ask again later, as
  they do after any link they could not place.  Accepting a held call
  puts its link in its place without letting go of the lock, so nothing
  can be placed between the two.  Refusing it, or the caller's DISC,
  leaves the link that was with it, if any, and otherwise nothing.  A
  link that ends while a call is held on it leaves the call ringing, and
  the call gets a new link if it is accepted.  Held calls do not count
  toward the limit on links.
  `LinkKey` is the link's port and its `remote` and `local`
  addresses, and `local` is the address the caller dialled: the
  port's callsign, the NET/ROM node's, the ROSE node's, one of the
  port's digipeat aliases, or one a session listens at.
  The link answers as that address, the listener filter is asked
  about it, and `Established` names it, so a service reached through
  an alias is reached as the alias.
- `ports: Arc<BTreeMap<port::Num, Arc<port::Mac>>>` — frozen at
  startup, no lock needed.
- `all_ids` — every address this station repeats frames as (each port's
  callsign and digipeat aliases).
- `answers_to` — whether a port answers to an address.  A port answers to
  the addresses it repeats as, to the NET/ROM node's, to the ROSE node's
  and to those a session listens at there.  It decides that a frame is
  for us, and what `identity` proves.
- `listeners: Listeners` — the table the session server registers
  into (`listener`), and the one place a listener's address and ports
  live; the server keeps only which client owns
  which id.  A listener answers an `Address`: a `Station`, a
  `Callsign` with any SSID, or a ROSE address with the callsign called
  there or alone, on `Ports` (`Only` a set, or `Every`).
  Asked before a call is answered whether anyone listens for the
  address dialled, so a call nobody serves is refused, not connected
  to a node with nothing to say; offered the call while it is held.  A
  call is offered to the most specific: one that names the SSID before
  one that leaves it open, a ROSE callsign before the ROSE address
  alone, and then one that names the port before one on every port.
  What is offered waits in the listener's `Arrivals`,
  which the endpoint's task reads, and which enforces the backlog.
- `mgmt: Sender<Command>` — private; callers use typed methods.  The
  switch makes the queue of commands with its first handle, and gives
  management the other end.  Sending a command never waits, and fails
  only once management has ended.  A bounded queue could give neither a
  request for a link nor a `LinkDown` a safe answer when it was full:
  a lost `LinkDown` leaves management with a thread that it never joins,
  and waiting for room is not possible for a caller on the runtime or for
  management itself, which drops the guard of a link whose thread did not
  start.  The table of links limits the queue instead.  A `NewLink`
  waits with its entry in the table, so no more of them wait than the
  node may have links, and a `LinkDown` is sent once for each link made.
  Until management has started more threads, only the links that already
  have one can end, so the messages waiting stay within a small multiple
  of `max_links`.  `ModemReconnected` is sent once each time a modem
  comes back.

**Typed methods** (callers never construct `Command` variants):
- `request_new_link(born)` — asks management for the link's thread.  A
  request made after management has ended is logged and dropped, and the
  link's entry goes with it, so that the station can call and be called
  again.
- `registered(key)` — the link's place in the link table.  The switch
  makes it as it inserts the entry, and it travels in `Born` to the
  link's thread, so whichever of them is dropped removes the entry: a
  request that was not queued, a thread that did not start, or a link
  that has ended.  Dropping it queues `LinkDown` and then removes the
  entry, so that the `NewLink` of a link made next between the same
  stations is handled after it.  It takes the lock of the link table, so
  nothing drops it while holding that lock.  A link drops it as it ends
  and before it tells its session or a network layer, so that any of
  them may call the station again at once.
- `shutdown()`
- `transmit_on_port(port_id, bytes)` — looks up `Arc<Mac>`, calls
  `mac.transmit()`.
- `mac(port_id)` — returns `Option<&Arc<Mac>>`.
- `identity(id, port)` — `id` as one of this station's addresses on
  `port`, or `None` when that port does not answer to it.
- `dial(key, via, mode, settings)` — builds the outbound link, on
  the port its key names, or says why not:
  `CallRefused::AlreadyLinked`, `AtCapacity` or `Stopping`.  `local`
  need not be an address of the port: a call placed for an operator is
  from the operator's own callsign, as LinBPQ places a node user's
  downlink, and the link held for it is what the answers reach.

All transmit goes through the switch — `handle.transmit_on_port(id,
bytes)` is the single interception point for metrics, MHEARD,
multicast, bridge forwarding, and future features.

**Port thread** is a thin I/O wrapper.
It receives raw bytes from the modem and calls
`switch.route_frame_at(port_id, raw, now)`, with the time it heard
the frame.  It also receives encoded
frames from the switch (via the Mac's transmit channel) and
forwards them to the modem, or holds them while one of its links is under
a DAMA master (see DAMA slave, below).

**Frame routing** (`handle.route_frame_at(port_id, raw, now)`):
1. `classify(raw)` → AX.25, parsed to its addresses, or ARNGLL.
2. AX.25 path:
   a. **Digipeat**: `route_ax25` has `Handle::repeat` call
      `frame.digipeat(all_ids)` until it answers `None`, when the next
      hop is one the port that heard the frame repeats as.  That marks
      all consecutive hops that belong to any of our ports without
      intermediate RF transmission.  The port that heard the frame
      says whether it is repeated at all (`digipeat`, LinBPQ's
      DIGIFLAG, and AX.25 2.2 C3.2's user parameter): every frame,
      UI frames only, or none, in which case no hop is marked and a
      frame through us is not repeated (a ROSE user's call through
      our hop is still answered; see User access).

      A hop that something here claims is never marked, and both
      `repeat` and the n-N pass stop at it (`Handle::claimed`).  The
      claims are tried in order on the next unrepeated hop.  First, a
      link on the hearing port between the frame's source and
      destination whose route has that hop as its last repeated one
      takes the frame, unless it is a UI frame; that is how the answers
      to a call placed through a client's digipeater endpoint, and to
      ROSE's call to a user, reach their links, and the link entry keeps
      the hop for this test (`LinkEntry::last_repeated`).  A call still
      ringing through that hop takes the frame in the same way, its
      entry keeping the hop too (`Holding::last_repeated`), and
      `dispatch_to_link` then treats it as it treats a frame from the
      caller of a station endpoint (step c).  A SABM(E) is left to the
      claims below when the link has only answered an XID, because it is
      a call that has yet to ring.  Then a
      SABM or SABME whose next hop is the address of a digipeater
      endpoint listening on the port is held and rung there
      (`hold_for_digipeater`, packet-api.md DG2 and DG4), with the
      digipeaters before the hop as the path back and those after it,
      reversed, as `behind`.  Hops of this station's own directly
      before the endpoint's are left out of the path back, since
      nothing would repeat a frame for them (packetd hears none of
      its own transmissions); `ours_from` finds where they begin, for
      these calls, for ROSE users' and for those through the FlexNet node alike.
      Then comes ROSE user access, and last the FlexNet node, which takes
      any frame whose next hop is in its range on a port that runs FlexNet
      ("Connections taken here" in [flexnet.md](flexnet.md)).  A digipeater
      call that is accepted opens its link with `Opened::Access`, as
      `answer_user` opens a user's: the route marks `behind`, the
      endpoint's address and this station's hops before it as repeated
      and leaves the path back still to repeat, so the link addresses every frame it sends that way, and
      a call that is refused or goes unanswered is refused along the
      same route.  A call placed from a digipeater endpoint
      (`dial_along`) is `Opened::Outbound` with a route of the same
      shape, and it fails as already linked rather than ride a link
      the station has between its two ends.
   b. If digipeated and the frame is not for us: retransmit on the
      ports `switched_toward` gives.  A UI frame in which no hop of ours
      was marked may instead pass the hearing port's n-N aliases (n-N
      aliases, above), and leaves in the same way.
   c. If the port that heard the frame answers to `dst_id`, or the frame
      is for a link this station holds on that port, and the path is
      fully traversed (`path_complete`): `dispatch_to_link` with the
      key of a link on that port.  The held link is how the answers to a call
      placed for an operator arrive, since the operator's callsign is
      not one of ours; a SABM to it with no link is nobody's.  A UI
      frame without P is done with here, its data already delivered.  An
      existing link gets any other frame, a polled UI frame among them,
      and reads its control field under the link's modulus.
      Otherwise only a SABM or SABME may build a link,
      and only when the link would take it (the version rule) and
      something above it is in service on the station ID dialled.  A
      link is the transport for whatever runs over it, so that is the
      question the link layer asks: either a text service, which a
      client binds an endpoint for, or the network layer -- NET/ROM,
      INP3, ROSE -- which this node runs on the NET/ROM node's address
      and the ROSE node's, and which a neighbor reaches by opening a link
      to either.  The link
      thread is built with `Opened::Inbound`, the SABM waiting in its
      queue and no session yet; the way the request came is the way
      the link's frames go back, digipeaters and all, in reverse.  If
      the request came last through digipeat addresses of this
      station's own, those go into the way back marked as repeated,
      since nothing would repeat a frame for them (`way_back`).  The
      answer to a frame no link takes goes back the same way.

      When both are in service on the ID dialled, one of those
      callsigns with a text service listening there too, the caller
      decides, as it does for LinBPQ, which sends its connect text to
      any caller but a node it knows: a neighbor's link is the
      network layer's, and anyone else's the text service's.  The
      switch knows the neighbors ROSE's routes name, from startup,
      and those the router's table holds, which the router tells it
      as it is built, before its thread starts, and whenever they
      change (`neighbors_are`); a route added to a running
      router is not answered until the switch knows its neighbor.  A
      router stopped for a new
      identity takes its neighbors with it: the switch knows none
      until the next router is built.

      A SABM for a text service is held unanswered and offered to it,
      and the link is built when the call is answered.  Until then the
      station has not answered the caller, and `dispatch_to_link` keeps
      a caller whose call is held apart from one with no link
      (`Caller`).  A DM with F set would tell the caller that its call
      was refused (figures C4.2 and C4.6), so an RR, an I frame or a
      polled UI frame draws nothing (`dispatch_while_held`), and a
      SABM(E) sent again is the call that is ringing already.  Three
      frames are answered.  A DISC abandons the call and is answered as
      it would be without one.  A TEST command belongs to no link and is
      answered at once.  An XID command is answered by a link opened for
      it, as it is before a call; the held call keeps that link and is
      given it when accepted, so what the XID agreed holds on the
      connection.  A held call
      that is refused, goes unanswered, or is answered when there is no
      room for another link, is refused with DM by the way the link
      would have gone, back through the caller's digipeaters in
      reverse (the `route` of its `Origin`).  A link the
      network layer admitted is nobody's until FlexNet, whose
      neighbor's link it may be, takes it as it comes up or its first frame says
      whose: a neighbor's NET/ROM goes to the tap, and text on it asks
      the listeners then.  Text with nobody to take it is dropped and
      counted (DP6).  Anything else is answered by
      `Link::answer_disconnected`.
   d. Self-test case (dst is us, we are also a digipeater in the
      path): deliver without retransmitting.

   A station between two radios, or between two point-to-point links,
   puts its two ports on one switch: what it hears on one for a station
   on the other it repeats on the other, and the reverse path comes back
   the same way.

   A frame whose next station is not one this station answers to on the
   port that heard it (`takes_ax25`) is not routed by a to d.  The
   switch sends it on, as described for ARNGLL below, and this station
   takes from it only a NODES broadcast and the copy of a request that a
   digipeater of one of its links has repeated.
3. ARNGLL path: `Heard::of(info, payload, raw)`.  An Ack goes to the sender
   that awaits it.  A frame toward this station as its relay →
   `TowardRelay::sent_on` → transmit on port.
   A frame that asks for an acknowledgment is sent on by the task
   `arngll::relay`, which awaits the Ack.  A frame for this station is
   delivered, and its `Arrived::ack` → transmit on port.

   A frame of either protocol is first shown to the switch of the port
   that heard it (`Handle::switch_onward`).  An ARNGLL frame
   that is not of the port's network goes no further there; an Ack
   carries no network number and is not held to this.  Otherwise the
   switch learns from the frame (`switched::Ports::learn`), and when its
   next station is not this one, `switched::Ports::onward` says which
   ports it goes to.  A station that a port binds is always at that port
   (`switched::Ports::binding`).  The frame is sent there unaltered, in each port's default
   mode, but an ARNGLL frame always as plain HDLC.  The state is one
   `switched::Ports` for each switch, behind a lock that its ports share.
   [packet-switch.md](packet-switch.md) has the rules.

   Behind the same lock is the spanning tree of a switch that has one,
   `switched::tree::Tree`, which has no clock and does no I/O.  A frame that
   may be a hello goes to `Handle::hear_command_to_all` before the steps
   above, because a frame with security can be opened only once.  Each port's
   thread wakes when the next hello is due, one `HELLO_TIME` after the last,
   and the first of them to ask ends the hello time and says the hellos of
   all the switch's ports (`Handle::say_due_hellos`).  After every change the
   tree tells `switched::Ports` which ports take part.

   A frame on its way to a port's thread says how long it may wait there
   (`port::Waits`).  The thread drops one that has waited too long when it
   would give it to the modem, and counts it for `switched_too_late`, or
   for `hello_too_late` when it is a hello.  The modem adapter gives the
   modem what is left of the time.  A hello also carries a flag,
   `port::WentOut`, which the modem adapter sets when the modem answers
   that it sent the frame, and which the tree reads when the hello time
   ends.

**DAMA slave.**  On some European channels a DAMA master
coordinates every transmission: a station sends only in the turn a poll
gives it, which is how those channels stay collision-free.  A port block
has a `dama_slave` block, and its links run standard AX.25 until a master
speaks on one: a master's frames say so by clearing the low reserved bit
of their source SSID byte (`Frame::from_dama_master`, Linux's
`AX25_DAMA_FLAG`).  From then on the port sends nothing until
a poll, a command frame with P set, comes from the master on this link
or on another of the port's; the turn sends the answer first, then what
the master has not acknowledged, from V(A) in N(S) order, then the new
data, as Linux's `ax25_ds_enquiry_response` requeues the unacknowledged
frames ahead of what is still to go.  To a peer that
said RNR a turn sends the answer alone, as Linux requeues nothing while
`AX25_COND_PEER_RX_BUSY` is set, and while the link is in use such a
turn starts the count of unanswered turns over, as an RNR that answers
our own poll starts the retry count over.  Linux's `ax25_ds_t1_timeout`
counts it where frames are unacknowledged.  While a disconnect is
pending every such turn counts, and after N2 of them the link ends as an
extended peer busy (error U), as AX.25 2.2 ends one.
T1 says nothing under a master, the poll being what sends again; T2
still builds the acknowledgment it owes, which waits for a turn; and T3
expiring means the master has gone silent, so the link ends, as it does
after N2 turns in which the master acknowledged nothing.

A link that T1 or T3 put in timer recovery before the master's first
frame leaves it for Connected when that frame arrives
(`Link::mastered`), before the frame is handled.  Under a
master there is no timer recovery: T1 and T3 cannot start it, and the
poll does its work, sending again from V(A) what the master has not
acknowledged.  Left in recovery, the link refused all data and took
the master's polls, which are commands, as no end to it, until N2
polls gave up on the link.  Linux's DAMA slave has the same shape:
`ax25_ds_frame_in` and `ax25_ds_t1_timeout` know states 1 to 3 and
no state 4, and `ax25_ds_enquiry_response` requeues what is
unacknowledged on each poll.  Its switch from the standard machine
does not handle a link already in state 4, whose frames then match
no state and are dropped.  The master starts with its full N2 polls,
the count of unanswered polls starting at zero.  The retry count,
the round trip being timed and the T1 left running from recovery
stay as they were: under a master nothing reads them, T1 expiring
being ignored and nothing being timed.  Neither AX.25 2.2, which
leaves the reserved address bits to agreement, nor LinBPQ, which
has no DAMA slave, says anything about this case.

A link released under a master (AwaitingRelease, Linux's state 2)
has no window, but it holds its DISC all the same: the disconnect
request sends nothing and leaves T3 watching the master, and each
turn, the master's poll on this link or on another of the port's,
does what T1 would, sending the DISC and counting toward N2,
after which the link gives up with error H
(`Link::take_turn`).  Linux's release sends no
DISC under a master either, its `ax25_ds_enquiry_response` calls
`ax25_ds_t1_timeout` for a link in state 2 on every poll, and its
state 2 answers the master's poll on the link with DISC.

A link is under a master only while it is up or being released, which is
while the master polls it.  A link that the master ends, that gives up, or
that the master sends an FRMR on is no longer under it.  In the last case
the link asks for the connection again, with a SABM that T1 repeats as
it does for any call, and the master's UA puts it back under the master.
T1 has to run then, because no poll comes on a link the master does not
have.

The link state machine holds all of this behind `LinkContext::dama`.
`Link::handle` takes each event, and under a master sends nothing for it
that can wait for the turn.  What a transition sends as the link goes
down, as the UA to a DISC, is in its effects.  `Link::take_turn` sends
what the turn has.  The switch tells a port's other
links when a master polls one of them (`Handle::polled`,
`Inbox::polled`), the master polling the station and not the link.  The
poll has a one-deep channel of its own, as the carrier wake has: on the
control channel, one not yet taken cost the link a `Disconnect` sent
after it (urf-knn.64).
Nothing packetd sends ever claims to be a master's, there being no DAMA
master here.

The answer to a polled UI frame on a link is the link's and is held
like any other: a master's polled UI frame is a poll and grants a turn,
which the RR or RNR begins, and another station's is answered in the
next turn.  The answer to a TEST command and a DM to a station with no
link are the station's and not a link's.  When they answer a master's
command that has P set, that command is the station's turn and they go in
it (`port::Mac::take_turn`).  Otherwise the port holds them for the next
turn with everything else.

While any link of a port is under a master, the port holds every frame
it is handed, whichever link or station it is for.  A master's other
stations cannot be relied on to hear us, and we cannot be relied on to hear
them, so on such a channel carrier sense does not prevent a collision.  A
turn goes to the port as one piece (`dama::Turn`).  The port sends the
answer, then what it held, then the link's I frames, and asks the modem to
skip its random wait for all of them.  When the last link under a master is
gone, the port sends what it holds by carrier sense.  [dama.md](dama.md)
says what a master expects, how the link, the port and the modem share the
work, and what the model of the port checks
(`docs/packetd/formal/dama_port.tla`).

**Loop prevention**:
- AX.25: H-bit mechanism — `digipeat()` only marks unrepeated hops.
  Once set, a hop is never re-consumed.
- ARNGLL: Direction bit — `relay()` only acts on `Inbound`.  After
  flipping to `Outbound`, the frame is not re-relayed.

**Link thread** owns its state machine, context, timers, receive
window, and the writes the transmit window has not taken.  Holds a
`switch::Handle` and its `port::Num` (not the `Arc<Mac>` directly —
all transmit routes through the switch).  Built by the management
thread from `NewLink { key, port, frame_rx, link_params, origin,
session }`: with `Opened::Inbound` it answers the SABM waiting in its
queue; with `Opened::Outbound` it calls, and the session hears
`Connected` or `Closed`.  Runs in its own OS thread with
`crossbeam::select!`:

```
crossbeam::select! {
    recv(from_switch) -> frame => {
        // frame → state machine → effects
        // effects: transmit via switch, apply timers, indications
        // drain_to_session() while the session has room
        // offer_held() now that an ack may have opened the window
    }
    recv(session requests) -> request => {   // only while nothing the
                                             // session wrote is held and
                                             // no goodbye is waiting
        // Data: on_data_request; a frame the window refuses is held
        // Disconnect: Event::DisconnectRequest, once the peer has
        //   taken everything the session wrote (disconnect_if_sent)
    }
    default(nearest_timeout) => {
        fire_expired_timers();
    }
}
```

A session's disconnect waits for what it wrote.  DISC discards both
the pieces still held for the transmit window and those in it the
peer has not acknowledged, so `Request::Disconnect` marks the user that
asked as leaving (`User::leaving`) instead of firing
`Event::DisconnectRequest`, and the DISC goes when nothing else uses the
link and nothing is owed (`owed_to_the_peer`), which is when the last
acknowledgment arrives (`disconnect_if_sent`, called wherever an
ack or a read may have made progress).  Nothing further is taken
from the session meanwhile -- the goodbye was the last thing it had
to say -- and the wait is bounded by the retry machinery: a peer
that never acknowledges ends the link as a timeout, which is what
LinBPQ does by waiting for the window to drain.  So does one that
answers every poll with RNR, because the link thread tells the state
machine at each step whether a disconnect is pending
(`LinkThread::disconnect_pending`).  One is when the text session and
every circuit under a client's PID are leaving and neither NET/ROM nor
ROSE uses the link, or when packetd is stopping.

While anyone else uses the link it stays up, so the state machine's
count cannot end the wait of a circuit that is leaving it, and the
circuit has a count of its own.  The link thread keeps that count,
because it alone knows which circuit wrote each frame in the window
(`Queued::sent`).  The link says when it has sent a poll, or under a
DAMA master had a turn while the master was busy or had left a frame
unacknowledged (`Link::take_polled`), and each poll is one more for
every circuit that is leaving.  An acknowledgment of anything a circuit
wrote starts that circuit's count over, and an acknowledgment of what
another wrote does not.  After N2 polls the next one closes the circuit
as a timeout: what it still had queued is dropped, and the link stays up
for the others.  If another user takes the circuit's place before that, the
count goes on for what the circuit had written (`Departed`, "The users of a
link", below).  A frame of the circuit's that is already in the window
cannot be withdrawn, and goes on being sent until it is acknowledged.
The text circuit has the same count, and beside others it closes once
its own data is acknowledged, whatever the peer still owes them
(urf-knn.68.378).  A circuit that is owed nothing when it disconnects
closes normally at once, even while a write of another circuit's waits
for a busy peer (urf-knn.68.386).

A session that goes while its goodbye waits keeps it: gone is the
model's `SessionGone`, which stops delivery to the session.  One that
goes without a goodbye is marked as leaving when its requests end, so
what it wrote before it went is read and sent first (see
Session Boundary).

A NET/ROM circuit's disconnect waits the same way, one layer up.
`Circuit::disconnect` with anything owed (`owed_to_the_far_end`: the
outbox plus the frames the far end has not acknowledged) sets
`goodbye` rather than sending DISCONNECT REQUEST, and `pump` sends it
when the last acknowledgment arrives.  `goodbye` is a flag on the
circuit, not a field of `Connected`, because a goodbye given while
our connect request is out (`AwaitingAck`) with pieces queued waits
too: they go on the connect acknowledgment, and the request follows
their acknowledgment.  Only `Connected` and `AwaitingAck` read it,
and `send` after it is refused.  netrom_circuit.tla models it as
`SessionGoodbye`, with `NothingOwedAtDisconnect` and
`GoodbyeWaitsOnlyWhileOwed`.  T1 and N2
bound this wait too, however long the far end chokes the circuit.  T1
runs for a piece that a choke holds back, its running out clears the
choke, and the piece then goes and is counted like any other.  Where the
circuit has a busy time, that is what clears the choke, and while the
session's goodbye waits a far end that only chokes again does not start
it over (urf-knn.68.371).  A ROSE call's goodbye waits for at most 180
seconds in which nothing is acknowledged (`GOODBYE_WAIT`; see
`rose::state`).

**Management thread** (`run_management`): handles `NewLink` (spawn
link thread in named OS thread), `LinkDown` (join thread),
`Shutdown` (drop internal sender, drain remaining `LinkDown`
messages, join threads).  Uses `MgmtHandle` (no mgmt sender) to
prevent self-referential keepalive on the channel.

**Shutdown** begins by disconnecting.  At SIGTERM or an interrupt,
`main` has the stack do what the control interface's `Quiesce` does
([control-socket](control-socket.md)): the switch takes no more links,
the router disconnects its circuits and the ROSE switch clears its
calls, and then each link thread sends what it was given and then DISC,
and ends when the far end answers.  All of it has the `disconnect_within`
of the `node` stanza, and a second signal ends it early.

The session of an AX.25 link, a NET/ROM circuit or a ROSE call that ends
in that time hears one of two things.  When the far end ended it first, by
a disconnect, a clear or a reset, the session is told what the far end did.
When it ended on our side, the session is told that packetd is stopping,
whether the disconnect was acknowledged, T1, N2, T2 or the goodbye's time
ran out, or the circuit had been idle for too long: the timer says only how
the disconnect ended, and stopping is why there was one.  The same is told
of a circuit that was already being disconnected when packetd was asked to
stop, because its session had hung up or because it was idle, so that
nothing has to remember which came first.  It is told as well of a text or
PID circuit that ends while others still use its link.  A link that fails,
under a ROSE call or under its own session, is still told as a link failure
(urf-ln5.19.40, urf-ln5.62).

The protocols' machines know nothing of this.  It is applied where what a
machine says becomes the reason a session is told: `Rose::call_closed`, the
router's handling of `Indication::Closed`, and `LinkThread::ended_here`.
They are three places because each protocol says why it ended in its own
terms.  NET/ROM and ROSE each have a `Closed`, and the AX.25 machine has
none: its indications say how a link ended, and the link thread itself ends
a circuit whose link stays up.

A link whose DISC went because the peer sent an FRMR would be asked for
again once the peer let it go.  When packetd is stopping it is not: the
quiesce is a disconnect request to it as to any other link, which forgets
that it was to be asked for again and sends no second DISC.

**Shutdown order** is what keeps the rest prompt: the router, the
ROSE switch and FlexNet end, then the management thread clears the link
table, so every link thread still running sees its frame channel close,
sends DISC and exits, dropping its attachment; a writer blocked on that
link's request channel (the session server's pump, on a blocking thread)
returns `Gone` at that moment.  The port threads end after the links,
because it is they that give the modem what the links sent last, and each
hands over what it still holds before it ends.  Only then does `main` stop
the runtime, and it bounds that to a second, since nothing is left for the
runtime to wait on.  The session server's spec
`shutting_down_with_a_stalled_circuit_does_not_wait_for_the_link` holds this
order to account.

The link thread pushes to the session and never waits on it; see
Session consumption above for the drain and the RR that clears
busy.

### Session Boundary

Sessions live in another process: stationd, which runs a ubbnode for
each session with its node shell and BBS, and hosts the station's
services.  packetd serves `packet.v1`, which
[packet-api.md](packet-api.md) specifies, over gRPC (`api`, tonic, on
the process runtime); what that document leaves to its provider is
decided in Packet API Policy, below.  This section is how the service
is built.

Everything a client makes is named by a descriptor
(`api::descriptor`): an HMAC-SHA256 tag over the instance, the
object's kind and number and its owner, so a descriptor from another
instance or another client names nothing.  `api::clients` holds who is
registered and who has lapsed, `api::names` which client holds each
bound address, so that a second one asking for it is refused as in
use, and `api::shelf` the outcome of what has ended, until it is
forgotten.

An endpoint, a ringing call, a dialed call and a circuit are each a task
of their own (`api::endpoint`, `api::ringing`, `api::dialing`,
`api::circuit`), reached through a handle.  An endpoint's task and a
dialed call's end with the stream that started them, and a circuit's
when its one `Attach` stream has ended and its link is down.  The link's
`session::Session` belongs to the circuit's task, and the client reads
and writes it through that stream.  The stream's window is the
backpressure boundary: when the application is slow the window fills,
the circuit stops taking from the link, the link thread sees pressure,
and the protocol machinery (RNR) propagates it to the peer (see
Backpressure Summary).

An AX.25 call to a text service is held: the switch keeps the SABM
unanswered (`switch::Held`) and offers the call to the listener, and
the answer sends UA, while a rejection, the answer time running out or
the hold being dropped sends DM.  A SABM again while it is held is the
same call, and what else the caller sends before the answer draws
nothing, unless it is a DISC or a TEST or XID command (Frame routing,
step c).  A NET/ROM call is held the same way: the router keeps the
circuit awaiting accept and offers it, and the answer sends the
CONNECT ACK, a rejection the choked one; and so is a ROSE call, its
CALL ACCEPTED going when it is answered and a rejection clearing it
with the cause and diagnostic given, or as one nobody listens for when
none is.  Both are a `served::Held`, handed out by the thread's
`served::Holding`, and so is the switch's AX.25 hold, which it makes
with `served::Held::new` around its `switch::Held`.  A caller that
disconnects or clears a call while it is held has abandoned it, and
whoever holds it is told (`Held::abandoned`), as is one that accepts
it too late (`Held::accept`).  A call over the loopback is held in the
same way: its caller is told `Connected` when it is accepted, and what
the caller wrote before then is the first the callee reads.

A call is offered to one listener, the most specific that names what
was dialed, in the call's own protocol.  An endpoint whose backlog is
full refuses the call, which is not passed to a less specific one.  A
call over the loopback is matched whatever ports its listener names.

Binding an address and listening on it are two steps of the listener
table (`Listeners::bind` and `listen`), because a call to an address that
is bound but not listened on is neither answered nor refused.  Asked
about such a call, the table says `NotTaken::Dropped`, where for an
address nobody has bound it says `NotTaken::Refused`.  It looks for the
most specific endpoint first, and only among endpoints equally specific
prefers one that lists what the call carries to one that takes the
rest, then one that is listening and then the oldest, so that an
endpoint waiting for its client is not passed over for a catch-all.  What dropping
a call means depends on how it came:

- An AX.25 call, or the XID that precedes one, gets no DM, and makes no
  link.  The caller's next SABM is a new call.
- A NET/ROM CONNECT REQUEST is forgotten with the circuit it made, so the
  next one is offered afresh.
- A ROSE CALL REQUEST leaves its channel in use at the neighbor that sent
  it.  The call stays in Deferred Call Acceptance with nobody to answer it
  until the neighbor clears it, which is confirmed.  A second CALL REQUEST
  on the channel does not fit that state, and clears the call.
- A call over the loopback has nobody to send it again, so its caller is
  told at once that it timed out, as a caller off the air would be in the
  end.

**Unconnected packets.**  A UI frame whose path is complete goes to
the most specific AX.25 endpoint bound to its destination on the port
that heard it, and an ARNGLL data frame to the endpoints its
destination names there.  Neither waits: an endpoint that has fallen
behind loses the packet, as a receiver not listening loses a frame on
the air, and the loss is counted.  One whose client is not listening at
all loses it uncounted.  A NODES broadcast heard is a UI frame like any
other, PID 0xCF to NODES; its content is the NET/ROM router's to act on
when there is one, and the router takes it by that PID and address.

An ARNGLL data frame to one station asks for the MAC-level
acknowledgment the specification defines, an Ack frame naming the
checksum of the frame as it went on the air
(`arngll::relay::acknowledgment`), and goes again while none comes:
`retries` times, `ack_timeout` apart, from the port block's `arngll {
ack_timeout; retries }` (3000 ms and 3).  Which try a send is on, and
whether it goes again or gives up, is `protocol::arngll::retry`:  a
`Transmit` is a try to put on the air and an `Awaiting` one on it, and
the caller reports that the try went, that its Ack came, or that its
timeout passed, so the machine keeps no clock.  The session server
measures each timeout with an `acks::Timer`, Tokio's clock, which its
tests replace to end each timeout themselves.

`ack_timeout` is time for which the channel is clear, as T1 is on a link
("T1 is paused while the channel is busy", above).  The frame may wait at
the modem for a clear channel, and then takes its time on the air, and
the other station cannot answer in that time or under another station's
carrier.  When the timer has run, the sender asks the port's
`busy::Clock` what was added meanwhile, waits until the channel is clear
(`port::Mac::clear`), and lets the timer run for that much longer
(`arngll::elapse_clear`).  The link and the ARNGLL sender take what was
added from the same function, `busy::Seen::added_since`.  A link moves a
deadline by it and a sender has no deadline to move, because a sender is
a task that sleeps and not a thread that looks at its timers.

An Ack is sent by the station that the frame is for, in its own name
(`arngll::relay::acknowledger`), and the reply to the client says whether the
frame was acknowledged and how many tries it took, which is what `packetctl
send` reports.  The switch acknowledges only what was sent to one of the port's
addresses, and not a frame for another station, nor its own echo off the
ether.  A data frame to all stations is heard like one for us, and is sent
once and acknowledged by nobody.  A client may say whether an acknowledgment
is wanted at all, and a frame that asks for none goes once.

**A relay.**  A client may name a relay station for its packet.  The frame then
goes toward the relay, `Inbound`, and the relay sends it on, `Outbound`.  A
packet that is received names the relay it came with and which way it was
going.  The specification says that the relay sends the frame on, and does not
say what happens to a request for an acknowledgment on the way.  packetd's
rules follow from what an Ack can vouch for, which is that the station that
sends it has the frame.

- The relay sends no Ack for a frame on its way to it, because the source would
  take that to mean that the frame had arrived.  It sends the frame on with the
  Ack bit as the source set it.
- The destination acknowledges the frame that the relay sent, in the
  destination's name and with the checksum of the octets that the relay sent.
- The relay awaits that Ack, and sends the frame again while none comes, with
  the same `ack_timeout` and `retries` as for a frame of its own.  When the
  tries run out it drops the frame.
- When the Ack comes, the relay sends it once more, with the same name and
  checksum and so with the same octets, because the source may be out of the
  destination's range.  It does not repeat an Ack that it is not waiting for,
  and an Ack frame with anything after its checksum is not an Ack.

The source can compute the checksum that this Ack has.  The relay sets the
direction bit and changes nothing else, on a secured port too, so the source
knows every octet of what the relay will send.  It awaits an Ack with the
checksum of those octets in the destination's name, whether from the
destination itself or from the relay, and need not hear the relay send the
frame on.  An Ack of the octets that the source sent itself, with the direction
bit clear, does not count.  A relay that changed anything else in the frame
would leave the source without an Ack that it recognizes, and on a secured port
would leave the destination with a frame that does not open.  None of this is
proof of who sent an Ack, which cannot be sealed.

The specification leaves the timing open ("Exact timing requirements are
TBD"), so the time that the source waits for each try is packetd's own choice.
A source should not send its frame again while the relay is still trying.  With
*T* for `ack_timeout` and *n* for the relay's tries, which are `retries` and one
more, the relay's last wait can end *n*·*T* after it first sends the frame on.
The source adds one *T* before that, for its frame to reach the relay and be
sent on, and one after it, for an Ack that came at the last moment to be
repeated.  It therefore waits (`retries` + 3)·*T*, which is 18 seconds by
default where a direct frame waits 3 (`retry::Policy::through_relay`).  This
takes the relay's settings to be the source's own.  All of these are times for
which the channel is clear.  The cost is that a source whose frame did not
reach the relay finds that out late.

When the wait ends with no Ack, the source sends the frame again.  A relay that
is still trying the same octets, because its settings are longer, does not
begin again with them, since the tries under way serve both.  Two packets of
the same content that go through it at the same time are therefore sent on as
one, on a port without security, and a source that hears only one Ack for them
sends the second again.  With security every try of the source's is a
frame of its own, which the relay cannot tell from a new one.  A frame that
comes to a relay that has finished is sent on as a new one, and the packet may
then arrive twice.

The relay sends a frame on as it came but for the direction bit.  It does not
open a secured frame, and needs no key for it
([arngll-security](arngll-security.md), "Through a relay").  The specification
lets a relay add a temporary short address to a beacon, and packetd's does not,
because the beacon would no longer be what its source sealed.

The specification does not limit the types of frame that a relay sends on, and
packetd's relay sends on beacons and MAC commands too.  It awaits an Ack only
for a data frame, since a MAC command has a response of its own and "usually
SHOULD NOT" ask for an Ack.  Anybody can have the relay send a frame on, on a
secured port as on any other, and one frame heard may then become as many as the
relay has tries.  Those retries are what the protocol asks for on behalf of the
frame's source, and a relay does not know who that is, because it has no key to
check the frame with.

A frame to all stations, or one that asks for no acknowledgment, is sent on
once.  A relay may also be the station that a frame is for, or have a client at
that address.  It then sends the frame on once and hears it as it sent it, as
any other destination does: it opens the frame if it is secured, takes it, and
acknowledges what it sent on.

A direct frame, a relay's frame and a frame toward a relay are awaited by one
mechanism.  `arngll::relay::Ack::to_await` gives the one Ack that each may
have, `acks::Awaited` holds what every sender awaits on every port, and the
switch shows it each Ack that is heard.  `arngll::send` makes the tries for a
client and for a relay alike.  The switch cannot wait, so it hands a frame that
is to be sent on until it is acknowledged to the task `arngll::relay`.

An Ack names a frame only by the checksum of its octets.  On a port without
security, two clients that send the same octets to one station at the same time
therefore await the same Ack.  The other station sends one for each frame that
it hears, so each Ack that is heard ends the wait of one sender and no other
(`acks::Awaited::heard`), and no more senders are told of an acknowledgment
than Acks were heard.  The one told is the one whose try has waited longest,
since the station acknowledges frames in the order in which they came.  That is
a guess where a frame was lost: if only the second of the two was heard, its Ack
is taken for the first's, and it is the second that goes again.  A sender is
also told too much if the Ack it is given answers another sender's retry.  The
specification has nothing in an Ack that would tell the two apart.  On a secured
port every frame has a counter of its own, and the question does not arise.

At most 64 frames may be waiting for an Ack, a client's and a relay's alike and
on all ports together (`acks::Awaited::hold`).  A frame beyond that goes once,
as a frame that asks for no Ack does, so a client's packet is not held up, and
the client is told that it was not acknowledged.  The Ack bit is still set, so
an Ack may come, but nobody waits for it.  The counter
`packetd.arngll.acks_not_awaited` says how often that happened.  The bound is
not divided among stations, so one that sends enough through a relay can leave
no room for the others, whose frames then go once.

On a shared channel the station that a frame is for may hear it twice, from the
source on its way to the relay and then from the relay.  It takes the second
and not the first: a frame that names a relay and has not been sent on is taken
by nobody but that relay, whatever kind of frame it is and even when it is to
all stations.  It is not opened either, since that would use up the counter
that the relay's copy has too.  This is what the direction bit is for, and it
is the rule that a digipeated packet follows too.

A packet can still arrive more than once.  When an Ack is lost, the sender
sends the frame again although the other station has it, and that station takes
it again; a relay that hears a frame again sends it on again.  With one
exception packetd does not look for repeats, because it could not tell one from
a new packet.  An ARNGLL frame carries no number.  Without security a retry has
the same octets as another packet with the same content, and with security
every try of the source's has a counter of its own.  The exception is a relay's
try of a secured frame, which has the counter of the try before it.  A station
that has acknowledged such a frame acknowledges it again and does not deliver
it.  ARNGLL is a datagram service, and as with IP it is left to the protocol
above, or to the client, to expect a packet that comes twice or not at all.

`packetctl send` sends one datagram, over AX.25 or ARNGLL (`--relay`,
`--no-ack`), and `packetctl recv` prints those that arrive.

**Security** (`security`).  A port whose `arngll` block holds a `security`
block seals every ARNGLL frame it sends and hears only what opens: the keys are
given by the peer they are shared with or by index, with `mic` octets of MIC
and the port's own frame counter reserved ahead in `counter_file`, which the
operator begins with `0` for new keys and without which the port does not
start; `send_index` names the index key a frame to a station with no pair key
is sealed with, and without it such a frame is not sent.  `security::Port` on
the `Mac` holds them.  A frame that this station makes comes from
`Mac::arngll_from_us`, which gives a `security::Outgoing` that says whether and
with which key the frame is to be sealed.  `Outgoing::send` does that, so that
frames leave in the order they were sealed in.  A frame that is relayed is an
`Outgoing` too, with the octets that are to go.  Every frame heard, but for one
on its way to a relay, goes through `Mac::hear_arngll`.  A port with no
`security` block drops secured frames, having no key to check them with.  The
design is [arngll-security](arngll-security.md).

**The ARNGLL models.**  Four TLA+ modules specify what ARNGLL adds to the
frames: how a send is acknowledged, how a frame goes through a relay, how
the counters of secured frames keep a recording from being taken, and how a
relayed frame's counter is checked against its source's.  They
are separate because each has a state of its own that does not depend on the
others'.

[arngll_ack.tla](/docs/packetd/formal/arngll_ack.tla) has two stations on
one channel, a third whose carrier may take it, and several sends under way
at once.  A send ends as delivered when an Ack comes that names the checksum
of the try it is on, and only then, so the other station must have taken a
frame of that send.  A try is given up once the channel has been clear for
the whole `ack_timeout`.  If the timeout is longer than the other station's
Acks can wait on a clear channel, no try is given up while its Ack is still
to come.  A send ends as failed when its last try is given up.  Every send
ends, provided that the channel becomes clear again.  On a channel that never
does, the timeout does not run and the sender waits for as long as that
lasts.

An Ack may be lost, and the frame then goes again though the other station
has it.  The specification does not say what the station should do with the
second copy.  packetd acknowledges it and hands it to the client again, so a
client is handed each packet once only as long as no Ack is lost.  Nothing
in a frame tells a second try from a second packet with the same content.

[arngll_relay.tla](/docs/packetd/formal/arngll_relay.tla) has one send
through a relay.  Only the relay that the frame names sends it on, and only
while the direction bit is clear, so neither another station that relays nor
the relay's own transmission makes a second copy.  The source and the relay
each try more than once, and any frame or Ack may be lost.  A send is reported
delivered only if the station it was for has the frame, and a relay that stops
because of an Ack is right that the station has it.  Neither holds of the
source if the relay acknowledges the frame on its way to it, or if the source
takes an Ack without looking at its checksum.  The station the frame is for
takes it only from the relay, so it takes no frame twice unless one hop or the
other goes again.  If the frame is secured and only the relay goes again, the
station still takes it once.

[arngll_counter.tla](/docs/packetd/formal/arngll_counter.tla) has a station
that seals frames, one that hears them, and a third that recorded every frame
and may play any of them back at any time.  No counter is used twice under
one key, whenever the sender restarts, because a counter is reserved in the
file before it is used.  Frames leave in the order of their counters, because
sealing a frame and sending it are one step.  No data frame is taken twice, because a frame below
the expected counter is dropped and only a beacon that echoes a nonce still
in use can set that counter back.  That needs two rules which the
specification does not have and [arngll-security](arngll-security.md)
explains: any fresh frame from a peer ends the request for its beacon, and
nothing is taken from a station whose counter is not known.  With the second,
the hearer may restart.  The counter is kept for the frame's source.  If it were
kept for the relay, whose address the MIC does not cover, a recorded frame could
be taken again under another relay's address.

[arngll_relayed.tla](/docs/packetd/formal/arngll_relayed.tla) has a source
whose frames reach a station through a relay, directly, or both, and a third
station that may send any of them again with the direction bit set or clear.
The station takes no frame twice and acknowledges only frames that it has
taken, though it acknowledges a repeated one again.  A frame on its way to the
relay does not use its counter up.  A station that cannot hear the source
learns its counter all the same, and would not if either the request for a
beacon or the beacon went directly.

**Networks.**  An ARNGLL port is on one network, whose number is the
`netid` of its `arngll` block, or 0.  The specification has no way for
stations on different networks to talk at this layer, so the port puts its
number in every frame that this station makes and hears only frames of its
network: one of another is not delivered, relayed or acknowledged.  A frame
that it relays keeps the number that it came with, or none.  A frame without a
number is on network 0, which the specification says of data and of anything
secured, and which packetd takes to hold for the rest.  Network 0 is left out
of data, as the specification allows, and written in beacons and MAC
commands, because the answer to a beacon request must name its network.
There are two exceptions.  An unsecured beacon request to all nodes that
names no network asks for a beacon from every network, and is answered.  It
still asks every network after a relay has sent it on.  An
Ack has no room for a number, and is told apart by the checksum it carries.
`Mac::arngll_from_us` and `Mac::hear_arngll` do both, so nothing above them
handles the number.

**Beacons** (`beacon`).  A port beacons when its `arngll` block says
how often: a Beacon frame from the port's HAM-64 address to all nodes,
saying the configured `protocol`, that the
station relays (Caps), and the `network_name`.  A beacon request
heard, to an address held on the port or to all nodes, is answered with
one: at once, from the address asked to the station that asked, when it
was to one address, through the relay that the request came through if there
was one, and to all nodes after a
back-off within the specification's 0.1 s when it was to all nodes, so
the stations asked do not answer together; the back-off is a function
of the request's checksum and our address, so it is spread across
stations and the same for the same request, with no random number to
inject.  The request's nonce is echoed.  `beacon::Beacons` on the
`Mac` holds when the next beacon is due, periodic or asked; the
switch, hearing a request, asks it, and the port thread, whose loop
sleeps no longer than the next beacon is away, sends what is due
through `transmit_on_port`.  A signal report request is not answered,
which the specification allows.

**Monitor** (`monitor`).  Every frame the switch receives on a port and
every one the port transmits is an event for whoever asked to watch,
with its port, the time, how it was received or the mode it was sent in,
the frame decoded and its octets as they appeared, without the FCS.  A
frame is transmitted when the port gives it to the modem.  The port
tells the switch so (`Handle::transmitted`), and the switch then counts
the frame and shows it.  A frame that the port still holds, or that is
lost because a queue on the way to the modem is full, is neither counted
nor shown.  A frame that this station made is shown at the modulus it was
numbered by, which waits with it in the port's queue (`port::Leaving`),
since the link may have started over at another modulus by the time the
frame goes out.  For a frame received, the switch reads only addresses,
so the link thread records its modulus in its entry in the link table
when the link is built and whenever it changes, and the monitor reads a
numbered frame by that modulus.  The modulus is that of the last SABM or
SABME the link sent or accepted.  It is recorded before that SABM or
SABME goes out, or before the UA to the peer's does, so the table has it
before the peer can send a frame numbered by it.  A received frame that
no link of ours has, or a frame sent on for another station, is read
modulo 128 if bit 0x40 of the SSID octet of its source address is clear,
which is how Linux marks the frames of a modulo-128 link
(`Path::marks_modulo_128`), and it is long enough to be read so.  Any
other is read modulo 8 and says that its modulus is not known.  What
cannot be decoded is given as its octets alone, and so is an ARNGLL
frame the interface has no message for: a beacon, a MAC command, or an
acknowledgment.  The stations heard are a received frame's source, each
AX.25 digipeater marked as having repeated it, and an ARNGLL relay that
has sent it on.

The filter is applied before anything is queued, so a watcher falls
behind only on what it asked for.  Its subscribers are
served by `subscribers`, without waiting, and a frame is described only
when someone is watching.  A subscriber's queue holds 64 items.  What
does not fit is counted, and the count takes its place in the queue
once there is room both for it and for the item after it, so a loss is
always told in order; when the queue empties with a loss still
untold, the subscriber is told then.

```
packetd ←control socket→ stationd or packetctl (Control, Station)
        ←client socket→  stationd (sessions, services; a ubbnode per session)
        ←client socket→  call (an operator dialling by hand)
```

A request names its client by the descriptor `Register` gave it, in
the request's metadata, and not by the connection it came on.

One `api::Service` implements every service, and `api::serving` decides
which of them each socket serves: `Control` and `Station` on the control
socket, and `Station`, `Packet` and the protocols' services on the
client socket.  packetd binds the control socket when it starts, and an
address it cannot listen on stops the daemon rather than leaving it
running with nobody able to configure it.  Both servers end with the
runtime on shutdown.

### Coming Up

packetd starts with its control socket alone, and takes two further
steps when it is told to
([control-socket.md](control-socket.md), "Overview").

`api::ClientSocket` owns the client socket.  It holds the address the
`clients` block gives, and binds and serves it at the first
`ServeClients`.  Two requests at once bind it once.  A bind that fails
is not remembered, so a later request tries again.

The switch owns whether the ports are started, because every frame in
either direction goes through it.  Until they are, the switch drops a
frame it is given to send and a frame a port has heard, before the
frame is counted, reported to a monitor or matched to a link.  The port
threads themselves run from the beginning.  They take what the modem
sends, so nothing is waiting in a queue when the ports start, and they
keep the carrier state and mode lists that `Ports` reports.  They time
no beacon until then.

The router and the ROSE switch start when `Configure` names their node,
whether or not the ports are started, so that the station's tables can
be read and a call from one local client to another connects.  What
they would send by themselves waits: the links they keep up to
neighbors, and NODES broadcasts.  `Stack::start_ports` tells
the switch, and then each of them, and does so under the lock that
`Configure` takes, so a router that starts at the same moment either
finds the ports started or is told.

### Packet API Policy

[packet-api.md](packet-api.md) says what a client may rely on, and
leaves the rest to its provider.  This section is the rest as packetd
decides it.  Its rule labels are cited from packet-api.md's rationale,
and share one set of labels with packet-api.md.

**Defaults.**  An AX.25 call rings for 5 s, a NET/ROM call for 30 s and a
ROSE call for 60 s unless `Bind` asks for longer, each of them shorter
than a usual caller's retry span: T1 times N2, NET/ROM's connect
timeout, and the 200 s of Linux's ROSE T1.  The longest answer time
granted is five minutes.  A stream's window is 16 KiB and it queues at
most eight messages beyond it.  Keepalive pings go every 20 s, and one
unanswered for 10 s loses the connection, so that a client whose host
has failed is known to be gone within 30 s.

**How packets are cut.**  A packet larger than a frame is cut to the
circuit's paclen or smaller.  Below paclen, packetd is free to follow
the channel, as the modem's signal reports and carrier detect describe
it.  An unconnected packet is never cut.  Neither NET/ROM nor ROSE bounds
how many frames a packet may take, so packetd does: the largest packet
on either is 32,639 bytes, which is what an AX.25 link at modulo 128 and
N1 256 carries in 128 segments, so that a client can write the same
packets on any of them.

**A circuit of every PID.**  A client's circuit with the `every_pid`
option is the link's text session with a wider choice of frames, as a
user's link is ("Every PID" in packet-api.md).  `Carries`, in
`packetd/src/pids.rs`, says which PIDs a session is given, and the link
thread and the circuit's task both ask it.  It also says whether a circuit
of one PID is a stream, which `stream-circuits.md` describes.  A station's circuit asks the
listeners afresh for each packet whether an endpoint lists the PID at that
address and port, so an endpoint bound while the circuit is up takes its
PID from then on.  A circuit through a digipeater asks nobody, because no
endpoint of this station's lists a PID at the address of the station
called; it is refused PID 0x08 alone, which says that a frame is a segment.
A frame under PID 0x08 that a link does not reassemble is dropped, on a
circuit of every PID as on any other.

A call that rides a link asks for every PID in its answer, so a frame under
another PID that comes between the text that rang and the answer has nobody
to take it and is dropped.  Between two circuits within the station there
is no link to tell PIDs apart: a packet reaches the far end under the PID
it was written with if that end carries every PID too, and is dropped if it
is not text and the far end carries one.

**What `Info` offers.**  AX.25 is always offered, NET/ROM and ROSE when
the configuration runs them, whether or not the station has named a node
yet, and ARNGLL when there is a port other than the loopback.  The
largest AX.25 packet is what 128 segments carry at the N1 of the port
with the longest frames, and no less than the loopback's 32,639 bytes;
a circuit's own limit is in what it reports when it is set up.

**A circuit's figures.**  Packets and bytes are what has crossed the
client's stream: a packet is sent once it is accepted, and received once
it is given to the client, so that the figures agree with what the
client counts itself.  Frames are what has crossed the link for the
circuit: every frame of an AX.25 link, the transport frames of a NET/ROM
circuit, and the packets on a ROSE call's channel.  A NET/ROM circuit or
a ROSE call that is answered here is counted from its answer.
Retransmissions are the information frames sent again, which show what
was lost going out; rejects are the REJ and SREJ frames, NET/ROM NAKs
and ROSE REJs this station sent, which show what was lost coming in.
packetd sends no REJ on a ROSE call, where a gap is a reset.  The round
trip is the estimate T1 is reckoned from, and there is none until one is
measured, nor on a ROSE call, which measures none.  The sequence numbers
are V(S), V(R) and V(A) of the link, the circuit or the call as they
stand after the event that was reported, and 0 on a link that is not up.

What is unsent is counted in packets: every packet accepted whose last
frame has not yet gone, wherever in packetd it waits, so a client that
sees none knows that all it wrote has left.  What is unacknowledged is
counted in frames.  The link reports both together with how many packets
it has taken, so a packet on its way to the link is never missed.  The
text circuit of an AX.25 link and the circuits under listed PIDs beside
it each have the link's frames, window, round trip, sequence numbers and
unacknowledged frames, since the link has one of each; what was taken
and what is unsent are each circuit's own.  A circuit within the station
has no frames, window or round trip; what is unsent on it is what the
other end has yet to read, and it is heard whenever the other end
writes.

A reset empties the window, so once an AX.25 link or a ROSE call has
started over nothing is unacknowledged, although the far end may never
have had what was.  The figures therefore count the resets that the
circuit has been through, and a reset is counted in the same report that
first shows the window empty.  A client that finds nothing unsent and
nothing unacknowledged knows that the far end has all it wrote only if
the count is the same as before it wrote.  The `Reset` event cannot tell
it so in time, because the event waits its turn behind data that the
client has not read, and the figures do not.  While this station waits
for the answer to its own SABM after a FRMR, the link keeps reporting
what was unacknowledged when it went down.  A circuit under a listed PID
counts no reset and is told of none when the new link sends again what
the old one had not delivered for it.  Nothing goes again on a link that
was let go with DISC after a FRMR and then asked for again, so there the
circuit counts the reset and is told of it.  If its client has left it no
room, it hears of the reset before the next frame or before `Closed`, as
it hears of the frames dropped (urf-knn.68.431).

Why a circuit ended travels with the figures as well.  The thread that
served it reports the reason as it lets the session go
(`Attachment::finish`), at the same time as it gives the session all that it
had not read.  `CircuitStat` therefore gives the reason, in the terms of the
circuit's protocol, while `Closed` still waits behind data that the client
has not taken, and the state it gives is closed.  packetd keeps the circuit
until it has written `Closed` to the client's stream.  After that a request
for the figures is refused with `ENDED`, although the last data and `Closed`
may still be in the HTTP/2 window, where packetd cannot see whether the
client has read them.

The window and the paclen in force travel with the figures, because an
option can change either on a live circuit and only the thread that
serves the circuit knows what it made of the option.  `CircuitStat`
gives them in place of the window and paclen that were established when
the call connected.  The thread reports them before it answers the
option, so a client that has read the answer finds the new value in
`CircuitStat`.  A link that is going down keeps the last window it had.
Paclen is reported for an AX.25 circuit, on a link or within the
station; what a NET/ROM circuit or a ROSE call established does not
include one.  The size that a stream is being cut at travels with the
figures too, apart from the paclen, for a stream of any protocol.

The link a NET/ROM circuit is on travels with them as well, because the
circuit moves to another neighbor when its route changes.  The router
looks at the route of each circuit after every event and reports the
link when it is not the one it reported last, and `CircuitStat` gives
that neighbor and its link in place of the ones the circuit had when it
connected.  While a circuit has no route, the link it was last on stays.
A ROSE call keeps the neighbor and channel it was set up on.

The circuit's task also tells the client of each such change with a
`Through` event on the `Attach` stream (`api::circuit`).  It compares the
link in the figures with the one the client was last told, which at first
is the one in `Connected`, and sends the event only when they differ.  A
client that is not reading is told only the latest link once it reads
again, and the event goes ahead of data that is still waiting in packetd.

What an AX.25 link itself is made of travels with them too: its version
and modulus, its N1, whether it compresses, and the largest packet each
circuit on it may write.  An XID exchange on a live link can change
these, and so can a SABM or SABME that starts the link over at the other
modulus, and the circuit stays up through both.  `CircuitStat` gives
them as they are now, and packetd holds a client's write to the largest
packet as it is now.  The link thread reports them before it tells a
session that the link was started over, so a client that has read of the
reset finds the new values.  A link that is going down keeps the last it
had, as it does its window.

Each thread reports with the figures the instants at which the timers it
runs for the circuit run out, and leaves out a timer that is not running.
It does so after each event has changed the timers, so they always agree
with the rest of the report.  `CircuitStat` turns the instants into the
time left when it is asked.  A circuit within the station runs none of
these timers and reports none, and neither does a circuit that has ended.

What is reported differs with the protocol.  A ROSE call is in one of a few
states, each with one timer (T1, T2, T3 or the hold-back), so the ROSE
thread reports the state, the instant that timer runs out and the instant
the idle timer does.  An AX.25 link can run T1, T2 or T3 and its idle timer
at the same time, and a NET/ROM circuit its transport timeout, its
acknowledgment delay, its wait after a choke and its idle timer, so the link
thread and the router report an instant for each.  Every circuit on a link
is given the link's timers, since the link has one of each.  While the
channel is busy, T1 on a link is paused.  The link thread looks at least
once a second and moves the instant back by the time the channel was busy,
so meanwhile the time left can be up to a second short.

With their timers the link thread and the router report the tries made.
That is one when a frame first goes out and T1 starts to wait for its
answer, one more each time T1 runs out and the link or the circuit tries
again, and zero while T1 is not running.  An enquiry that a link sends
because T1 ran out is another try of what is unacknowledged.  An enquiry
sent because T3 ran out counts as a second try as well, because AX.25's own
count of retries is one from the first enquiry on.

**What `Objects` lists.**  Every endpoint bound, every dialed and ringing
call that is still in progress, and every circuit packetd still keeps,
in the order their numbers were given out.  A call that is over is no
longer listed, and packetd keeps nothing about it: what became of it is
the circuit it turned into, or nothing.  A circuit remembers the number
of the call it came from, which is how `Reject` can report that a call
had connected for as long as its circuit lasts.  A circuit that closes
before its client has attached is listed as closed until the client
attaches and reads the end of it, aborts it, or goes.  The circuits of a
client that has gone are not listed while they are taken down.  The ROSE
thread is asked for the calls it switches (`rose::Handle::switched`).
The router, the ROSE thread and the FlexNet thread are asked for the links
they keep to neighbors, and give each with the sequence numbers and timers
that its link thread last reported, as a circuit's figures do.

**Calls arriving over AX.25.**  A SABM or SABME is dispatched by its
destination, by the first of these rules that applies:

- **DP1.  A layer 3 link.**  The destination is the identity's NET/ROM
  node callsign, ROSE L2 callsign or FlexNet node's lowest address, and
  the caller is a neighbor, configured or learned from NODES or INP3.
  packetd answers UA itself
  and rings nobody; the link is its own, for layer 3.
- **DP1a.  A peer's link.**  The caller is one of the peers an AX.25
  endpoint that lists PIDs names, and the destination is that
  endpoint's address.  packetd answers UA itself and rings nobody; the
  link is held for the endpoint, and what arrives on it goes by PID.
- **DP2.  An endpoint.**  An AX.25 endpoint matches the destination, the
  most specific first (AN8), and the call rings there.
- **DP3.  Answered for, with no endpoint.**  The destination is an
  address the identity gives the port that heard the call.  The call is
  refused at once with DM.
- **DP4.  Anything else is not ours.**  The frame is ignored.  No DM is
  sent, since on a shared channel most calls are between other
  stations.  An address held only on another port is one of these: a
  call to it is answered on that port and not on this one.  An address
  that only endpoints listing PIDs hold takes no
  calls but its peers', so a call to it from anyone else falls here.

Before any of these, a frame of any kind whose next unrepeated
digipeater is one of the port's digipeat addresses is repeated rather
than received, in the link mode LM1 gives it.  A SABM or SABME whose
next unrepeated digipeater is the address of a listening digipeater
endpoint is not repeated but rung there, ahead of that rule and of ROSE
user access, and the later frames of the circuit it makes go to the
circuit's link without being repeated (DG2, DG4).  The identity's NET/ROM
alias is a name in NODES and not an AX.25 address, so a SABM to it falls
under DP4 unless an endpoint names it.

A NET/ROM CONNECT REQUEST and a ROSE CALL REQUEST follow the same order
without the first rule.  One for an endpoint rings there.  One for an
address the identity holds, with no endpoint, is refused at once, with
the choked CONNECT ACK or a CLEAR REQUEST.  One for any other address is
not for this station, and is forwarded if there is a route for it.  A UI
frame goes to the AX.25 endpoint that matches its destination among
those that list its PID, failing that to the one that matches among
those that list none, or to none, and in any case to the monitor.  A
SABM rings only an endpoint that lists no PID.

**DP5.  I frames go by PID**, on every link and whoever answered it:
0xCF to NET/ROM, 0x01 to ROSE, 0xCE to FlexNet, 0x08 to be reassembled
and then dispatched by the PID within, 0xF0 to the link's text circuit,
and a PID an AX.25 endpoint lists to that PID's circuit on the link.  On
a node that does no FlexNet, 0xCE is a PID that an endpoint may list.  A
FlexNet neighbor marked `relaxed` may send a link time or a probe under
0xF0, and that goes to FlexNet while the link has no text circuit
([flexnet.md](flexnet.md), "Neighbors that run (X)Net").  A
frame under any other PID is dropped and counted.  A link carries at
most one text circuit, at most one circuit for each listed PID, and any
number of layer 3 circuits.  A circuit under a listed PID never holds
the receive window: a frame its client has no room for is acknowledged
and dropped.

**DP6.  Text on a layer 3 link.**  A link accepted under DP1 has no text
circuit.  The first I frame on it with a text PID rings the AX.25
endpoint for that callsign, if there is one, as a call that rides the
link.  `Answer` sends nothing, as the link is already up.  If the call
is rejected or unanswered, or there is no endpoint, the text is
discarded, and `Objects` counts what was.  The link stays up for layer
3, and the next text on it rings again.  A link accepted for a peer
under DP1a is treated the same way: its first text frame rings the
text endpoint, and text nobody takes is discarded with the link kept.
On any link, whoever placed
it, the first I frame under a PID an endpoint lists rings that
endpoint the same way, when the link has no circuit for that PID; the
frame that rang is the first the circuit delivers, and frames under
that PID that arrive while it rings are kept as long as the circuit
has room.

**DP7.  Layer 3 on a text link.**  NET/ROM or ROSE frames that arrive on
a link accepted under DP2 go to layer 3, and the text circuit is
untouched.  ROSE takes only those that arrive on a link at the ROSE
node's own AX.25 address, and drops the rest.

**DP8.  A shared link ends when nothing uses it.**  A text circuit that
disconnects while layer 3 still uses its link closes once its data is
acknowledged, and no DISC is sent; one that is aborted, or whose client
goes, leaves the link up as well.  Layer 3 uses a link while a NET/ROM
or ROSE circuit's traffic rides it, or while routing keeps it up, as it
does a link accepted under DP1 until its first frame has come, and one to
a neighbor that a static route names.  packetd sends DISC when neither a text circuit, nor layer 3, nor the circuit
of an endpoint that lists a PID uses the link.  A circuit under a
listed PID that disconnects while anything else uses its link closes
once its data is acknowledged, as a text circuit does, and sends no
DISC; one whose client goes ends alone as well.  The last thing on a
link to end takes the link down with it.  A link accepted for a peer
under DP1a, with no circuit on it yet, is in use until no frame under a
PID a client may list has gone either way on it for five minutes, the
measure the router uses.  Once a circuit has been on it, or a network
layer has begun to use it, the rest of this rule governs.

The network layers judge for themselves whether they use a link.  The
router finishes with one when none of this node's NET/ROM circuits is
routed over it, no static route names its neighbor, and no NET/ROM frame
has gone either way on it for five minutes.  The wait is for the
circuits of other nodes, whose frames this node passes on without knowing when a
circuit ends.  ROSE finishes with a link when it has no call on it, its
own or one switched through, and the link has been as quiet for as long.
It never finishes with the link to a neighbor that a ROSE route names,
and counts the five minutes afresh from when the last such route goes.
X.25 takes the loss of the link under the packet layer as an out of
order condition that clears every call (4.6.2, 4.6.3), and Linux does
the same: it clears every call through the neighbor, waits out a
120-second failure timer, and switches no call toward the neighbor
until the link is up and restarted again, which it does not bring about
itself for a call in transit.  The five quiet minutes are NET/ROM's
number, chosen for circuits whose ends this node cannot see; ROSE keeps
them only for a link to a station no route names, such as one that
called in.

A port's `kill_timeout` disconnects a link that has carried no data for
that long, unless a network layer still uses it.  Data is what the link
sends and what it delivers, in either direction, for a text circuit, a
circuit under a listed PID or a network layer alike.  Until a network layer
has finished with a link, the timer ends only what clients have on it.
When a text circuit, or a circuit under a listed PID, is on such a link
and the link has carried no data for the length of `kill_timeout`, the
circuit ends as idle, no DISC is sent, and the link stays up for the
network layer.  What the circuit wrote that the transmit window had not
taken is dropped, so it does not go out after the circuit has closed or
hold up a later circuit under the same PID (urf-knn.68.433).  A circuit
that starts later has the whole of `kill_timeout` from its start.  So the
link to a neighbor that a ROSE route or a static NET/ROM route names
stays up however quiet it is.  A link to any other NET/ROM neighbor is
disconnected as soon as the router has finished with it, if nobody else has
a place on it.  It does not matter which end placed the link.  AX.25 lets
either station disconnect one (6.3.4), and it is layer 3 that asks for that.
A link accepted for a network layer that has not used it yet waits for the
first frame, though a text circuit comes and goes meanwhile, and
`kill_timeout` ends it if none comes (urf-knn.68.539).

A network layer that has finished with a link tells the link so.  It is
closed once the neighbor has acknowledged what it wrote, or, if nobody else
is on the link, when the link has ended.  A NET/ROM or ROSE frame from the
neighbor puts the link in use again, and brings the network layer a new end
of it.  When the network layer itself next has something for the neighbor, it does not
write to the end it has finished with, since the DISC may already be out.
It asks for the link as it would ask for one to a neighbor it has none
to, and keeps what it has to send until it is told that the link is up.
Where no DISC has gone, because somebody else uses the link or
the neighbor has not acknowledged everything, the link stays up and the
network layer is told so at once.  Where the DISC is out, the request
waits until the neighbor has answered it, or has been given up on, and a
new link is then placed.  ROSE restarts the interface in both cases,
which clears nothing, because it lets go only of a link that has no call.
When the link does come down, DISC waits until what was sent has been
acknowledged, and the router does not count the end as a loss: the
neighbor keeps its quality, and so do the routes through it.

A client's call to a station whose link has its DISC out waits in the
same way.  The link's thread leaves requests for the link where they are
while it waits for the answer to its DISC, and hands them back to the
switch when the link has ended, so each is placed as a call to a station
there is no link to.  When packetd is stopping, no new link is placed and
the call is told so.

When the configuration removes ROSE, or builds it again, its end of each
link goes as any other does.  The CLEAR REQUEST packets it gave the link
for the calls it had are sent, and acknowledged, before a DISC.  If the
link stays up for somebody else, they go before anything that the ROSE
built in its place writes.

A far end's DISC or DM ends the link, its text circuit, and every
circuit under a listed PID on it.  NET/ROM
circuits riding it are rerouted where a route remains, and end with
`PORT_DOWN` where none does, as ROSE circuits do.

**DP9.  Links out.**  packetd's own links to its neighbors, and the
NET/ROM, ROSE and FlexNet frames it originates, are from the identity's node
callsign, ROSE L2 callsign and FlexNet node's lowest address.

**BN2.  Where a call comes from.**  The endpoint gives the source: an
address for AX.25 and NET/ROM, with the SSID from the request if the
endpoint leaves it open, and for ROSE an X.121 address and a callsign.
An address belongs to the client whose endpoint is the most specific for
it, so while one client holds `KZ2X` with any SSID and another has bound
`KZ2X-7`, a call the first places as `KZ2X-7` is refused with `IN_USE`.
An AX.25 endpoint that only places calls holds no address, so any number
of clients may call from one address through such endpoints, also while
another client answers there.  Its calls name no PID, because a listed
PID belongs to the client that holds it.  A second link between the same
two stations on a port still fails with `ALREADY_LINKED`, whoever asks
for it.
An AX.25 call that names a port must name one its endpoint is bound on,
and one that names none is routed as though the station had no other
ports; the loopback is open to every endpoint.  A ROSE endpoint may be
bound to any address, but a call from one that is neither the node's own
nor one it covers is refused as `NOT_CONFIGURED`.

**BN3 to BN5.  Unconnected packets.**  A port's largest frame is its N1
in the mode a frame goes in, and bounds the information field of a UI or
raw frame.  Its largest ARNGLL packet (`Mac::largest_arngll_packet`)
bounds the payload of an ARNGLL frame, whatever mode the client names.
The paclen that is published with it is the port's `paclen`, or the
largest frame where that is shorter.  It counts no digipeaters, so a
client subtracts seven octets for each one in its path, and it does not
bound what a client may send.  The loopback takes no unconnected
packets, and naming it is `NO_SUCH_PORT`.  Received packets go through
the table that rings calls, so one rule says which endpoint is the most
specific.  A packet and a call that arrive at an endpoint are queued
together and keep their order.

A port acknowledges an ARNGLL frame sent to an address bound on it, as
it does one sent to its own, once the endpoint has a `Listen` open: the
acknowledgment says that the station has the frame, and the endpoint
counts what its client is too slow to take.  While an endpoint is bound
to an address, the port's own included, and nobody listens on it, a frame
sent there is dropped without an acknowledgment.  A frame sent to a
multicast group is not acknowledged, and one that no endpoint on its
port has named goes to none.  A client that gives up on a `SendPkt`
waiting for an acknowledgment stops the resending.  On a secured port, a
destination with which no key is shared, and a payload that cannot be
sealed, are malformed, and a frame counter that is used up or cannot be
saved is `NO_ROOM`.  An ARNGLL packet goes in the mode that it names.  One
that names a framing which an ARNGLL frame cannot have, FX.25 and IL2P among
them, is malformed.

**A smaller MTU announced.**  A beacon's PHY-MTU bounds a whole ARNGLL
frame, so what a port publishes as its largest ARNGLL packet is that MTU
less the longest ARNGLL header, and on a secured port less the security
fields too, or the figure that the port is configured with (`config`
above) when that is smaller.  The specification allows no PHY-MTU under
127, and `PhyMtu`, the type of an announced MTU, holds none: a beacon
that gives a smaller one is read as if it gave none, so it bounds
nothing.  The longest header with its security fields is 50 octets, so
what is left is always long enough for a packet.  No framing bounds an
ARNGLL frame, because raw HDLC, the only one it has today, sets no limit
of its own.  The largest ARNGLL packet is therefore the same whatever
the port's default mode: on a port that configures none it is 256 where
that mode is IEEE 802.15.4, as it is where the mode is HDLC.  What IL2P
and IEEE 802.15.4 carry bounds AX.25 frames, so the largest frame
published is at most 1006 where the default mode is IL2P and 108 where
it is IEEE 802.15.4.  An announced MTU brings down the largest frame and
the paclen too, to the largest ARNGLL packet that it leaves.  A frame
that a switch sends on to the port is held to the same figure
(`carries_arngll`).  Only a beacon of the port's own network counts,
meaning one that names the same network id, or none when the port has
none.  A secured port hears unsecured beacons, since that is how
stations are found, but it takes an MTU only from a secured one;
otherwise any station could cut its frames short.  Of several stations'
announcements the smallest holds.  A station's announcement lasts until
its next beacon, which replaces it, or for an hour, so that a station
which has gone does not bound the port for good; at most 64 stations'
are remembered.  The bound is on packets sent from then on.  It does not
change the N1 of an AX.25 circuit, which the two ends settled between
them.

**DL1.  A dialed call's stream.**  `Connect` answers once the call has
been placed, has failed for a reason of the station's own such as having
no route, or has been refused as a request.  A refused request makes no
call.  A call's task (`api::dialing`) holds the link's session until the
call is over, and lasts no longer than the stream: when the stream is
dropped, the session is hung up, which abandons the call as the protocol
has it.  The stream queues every report of the call's progress for a
client that is slow to read; the call's retries bound how many there are.

When the call connects, its circuit goes into the table and `Connected`
onto the stream.  If the stream ends with `Connected` still queued, the
client cannot have learned of the circuit, so it is taken out of the
table again, which disconnects it.  A `Connected` that packetd has
already handed to the connection counts as delivered, and that is why a
client that gives up on a call sends `Reject` and reads to the end of the
stream, as the client library does when a program drops its call.

Each circuit keeps the number of the call it came from.  A `Reject` of a
call that is over finds by that number whether the call became a circuit
that is still there, and answers that it connected; otherwise it answers
that the call has ended.

**RG1.  Every call is routed**, by the first of these that gives a
route:

1. the route the request gives;
2. the loopback route of a name bound at this station;
3. a configured neighbor or route for the destination;
4. for NET/ROM, a route learned from NODES or INP3;
5. for AX.25, the neighbor through which FlexNet reaches the destination,
   if the call's endpoint may use that neighbor's port, with the FlexNet
   node's address as a digipeater already passed when the call's source is
   not in the node's range ("Calls placed from here" in
   [flexnet.md](flexnet.md));
6. for AX.25, the port whose callsign is the call's source, the lowest
   numbered if there are several.

A destination configured as a neighbor on several ports is called on the
lowest numbered, by the path configured there.  Digipeaters given
without a port are looked up by the first of them, and where it is no
configured neighbor the call goes by the last rule, with the path as
given.  The port `LOCAL` is the loopback, which has no digipeaters.

A call placed for another station by a digipeater endpoint carries the
digipeaters it has passed as well as those ahead of it.  When the path
found for it would make them more than eight together, the call has no
route.

**Configured neighbors.**  `Stack` holds them, with the ROSE routes that
name them, so that a neighbor and the routes through it change together.
A neighbor's path is the way to it for a link that NET/ROM or ROSE
places and for a call that names no route of its own.  Its mode is for
frames whose next hop it is, so a neighbor reached through a digipeater
is sent to in the digipeater's mode, which is given by making the
digipeater a neighbor too.  A change applies to links placed after it.
The mode must be one the port offers when the neighbor is added, and
until its modem has answered a port offers only its default.  A neighbor
with NET/ROM settings has a static route, locked at the quality given,
or else at the port's, or else at the node's; taking the settings away
unlocks it, and what NODES then teach of it applies.  A quality is from 1
to 255, 0 being in NET/ROM a route that is not there.

**Routes.**  `RouteStat` lists the NET/ROM destinations as the router
holds them, one entry for each way to a node, with the INP3 ways first
at the quality their time and hops are worth; the ROSE routes in the
order they were added; the ROSE nodes that the station names, each with
its X.121 address and its AX.25 address, in the order they were added;
the FlexNet destinations as the FlexNet thread holds them, each with its
range of SSIDs, its cost, the neighbor it is reached through and whether
it is held down; and the name of each AX.25, NET/ROM and ROSE endpoint
as it was bound, since a call to one is answered over the loopback.  A
configured neighbor is itself a destination, which was not learned, so
`RouteRemove` does not forget it and answers `ROUTE_NOT_FOUND`; taking
its NET/ROM settings away does.  While no NET/ROM node is named there
are no destinations to list or forget.

**Named ROSE nodes.**  `Stack` keeps the ROSE nodes that the station names
with the ROSE routes.  They route nothing: they are there so that every
client can read them in `RouteStat`, and a client that calls a node by name
gives packetd the address.  An AX.25 address names one node, so adding it
again with another X.121 address replaces the first, and two AX.25
addresses may name one X.121 address.  `RouteRemove` takes both addresses
of the node, and answers `ROUTE_NOT_FOUND` when there is no such node.  A
packetd with no `rose` block refuses a named node, as it does a ROSE route.

**Options.**  What a client asks of an AX.25 link replaces, for that
link, what its port is configured with, and the link is set up and
negotiated from there.  N1 is never more than the port's own, which is
the longest I field the port carries, and T2 is never longer than T1.

The window is not replaced in that way.  The one a client asks for is
where the link starts, and it bounds only what the link sends
(`LinkContext::window`).  The link sends no more at once than the port's
own window, than the peer said it takes if an XID was exchanged, and
than the link's modulus can count, whichever is least.  That limit is
the same as the circuit is set up and while it runs, so a client that
asked for less at first may ask for more later.  What the link receives,
and the window it offers in an XID, are the port's whatever the client
asked for, and what was asked for holds when the peer starts the link
over.

The options of an `Answer` come after any XID the caller sent first, so
they can lower what it settled and not raise it.  An N1 given with an
`Answer` bounds the I fields the link sends.  The caller was told its
own limit before the answer came, so what it sends is still held to that
one (`LinkContext::ask`).

On a NET/ROM circuit, the window is the one proposed, or with an `Answer`
the most accepted.  T1 is the least the transport timeout is, whatever
the round trip measured, and what the connect request tells the far end;
backed off, it goes no higher than ten minutes or the T1 asked for,
whichever is longer.  Paclen is never more than the node's own, nor than
what the links toward the circuit's node carry of this station's traffic.

On a ROSE call, T1, T2, T3, the hold-back and the idle timeout replace the
node's own.  Paclen is never more than the node's own, nor than one DATA
packet of this station's that the link to the neighbor carries.  An
`Answer` gives all of these as the
call is accepted, so T1, which times a CALL REQUEST, has nothing left to
do there.  A ROSE call names digipeaters for each side: those through
which the switch at the called address is to reach the station called, and
those through which the caller reached its own switch.  Both go in the
CALL REQUEST and take no part in routing it, so a call to a name bound
here rings here whatever they are.

**Options on a live circuit.**  These can change while a circuit runs: on
AX.25, paclen, the window, N2, T1, T2, T3 and the idle timeout; on
NET/ROM, every option; on ROSE, T2, T3, the hold-back, the idle timeout
and paclen.
The rest are settled as the circuit is set up.  An AX.25 circuit's PID is
the one its call was placed or answered with.  AX.25's version,
compression and N1 are what SABME and XID agreed: N1 is the longest I
field the peer said it takes, or less where the client asked for less,
and the largest packet the circuit reports follows from it, so a client
that wants shorter frames lowers paclen.  ROSE's T1 times only a CALL
REQUEST.  Where a call rides a link already up, an `Answer` may give
what can change and nothing else.  A `Connect` that would join such a
link is held to the same rule (`Rings::may_join`).  Only the switch can
tell whether there is a link to join, so the service asks the rule
first and gives the switch what it says (`IfLinked`): the call either
joins the link or is refused with `NOT_LIVE`, and where there is no link
the options go into setting one up (urf-knn.68.379).

A request to change an option is taken from the client's writes in its
turn, by the thread that runs the circuit, and so follows the data
written before it.  The answer is the value then in effect.  A window
bounds what we have out and has the limit described above for the one
asked for at setup; lowered below what is out, it waits for
acknowledgments.  On AX.25, paclen goes no higher than the link's own,
which is the port's `paclen` or less; NET/ROM's goes no higher than
the node's own or than what the links toward the circuit's node carry of this
station's traffic;
ROSE's no higher than the node's own or than one DATA packet of this
station's that the neighbor's link carries.  T2 goes
no higher than T1.  A
protocol timer already running runs out as it was started, and the new
value times the next.  The idle timeout is the exception: it runs from
the change, or, on a ROSE call that is being reset, from the end of the
reset.  A link that carries NET/ROM or ROSE beside a client's text
has one window and one set of timers, so what the client sets there
holds for all of it, and paclen for the client's packets only.

On an AX.25 link with segmentation a packet goes in segments no longer
than paclen, so that it arrives whole.  A packet that would need more
than the 128 segments the header can count goes in the shortest that
carry it, up to N1, whatever paclen says.  Without segmentation a packet
longer than paclen goes in several I frames, each a packet to the far
end.  A packet under a listed PID, or under any PID but text on a circuit
of every PID, is not cut in that way, because its protocol could not put
it back together: it goes whole, whatever paclen says.  Each circuit on a link has a paclen of its own.

**A circuit's stream.**  One task owns each circuit from the call's
connection until the circuit is gone.  Until the client attaches, the
task reads nothing from the link, so what arrives stays in the link's
receive window, where it holds the far end off; once the client has, the
task reads the link only when the stream has taken what it was last
sent.  In the other direction it reads one message at a time: a packet
is accepted and counted as it is read, and waits there for the link's
queue to have room, and a control is answered before the next message is
read.  A client that has left seven answers unread is read no further
until it takes one.

However the stream ends, the circuit is disconnected in order.  The
client may finish its side, which leaves it reading until `Closed`; it
may drop the stream or lose its connection, after which the task
discards what the far end sends; or packetd may refuse something the
client wrote.  In each case the packet that was waiting for room goes
first, and the request to disconnect behind it.

An `Abort` comes to the task apart from the stream.  A packet waiting
for room is dropped, an option waiting for its answer is refused with
`NOT_LIVE`, so that every control is answered, and what the far end had
already sent is still read before `Closed`.  An abort of a circuit that
was never attached leaves nothing to read: the circuit is gone once its
link is down, or at once if the link has ended already.

A circuit whose client's registration ends is disconnected in order too.
If its stream is still open, the stream carries what the far end sends
until the disconnect completes, and then `Closed` with `OWNER_GONE`.  A
link that had already ended when the client asked to disconnect or
abort, or when its registration ended, reports what ended it.

**RG2.  Loopback.**  Binding a name adds its loopback route and closing
the endpoint removes it.  A call that takes it rings, and is answered,
rejected or abandoned, as one off the air is, without anything going on
the air.  The request's own route comes first, so that a call to a local
name through a digipeater goes out and comes back.  The loopback is
reported as a wire, the port `LOCAL`, with a bit rate of 0, since it has
none, and a largest frame, a largest ARNGLL packet and a paclen of
65,535 bytes.  No protocol runs on it, so an AX.25 circuit over it
reports no version or modulus, a window of 0, and its largest packet,
32,639 bytes, as its N1 and paclen; a ROSE circuit reports channel 0.
Each end has an idle timeout and a paclen of its own, and AX.25's has a
PID.  The first end whose idle timeout runs out with nothing written
either way ends the circuit.  Any other option is refused, to set or to
read, with `NOT_LIVE`.

**RG3.  NET/ROM aliases.**  An alias resolves to the node advertising it
whose route is best, and among equals to the lowest callsign.  When the
request names a first neighbor, only nodes reachable through it are
considered.  An alias this station advertises is its own, unless the
request names a first neighbor.

For NET/ROM, configured and learned routes are kept in one table, where a
configured one has the quality it was given, and the best of them is
used: rules 3 and 4 are one lookup.  A first neighbor the request names
carries the call even where the table has no route through it.  Named
without a port, it is the neighbor of that callsign, and if it is one on
several ports the request does not say enough.  When the link to it
fails, an established circuit carries on over another neighbor's route
if the table has one, and ends with `PORT_DOWN` if it has none, while a
call still being placed keeps to the neighbor it was given until
its attempts run out.

**How a frame was received** is what its modem reports.  A modem that
gives no signal report, as one on a wire does not, leaves the details
out altogether, since a level of zero would be a false reading.  The
mode is left out when the modem does not name both its modulation and
its framing, and the number of corrected symbols is given only for a
framing that corrects errors: FX.25, IL2P, and IL2P with its CRC.

**LM1.  A frame's link mode** is, in this order, the one it was given,
by its circuit or by the request that sent it; that of the configured
neighbor it goes to next, meaning its first unrepeated digipeater, or
else its destination; and the port's default.  An address in the range that
a FlexNet neighbor's hello gives is that neighbor, unless it is configured
as a neighbor itself.  A frame being repeated
was given none: the mode it arrived in does not count, so it may go on in
a different mode.

An AX.25 circuit's mode is settled when the circuit is set up, and its
bit rate with it, from which T1 is reckoned; what is configured for the
neighbor afterwards changes neither.  A frame sent in direct answer to
another, such as the DM that refuses a call, belongs to the exchange the
other station began, and is given the mode that station used.  An ARNGLL
acknowledgment belongs to one too, and is given the modulation that station
used but not its framing.  Where a frame is heard on one port and answered on
another, the mode it was heard in says nothing of the second port and is not
used.  The neighbors are AX.25 stations, so an
ARNGLL frame given no modulation goes in that of the port's default.  Its
framing is always named by its sender, and raw HDLC is the only one there is
today ("`port` and `port_thread`").  The link that a NET/ROM or ROSE circuit
runs over is reported in the mode that link is in.

**LM2.  What is learned chooses no mode.**  The mode a station was heard
in informs routing and shaping, and `NeighborStat` shows it.  Choosing
by it would entrench whatever the stations around us happen to use.

**LM3.  The modes a port offers** are its default, which comes first,
and every pairing of a modulation and a framing that its modem lists for
the channel, except that IEEE 802.15.4 goes only with O-QPSK.  A modem is
asked each time its stream comes up.  Until it has answered, and when it
does not list its channels, the port offers its default alone; when the
modem goes away, what it last listed stands.  A wire offers no modes.
When the answer changes what the port offers, every endpoint that
answers on the port is sent one `PortChanged`.  It goes only to a
`Listen` that is open, since a client that opens one later reads the
port's description with `Ports`.

**LM4** is packet-api.md's: a circuit keeps the mode it was set up in.  A call that would ride a link
already up takes that link's mode, and naming another fails with
`ALREADY_LINKED`.

**The neighbor table.**  packetd learns neighbors from what it hears and
keeps, for each one learned or configured, what it has observed: the
mode heard, the frames and bytes carried, and over a recent window the
signal level, the signal-to-noise ratio, the Reed-Solomon corrections
and the retries.  It routes and shapes traffic by that picture, within
LM2.

Each port keeps the picture of the stations on it.  A frame received is
put down to the station that transmitted it, which is the last
digipeater marked as having repeated it, or else its source.  A hop that
is a spent n-N alias, such as `WIDE2`, is nobody's callsign and is passed
over, and a frame repeated by no digipeater that gave its callsign is put
down to nobody.  A frame sent is put down to its next hop.  A neighbor
configured through digipeaters is also given the frames it is the source
or the destination of, but no mode and no conditions, since it was not
itself heard.  This station's own frames, heard again, teach nothing, and
neither do ARNGLL's, whose stations are not AX.25 neighbors.

A station becomes a neighbor by being heard, not by being sent to.  A
learned one is kept for a day after it was last heard, and a port keeps
256 of them, giving up the one heard longest ago for a new one.  A
configured neighbor's figures are kept as long as it is configured.  The
conditions cover the last five to ten minutes: the level and the
signal-to-noise ratio are the means over the frames received with a
reception report, and the retries are the information frames sent again
to that station.  A station from which no such frame came in that time has no
conditions, which is always so on a port whose modem reports none.
The quality is the one NET/ROM gives the neighbor.  The ROSE thread is
asked for the state of its neighbors (`rose::Handle::neighbors`), which
are those its routes name and those it has a link with.  It answers with
the instants at which the restart is asked for again and the neighbor
stops being out of order, and `NeighborStat` turns each into the time
left as it replies.  Every call that holds a channel to the neighbor is
counted, whether it is a session's, one side of a switched call, or one
whose session or other side is gone while its clear is unconfirmed.

#### The circuit specification

[circuit_lifecycle.tla](/docs/packetd/formal/circuit_lifecycle.tla)
specifies one call, from a `Connect` or a ringing call until it has
closed, across the client, packetd and the far station.  The
specification holds no prose; this is its explanation, and the two
change together.

Data is counted, not named.  The client writes whole pieces, which
packetd accepts at once (`written`), and the far end acknowledges them
in order (`farGot`).  What the far end sends waits in packetd, at most
`Window` pieces of it (`buf`), until the client attaches and the stream
has room for it.  A circuit that names a PID an endpoint lists
(`NamesPid`) does not hold the far end off: a piece that finds the
window full is dropped, and in its place the client is told of the
loss (`lost`), in order with the data, as the circuit's stream reports
`Dropped`.

The specification follows one call.  A link packetd accepts for an
endpoint's peer before any circuit is on it is not a call, so OW1's
allowance for it, five quiet minutes and then DISC, is the link
thread's and is tested there.

Four streams end on their own, in any order: `Register` (`conn`),
`Listen` (`listen`), the one that brings a call's outcome (`outcome`),
which is `Connect`'s or the reply to `Answer`, and `Attach` (`attach`).
None of them opens again.  A lost connection is all of them ending, one
after another, so the specification has no step for it.  Whatever a
stream was holding up ends with it: a call ringing on the endpoint is
rejected, a call being placed is abandoned, and a circuit is
disconnected in order, whether the client had attached it or had yet to
read that it connected.  What arrives for a circuit whose stream is over
is discarded.

An abort needs only that the client knows the circuit, and not that it
has attached it.  An abandoned AX.25 call follows SDL C4.2: the link
goes on asking, and DISC answers a UA.

The invariants are these:

* **AnswersAfterAnswer** (AN2, AN3).  No UA goes to a ringing call before
  a client answers it.
* **AnsweredOnce** (AN3, AN4).  A ringing call is answered or rejected
  once: by the client, by the answer time running out, or because its
  endpoint or its client has gone.
* **GoodbyeLosesNothing** (LC2, ST2).  A circuit closed by an orderly
  disconnect, whether the client asked for it, its stream ended, or the
  client's registration did, has had everything the client wrote
  acknowledged by the far end.
* **NothingLostUnsaid** (ST3, ST4, LC7).  A client that reads `Closed`
  has read everything the far end sent, including what came before it
  attached, or, on a circuit that names a PID, has been told of the loss
  of each piece it did not read.
* **ResetsTold** (LC9).  A client that reads `Closed` has read every
  reset before it.
* **ClosedIsLast** (LC8).  Nothing follows `Closed` on a stream.
* **NeverConnectedOnceAbandoned** (LC4).  A client that abandoned a
  dialed call never reads `Connected`.
* **CauseKept** (LC7).  A closed circuit's cause does not change.
* **RingsAListener** (AN6).  A call rings only while the `Listen` stream of
  its endpoint is open.  A call that has been handed over is not in this
  specification.
* **Owned** (OW1).  Every established link belongs to a circuit of a
  live client that is attached to it, or has yet to attach and has read
  that it connected or still can, or else is being torn down by packetd.
* **OwnerGoneEnds**, under fairness for the timers.  Once its client has
  gone, each of its calls and circuits ends and its link comes down.
* **UnownedEnds** (OW1), under fairness for the timers.  Every link
  without an owner is eventually closed.

Each negative configuration changes one thing and must violate what its
manifest names.

#### The hand-over specification

[call_handover.tla](/docs/packetd/formal/call_handover.tla) specifies a
ringing call that is handed from one client to another (AN9, `Hand` in
[packet-api.md](packet-api.md)).  Its commentary lists the properties.  It
is a module of its own because `circuit_lifecycle.tla` has one client, and
in that module a call may ring only while that client listens.

The new client's end of the connection may never be read, may be read by a
program that ends before it registers, or may be registered on, and the
client that had the call may still have an answer, a refusal or a second
hand-over on its way.  The code settles all of these by having one task
own the call (`api::ringing::Call`).  The task takes one request at a time.
To hand the call over it replaces its mailbox, so that what waited in the
old one is answered `ENDED`, and goes on with the same caller and the same
answer time, under the new client's end in place of the endpoint's.

#### The end-cause specification

[end_cause.tla](/docs/packetd/formal/end_cause.tla) specifies the cause a
client is told when its circuit ends (urf-knn.68.496).  Its commentary
lists the events beneath the circuit and the properties, which are taken
from [packet-api.md](packet-api.md).  It covers a text circuit, a circuit
under a PID of its own and a network layer on one AX.25 link, a NET/ROM
circuit, and a call over the loopback.  The code that it specifies is
described next.

#### The end of a circuit

The cause a client is told depends on three things: what happened, whether
the client had asked to disconnect, and whether the far end still owed it
an acknowledgment.  The first is `session::Closed`, which the link thread,
the router, the ROSE thread or the loopback gives.  The other two belong to
the client, and the task that serves its circuit knows them
(`api::circuit::Task`).  `rings::Ended` holds the three, and
`Ended::cause` is the one place where they become a cause.  Each protocol
only names the result as its own messages do (`Rings::ended`)
(urf-knn.68.499).

A write may wait in the circuit's task, in the session's queue, in the
link's or the circuit's queue, or on the air, and nothing below the task
sees all four.  So no layer is asked whether its queue is empty.  The task
counts the writes it has accepted, and the link thread, the router and the
loopback report how many of them the far end has acknowledged
(`session::Figures::acknowledged`).  The client is owed something if the
first number is greater than the second.  A write that is split into
several frames counts once the last of them is acknowledged, and a write
that is lost, as when the far end resets the link, never counts.  The
figures are reported before the end is, so the task has the last count when
it hears of the end.  On the loopback a write is acknowledged when it is
passed to the other end.  A ROSE call does not count, since a client is
told the cause and diagnostic of the clear, and these say nothing of
acknowledgment.

| What happened | The client had not asked | It had asked, and is owed nothing | It had asked, and is owed something |
|---|---|---|---|
| `Normal` | disconnected | shut down | disconnected |
| `NoLink` | DM, all acknowledged; reset if it is owed something | shut down | reset |
| `Local` | shut down | shut down | shut down |
| `Timeout` | timed out | shut down, unacknowledged | shut down, unacknowledged |

`Reset`, `FrameReject` and `Cleared` are told as they are, and a reason of
packetd's own, such as `LinkFailure`, `Idle` or `DaemonShutdown`, is told as
that.  NET/ROM has no DM.  The cause is worked out once, when the end is
first heard of or asked about, and is kept: a client may write, or abort,
before it has read of the end, and neither changes why the circuit ended.

What happened is one thing, and everyone on the call is told it.  When
packetd can start no thread for a link or for a loopback call,
`served::thread_for` gives back what the thread was to serve, and the
caller, the listener that it rings and whoever has joined the link since
are all told `NoRoom`.  A peer whose request asked for the link is answered
with DM (urf-knn.68.523).

#### The users of a link

Three kinds of user share an AX.25 link: a text circuit, circuits under
the PIDs that endpoints list, and the three network layers, NET/ROM, ROSE
and FlexNet.  AX.25 2.2 has one user above a link, so how several share it
is this node's own rule (urf-knn.68.511).  The link thread keeps them in one
collection, a map from the place a user has on the link (`Writer`: text, a
network layer, or a PID) to the user.  A place has one user at a time.

A user is the same thing whatever its kind.  It has its end of the session,
the paclen it asked for, whether it has been told that the link is up,
whether it has asked to leave, its counts of writes taken and acknowledged
and of resets, and what it has still to read.  Each of these things is done
in one function for all of them:

- **It joins.**  `Served` says the place, the end and the paclen.  A place
  that is taken is refused with `AlreadyLinked`, and a text circuit where a
  network layer has its end is refused with `InternodeLink`.  The user is
  told that the link is up, now or when it comes up.  In two cases the place
  may be taken and the new user is not refused.  One is a network layer whose
  last end has asked to leave and still waits for an acknowledgment, and the
  other is a call from the peer that is accepted here as a text circuit.
- **Another takes its place.**  The new user has a number, a paclen and
  counts of its own.  The one that was there is closed at once, and reads
  what had arrived for it.  What it wrote is still owed to the peer and goes
  before anything that the new user writes.  If it was a stream, what it had
  not yet sent is cut into frames and queued at that moment.  The link keeps
  only its place, its number and its count of polls (`Departed`), until the
  peer has acknowledged its writes or has taken none of them for N2 polls.
  When the link starts over, its writes are lost or go again by the rule for
  its place.  They are dropped when a network layer in the same place gives
  the link up, and when ROSE is given a new end.
- **It writes.**  The queue holds each write with the number of the user
  that wrote it, and not only its place.  A frame on the air cannot be
  taken back, so writes of a user that has gone may still be acknowledged
  after another has taken its place, and those acknowledgments are not the
  new one's (urf-knn.68.526).
- **The link starts over.**  Either what a user had on the air goes again,
  or it is lost and the user is told of a reset, which its figures count.
  The writes of the text circuit are lost on every restart, and everyone's
  are lost when the link was let go with DISC and asked for again.  One
  function decides this for the queue and for what the user is told, so the
  two cannot disagree.  A circuit that asked for the reset has it counted
  but not told.  ROSE is not told of a reset, because it does not stay a
  user through one: what it wrote is lost, also what was still waiting, and
  it is given a new end, as a new user of the link
  (`LinkThread::give_rose_a_new_end`).  If it had asked to leave it is
  given none, and is closed, since nothing of its is left to send.  The
  neighbor's `calls_survive_link_reset` option has ROSE treated as the other
  network layers are, except after DISC (rose-x25-interfaces.md,
  "Restarts").
- **It loses what the peer sent.**  Segments, or a compressed batch, that do
  not make a whole are lost to the user that would have read the whole, the
  one that takes the PID they were under, and nobody else is told
  (`LinkThread::tell_of`, urf-knn.68.536).  This is the same whatever cut
  them off: another frame, a restart, the user leaving, or the end of the
  link.  Where the PID is not known, as for a segment whose first segment
  never came, the loss is the text circuit's.  A text circuit whose link is
  starting over because it asked, or because of the loss itself, is not told
  of the loss as well.  The network layers are not told.  They number their
  own packets and find the gap from that.
- **It leaves.**  A user that asks to leave, or drops its end, writes
  nothing more.  Once all it wrote is acknowledged it is closed, if others
  stay, and otherwise the link is disconnected and it is closed with the
  link.  This holds for a link that a neighbor placed as well, once a network
  layer has used it.  If the peer takes nothing of its writes for N2 polls it
  is given up as a timeout.  A client that aborts its circuit is closed at
  once.  That says nothing of the link, so others on it notice nothing, and
  with nobody left the link is disconnected.  Unless another user takes its
  place, what a user that is closed had waiting leaves the queue with it.
  Segments that were arriving for a circuit under a PID go on being put
  together after it has been told of them, because the rest of them would
  otherwise be taken for a loss of the text circuit's.
- **A network layer gives the link up.**  To close is to leave the link.
  To abort, for a network layer, is to say that the link no longer works:
  the neighbor answers no RTT message, or does not take what it is sent.
  The layer drops what it held of the neighbor, and the neighbor has to drop
  what it held in turn, which it does only when it sees the link start over
  or end.  So the link starts over if anyone else is on it, and is
  disconnected if nobody is (`LinkThread::abort`,
  `Writer::aborts_the_link`).  The others see an ordinary restart, as in the
  item above, and if the neighbor does not answer it the link ends for all
  of them after N2 tries.  A layer that leaves for any other reason, as when
  its link is quiet, packetd stops, or a FlexNet neighbor sends no hello,
  closes (urf-knn.68.535, urf-fxq.25).
- **The link ends.**  Every user is taken from the collection, the link
  gives up its place in the switch's table, and then each user is given
  what it has not read and the cause.  A client that has read `Closed` can
  therefore call the same station again at once.

A network layer that has finished with a link follows the same rule.  It is
closed once what it wrote is acknowledged, also on a link that a text
circuit keeps up, and does not wait to hear that link end.  A later frame
of its protocol, or a later call of its own, gives it a new end, as the
first did.

The end of a network layer that finished is `Closed`, as it is for any
user, and `neighbor::Links` takes it for a link that it let go and not for
one that failed.  A restart that lost what NET/ROM or FlexNet had on the
air reaches it as a reset, and `Links::poll` says which links were reset:
its tap has the restart in its place among the frames, and at the reset
NET/ROM measures the interlink again.

Four things differ by kind, and each is decided from the user's place in
one function:

| | Text | Under a PID | Network layer |
|---|---|---|---|
| What the peer sent and the user has no room for | stays in the receive window, and the peer hears RNR | is dropped, and the user is told how much | stays in the window until the layer's tap has room |
| What it had on the air when the link starts over | is lost | goes again | goes again, but ROSE's is lost unless its calls survive a reset |
| Idle for the kill time | is ended | is ended | keeps the link up |
| An abort | ends the circuit | ends the circuit | gives up the link |

What a user has still to read is one queue of its own: text put together
from segments, a loss, a reset, or a count of frames dropped.  It is read
in the order in which those things happened, and closing the user gives it
the rest.  While something waits there the link looks again every 20 ms for
room, so a user that starts to read is told without waiting for the peer to
send more.  The network layers read their frames from their taps, and hear
of every restart there as well (`FromLink::Up`, and for ROSE
`FromLink::StartedOver`, which brings its new end), because the restart has to
stand between the frames before it and the frames after it, and the order
of a tap and a session is not known.

An option is either the user's or the link's.  Paclen, and whether a text
circuit takes every PID, are the user's and go when it does.  The others
belong to the link, which has one window and one set of timers, and the
last value set holds for everyone.

[link_users.tla](/docs/packetd/formal/link_users.tla) specifies this: that
every write is counted once and for its own user, that whoever loses
something is told, that no link stays as it was once a network layer has
given it up, that nothing waits for a user that has gone, that a user
that asks to leave is closed whoever stays, and that a link that has had
the user it is for, and that nobody is left on, comes down.  In the model a
network layer that comes back is the same user, so the model does not cover
what is still owed for a user whose place another has taken.

### PID Multiplexing and Head-of-Line Blocking

AX.25 PID is per-frame, not per-link.  A single connected-mode link
can move mixed PIDs (e.g., NET/ROM 0xCF and text 0xF0 on the same
connection).  The link thread's drain looks at the PID of the frame
at the head of the receive window before taking it: text (0xF0) is
taken only when the session has room, so what the session cannot
take stays in the window and becomes RNR; NET/ROM (0xCF), ROSE
(0x01) and FlexNet (0xCE) are handed to their taps (`switch::Taps`, given
to every link when it is built, with a tap for each of them that the node
does) with a `try_send`, and a frame a full tap refuses is
kept and offered again, so that what follows it fills the window and
the peer hears RNR until the tap has room.  That holds on a port that
runs the layer.  On one that does not, as when the station has no ROSE
node, nothing reads the tap, so the layer's PID is one that nobody
consumes, and what a link was keeping for the tap is dropped.  What the
layer had not read when it stopped goes with its end of the tap.  A PID an
endpoint lists
goes to that PID's circuit, or is dropped and counted when the circuit
has no room, and a PID nobody consumes is dropped and counted.  Text put together from
segments or decompressed, and word of what the peer sent that could
not be read, wait in order while the session has no room, and the
drain stops there until it does.

The router's end of a link (`Tapped.session`, and the link thread's
user in the place `Layer3(Netrom)`): the first NET/ROM frame tapped off a link the
router did not place brings the router a `session::Session` for that
link, made once, on which it writes NET/ROM back down the link and
hears the link come up or go; a link the router places for a
neighbor (`Handle::place_trying`) is given the router's end at
birth and no text session, and text arriving on it is offered to
nobody: no one called this node, and what arrives is the far end's
connect text, from a node that offered the link to its own listener.
Offered here, this node's prompt would answer that node's, and each
answer the other's for as long as the link stays up.
The router's writes go through the link
thread like a session's, and never block the router: `Writer::try_send`
hands data back when the link has all it can hold.  When the router
drops its end of a link that nothing else uses, the link comes down once
the neighbor has acknowledged what the router wrote.  When a network
layer gives up a link, as the router does for a neighbor that answers no RTT
message or takes nothing of what it is sent and FlexNet does for one that
breaks its protocol, it aborts instead
(`neighbor::Links::forget`), and what waits is dropped.  Both hold for a
link that the neighbor placed as well.  If others use a link that is given
up it starts over ("The users of a link", above).  Otherwise the link
thread sends DISC and waits for the answer, sending it again when T1 runs
out, up to N2 times more, and a network layer that still has its end of the link
hears `Closed` when that wait is over (urf-knn.68.432).

One link per pair of stations on a port, shared: a call to a station a
link on that port already reaches does not build another.  While a call
from the station rings here, a call to it is refused with
`CallRefused::AlreadyLinked`, and so is a link that a network layer
would place to it.  A call under
a PID an endpoint lists joins the link there is
(`switch::Handle::dial_under`, `Served::Circuit`), and the link thread
refuses it with `Closed::AlreadyLinked` only when the link already has
a circuit under that PID.  A text call is handed to the link there is
in the same way, and joins it if the link has no text circuit and
layer 3 does not use it, sending nothing.  Such a call finds a link whose
window, timers and idle timeout are already set, so its session says
that it rides (`session::Session::rides`), and once the link has told it
that it is connected its options are set on the link in turn
(`Session::set_all`), as the options of an `Answer` to a call that rides
a link are.  The link has one window and one set of timers for everyone
on it, and the last value set holds for all.  An option that is settled
only when a link is set up has no effect on a call that joins.  A call
that makes a link brings its options to the link's birth instead,
because setting them again after XID would undo what the two ends agreed
there.

A link is known by its port and the addresses at its two ends (`LinkKey`), so the
same two stations may have a link on each of two ports.  A frame is for
the link on the port it was heard on, if there is one, and otherwise for
that port when it answers to the destination.  The switch hands the
caller's session, or the router's end, to the link there is
(`LinkEntry::attach`, `Served`, the link thread's `Inbox`), which
tells it the link is up, or that the link already serves one of that
kind (`Closed::AlreadyLinked`, `Local::AlreadyLinked`).  A
session handed to a link with NET/ROM or ROSE on it is refused the
same way, with `Closed::InternodeLink`, whose detail says so: LinBPQ
drops text on an internode link, and nothing on the link would tell
a far end of either kind that a session had joined it, so a caller
would wait for a greeting that comes only after it speaks.  Text a
peer sends on such a link it opened is still offered to listeners as
any link's first text frame.  Text nobody takes on a link the router
uses, or a circuit under a listed PID uses, is dropped and the link
kept; on any other link it still brings the link down.

The sequence number space is shared across all PIDs on a link.
A slow consumer on any PID blocks the entire link (RNR is per-link,
not per-PID).  This is a fundamental AX.25 limitation.

NET/ROM mitigates this at L4: its own choke/ack mechanism provides
per-circuit backpressure independent of AX.25 RNR.  When the NET/ROM
consumer is slow, the circuit goes choke, the remote stops sending
0xCF frames, and other PIDs on the same link remain unaffected.
Text sessions lack this — slow text consumers cause head-of-line
blocking for all PIDs on the link.

### Backpressure Summary

```
Layer   Mechanism           Scope
─────   ─────────           ─────
L2      RNR/RR              Per-link (all PIDs blocked)
L4      NET/ROM choke/ack   Per-circuit (only that circuit)
L4      ROSE flow control   Per-virtual-circuit
App     gRPC stream window  Per-circuit, each direction
App     Session channel     Per-circuit, each direction
```

Each layer manages its own flow control independently.  The daemon
bridges them in both directions: IPC backpressure → own_busy/choke →
peer stops, and a full transmit window → session channel → stream
window → client stops.  At L2 that bridge is RNR and nothing else: a
frame is acknowledged when it arrives, so a peer never mistakes a
slow session for a lost frame.
