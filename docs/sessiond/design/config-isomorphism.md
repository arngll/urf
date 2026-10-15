# Config Isomorphism: KDL ≅ station::Config

Epic: ubpq-g9t, Feature: ubpq-g9t.1

## Northstar

The KDL config file and `station::Config` are isomorphic: every
block in the file is a sub-object on the struct, and the direct
parser in `config/kdl_parse.rs` is the one mapping between them.
There is no serde in between.  A JSON intermediary was tried and did
not work out; the direct parser is the correct shape (Dan,
2026-09-21).

- Station-wide data lives at the top level of both the file and
  the struct.
- Every subsystem that needs independent configuration has a
  sub-object: a KDL block in the file, an `Option<SubConfig>`
  field on the struct.
- **Presence means enabled.**  If the site provides no telnet
  service, the config file has no `telnet` block and the field is
  `None`.  If a `telnet` block exists, then the service is
  configured and all non-optional data must be present (port
  number, for example).  The `Option` _is_ the enable flag.
- The parser is the boundary.  Interior code receives parsed,
  validated, complete config types — never raw port numbers that
  need assembly with auth/TLS data from elsewhere.

## Current state

`ServicesConfig` is a flat bag of `Option<u16>` port numbers:

```rust
// types/src/config/hierarchy.rs — current
pub struct ServicesConfig {
    pub telnet_port: Option<u16>,
    pub http_port: Option<u16>,
    pub ssh_port: Option<u16>,
    pub smtp_port: Option<u16>,
    pub pop3_port: Option<u16>,
    pub nntp_port: Option<u16>,
    pub agw_port: Option<u16>,
    pub finger_port: Option<u16>,
    // ...
}
```

Per-server config structs (`telnet::Config`, `ssh::Config`, etc.)
are assembled ad-hoc in main.rs by copying fields from scattered
`station::Config` sub-objects.  The _decision_ (is it enabled?) is
in `station::Config`, but the _data_ (what does it need to run?) is
assembled at the call site.  This is parse-don't-validate in
reverse.

## Target KDL structure

```kdl
station {
    id "N7LEM"
    ctext "Welcome to N7LEM\r"
    info "A node in a shed"
    locator "FN20xx"
    storage "/var/lib/ubbnode"
}

tls {
    cert_path "/etc/ubbnode/cert.pem"
    key_path "/etc/ubbnode/key.pem"
}

tnc {
    address unix "/run/packetd/sessions.sock"
}

// Services: presence means enabled, and every field a service needs
// to run is inside its own block.
services {
    http {
        address tcp "*" 8080
        address tcp "*" 8443 { tls {} }
    }
    finger {
        address tcp "*" 79
    }
    bbs {
        address ax25 "N7LEM-1"
        smtp { address tcp "*" 25 }
        pop3 { address tcp "*" 110 }
        nntp { address tcp "*" 119 }
    }
}
```

## Target station::Config structure

```rust
pub struct station::Config {
    // Station-wide
    pub station: StationConfig,
    pub ax25: Ax25Config,
    pub netrom: NetromConfig,
    pub transport: TransportConfig,
    pub storage: StorageConfig,   // paths derived at boot from the config's own

    // Services — Option = enable flag
    pub telnet: Option<TelnetServiceConfig>,
    pub ssh: Option<SshServiceConfig>,
    pub http: Option<HttpServiceConfig>,
    pub smtp: Option<SmtpServiceConfig>,
    pub pop3: Option<Pop3ServiceConfig>,
    pub nntp: Option<NntpServiceConfig>,
    pub agw: Option<AgwServiceConfig>,
    pub finger: Option<FingerServiceConfig>,
    pub relay: Option<RelayConfig>,

    // Subsystems
    pub tls: Option<TlsConfig>,
    pub chat: Option<ChatConfig>,
    pub mail: Option<MailConfig>,   // under services: settings, addresses, listeners
    pub aprs: Option<AprsStationConfig>,

    // Hardware
    pub ports: Vec<PortConfig>,
    pub routes: Vec<RouteConfig>,
    // ...
}
```

## Cross-cutting concerns: auth and TLS

Auth and TLS are shared across services — they aren't owned by any
single server.  The config layer handles this:

- **Auth**: `SecurityConfig` + `IdentityConfig` + `BeaconConfig`
  together contain everything needed to produce an `auth::Config`.
  A method or `From` impl on the config layer produces it.  The
  resulting `auth::Config` is constructed once in main.rs and
  passed by reference to server start functions.  No per-server
  assembly.

- **TLS**: `TlsConfig` (cert paths, auto-cert flag) is resolved
  once to a `TlsState` at startup (runtime work: reading cert
  files, optional self-signed generation).  The `TlsState` is
  passed by reference to the servers whose bindings say `tls`;
  a binding without it is plain.

Both are legitimate runtime construction that belongs in main.rs —
the config layer provides the inputs, main.rs does the IO (file
reads for TLS certs, SRP registration).  The difference from the
current state is that main.rs no longer _assembles_ config —
it only _resolves_ it (IO that can't happen at parse time).

## A finished config from the parser

The parser returns a finished `station::Config`.  Each section
parser starts from that section's `Default` and overwrites the
fields the file names; a section that is absent is the default.
There is no builder type.  Validity that a field's own type does
not prove (a service name is a `services::Name`, a spawn program a
`services::Program`) is proven at the parser, so no half-initialized
`station::Config` is ever visible: parsing either yields a valid
config or fails with a `ConfigError`.

```
KDL text → parse → station::Config
```

The file is the only source.  What the mail administration pages show
of partners and housekeeping is a view of the parsed config; changing
either is an edit to the file and a restart, so no runtime copy can
drift from what the file says.

`ubbnode` owns the parsed config in `main()` as an `Arc<station::Config>`;
the station view and the command handles share that one copy, and
everything that runs for the process borrows it.

## Subsystem configs

Several subsystem config structs are currently assembled in
main.rs by manually copying fields from `station::Config`:
`BeaconConfig` (25 lines), `NetromConfig` (10 lines), etc.

These should be producible via `From<&station::Config>` impls or
constructor methods, so main.rs contains no multi-line config
struct assembly.

Note: the subsystem `BeaconConfig` (in `core/tasks/services/`)
and the config-layer `BeaconConfig` (in `types/src/config/`) are
different types with the same name.  The subsystem version includes
per-port settings.  These should be unified or renamed.

## Work breakdown

See `bd list --parent ubpq-g9t.1` for the full task tree.

| Task | What | Blocked by |
|------|------|-----------|
| g9t.1.1 | Replace ServicesConfig with per-service `Option<Config>` | — |
| g9t.1.2 | Update KDL parser for per-service sections | g9t.1.1 |
| g9t.1.3 | Auth config: produce from config layer | g9t.1.1 |
| g9t.1.4 | Config ownership: owned in main, no leak | — |
| g9t.1.5 | Subsystem config From impls | — |
| z07.10.2 | Wire pre-built configs in main.rs | g9t.1.2 |
