# Config Isomorphism: KDL ≅ config::Config

## Northstar

The KDL config file and `urf::config::Config` are isomorphic: every
block in the file is a sub-object on the struct, and the parser in
`urf/src/config/kdl_parse.rs` is the one mapping between them.  The
parser reads the KDL document directly.  There is no serde between
them, and no JSON intermediary, which was tried and did not work out.

- Station-wide data is at the top level of both the file and the
  struct.
- Every subsystem that needs independent configuration has a
  sub-object: a KDL block in the file and an `Option<SubConfig>` field
  on the struct.
- **Presence means enabled.**  If the site provides no telnet service,
  the config file has no `telnet` block and the field is `None`.  If
  there is a `telnet` block, the service is configured, and all its
  non-optional data (the port number, for example) must be present.
  The `Option` _is_ the enable flag.
- The parser is the boundary.  Interior code receives parsed, validated
  and complete config types.  It never receives a raw port number that
  it has to combine with auth or TLS data from elsewhere.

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

Auth and TLS are shared across services, and no single server owns
them.

- **Auth**: an `auth::Config` is made from the station's `Config` by a
  `From` impl.  main.rs constructs it once and passes it to the servers
  within an `AuthService`, so no server assembles its own.

- **TLS**: the `tls` section (`config::Tls`: cert paths, or a
  self-signed certificate) is resolved once to a `TlsState` at startup,
  because reading or generating a certificate is runtime work.  The
  `TlsState` is passed to the servers whose bindings say `tls`; a
  binding without it is plain.

Both belong in main.rs.  The config layer provides the inputs, and
main.rs does the IO that cannot happen at parse time.  It _resolves_ the
config and never _assembles_ it.

## A finished config from the parser

The parser returns a finished `config::Config`.  Each section parser
starts from that section's `Default` and overwrites the fields that the
file names, and a section that is absent is the default.  There is no
builder type.  The parser proves whatever a field's value must satisfy,
as when it makes a service name a `services::Name` or a spawn program a
`services::Program`.  Parsing therefore either yields a valid config or
fails with a `ConfigError`, and no half-initialized `Config` is ever
visible.

```
KDL text → parse → config::Config
```

The file is the only source.  What the mail administration pages show of
partners and housekeeping is a view of the parsed config.  To change
either, the operator edits the file and restarts, so no runtime copy can
drift from what the file says.

ubbnode owns the parsed config, in `program::run`, as an
`Arc<config::Config>`.  The station view and the command handles share
that one copy, and everything else in the process borrows it.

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
