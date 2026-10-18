# Maker Decomposition

## Problem

`Maker` in `apps/src/session/mode/mod.rs` is a god-interface: 21 flat
fields, a 21-argument constructor with `#[allow(clippy::too_many_arguments)]`,
bundling identity, ports, config, statistics, 5 protocol handles, 5
store handles, and 4 optional service handles.  Each factory method
uses a different subset: `node()` uses 19 fields, `bbs()` uses 4,
`chat()` uses 1, `gateway()` uses 1.

`HttpState` in `apps/src/http/mod.rs` has 20+ pub fields that overlap
almost entirely with Maker, plus the Maker itself — a god-interface
wrapping a god-interface.

Both are constructed in `main.rs` with long argument lists that clone
the same handles into both structs.

## Target

Group Maker's 21 fields into 4 domain-aligned sub-structs.  Maker
holds the sub-structs; its constructor takes 4 arguments instead of 21.
HttpState reuses the same sub-structs.

### Sub-structs

```rust
/// Read-only view of station identity and infrastructure.
#[derive(Clone)]
pub struct StationView {
    pub my_id: station::Id,
    pub my_alias: String,
    pub config: &'static station::Config,
    pub ports: Ports,
    pub port_counters: Arc<PortCounterTable>,
    pub ip_stats: Arc<Mutex<IpStats>>,
    pub monitor_log: MonitorLog,
    pub started_at: Timestamp,
}

/// Protocol task handles — channels to the L2/L3/L4 engine.
#[derive(Clone)]
pub struct ProtocolHandles {
    pub netrom: NetromHandle,
    pub circuit_mux: CircuitMuxHandle,
    pub ax25: ax25::Handle,
    pub sessions: SessionsView,
    pub monitor_tx: broadcast::Sender<MonitorFrame>,
}

/// Data store handles.
#[derive(Clone)]
pub struct StoreHandles {
    pub messages: message_store::Handle,
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
    pub hadr: hadr::Handle,
    pub mheard: mheard_store::Handle,
}

/// Optional service handles — present when configured.
#[derive(Clone)]
pub struct ServiceHandles {
    pub forward: Option<ForwardHandle>,
    pub chat: Option<chat_service::Handle>,
    pub aprs: Option<AprsHandle>,
    pub bbs_config: Option<BbsConfig>,
}
```

### Maker after decomposition

```rust
#[derive(Clone)]
pub struct Maker {
    pub station: StationView,
    pub protocol: ProtocolHandles,
    pub stores: StoreHandles,
    pub services: ServiceHandles,
}

impl Maker {
    pub fn new(
        station: StationView,
        protocol: ProtocolHandles,
        stores: StoreHandles,
        services: ServiceHandles,
    ) -> Self {
        Self { station, protocol, stores, services }
    }
}
```

### HttpState after decomposition

```rust
pub struct HttpState {
    pub station: StationView,
    pub protocol: ProtocolHandles,
    pub stores: StoreHandles,
    pub services: ServiceHandles,
    pub maker: Maker,
    pub auth: AuthService,
}
```

## Why these groups

The groupings mirror how the state is constructed in main.rs and
correspond to domain concepts:

- **StationView** — identity and infrastructure that every consumer
  reads.  Constructed from Station fields at startup, never changes.
- **ProtocolHandles** — channels to the CSP task tree.  Constructed
  when tasks are spawned.
- **StoreHandles** — data persistence channels.  Constructed by
  `open_stores()`.
- **ServiceHandles** — optional subsystems gated by config.  Known
  only after service tasks are spawned.

Each group is independently constructed, independently cloneable, and
independently passable to consumers that need only a subset.

## Factory method field access after decomposition

| Method | Sub-structs used |
|--------|-----------------|
| `node()` | station, protocol, stores, services |
| `bbs()` | stores, services |
| `chat()` | services |
| `gateway()` | station.my_id, protocol.circuit_mux |
| `l2_connect()` | protocol.ax25 |
| `initiate_connect()` | station.my_id, protocol.circuit_mux |
| `fbb_relay()` | none |
| `spawn()` | none |
| `abtp()` | none |

## Execution

1. Define the 4 sub-structs in `apps/src/session/mode/mod.rs`
2. Refactor Maker to hold sub-structs, update factory methods
3. Update construction sites: main.rs, test_helpers.rs
4. Refactor HttpState to reuse the sub-structs
5. Remove `#[allow(clippy::too_many_arguments)]`

Pure refactoring — no behavioral change.  All existing tests must
continue to pass unchanged.

## Non-goals

- Decomposing the Node controller's own deps (that's [composable-commands.md](composable-commands.md)).
- Moving sub-structs to core (they reference apps-layer types).
- Making sub-struct fields private with getters (the types themselves
  provide safety; getters add ceremony without architectural benefit
  within the crate).

## Update: session-daemon phase 1 (2026-09-02)

The session-daemon split ([session-daemon](../../stationd/design/session-daemon.md),
usrv-h6i phase 1) cut this decomposition along the daemon/application
boundary:

- `Maker` keeps the daemon-side groups only: `station: StationView`
  and `engine: EngineHandles` (né `ProtocolHandles`; the protocol
  task handles collapsed to the `Connector` seam during extraction).
  Constructor: `Maker::new(station, engine)`.
- `StoreHandles` and `ServiceHandles` are application-side and moved
  to the application root, `src/apps/mod.rs`.
- The application factory methods (`node()`, `bbs()`, `chat()`) left
  `Maker` entirely.  Each application owns its factory
  (`apps/node/mode.rs`, `apps/bbs/mode.rs`, the chat closure in
  `apps/mod.rs`); `apps::app_modes()` assembles them into the
  `AppModes` registry that `Session` consults for resumable modes.
  The session machinery constructs only ephemeral modes (gateway,
  L2 connect, FBB stub, spawn, ABTP) via `Maker`.
- `HttpState` still reuses all four groups, plus the `Maker` and the
  `AppModes` registry for the web terminal.
