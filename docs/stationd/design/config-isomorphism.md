# Config Isomorphism: KDL ≅ urf_config::Config

## Northstar

The KDL config file and `urf_config::Config` are isomorphic: every
block in the file is a sub-object on the struct, and the parser in
`config/src/kdl_parse.rs` is the one mapping between them.  The
parser reads the KDL document directly, without serde or a JSON
intermediary.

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
- Raw configuration goes no further than the parser.  Interior code
  receives parsed, validated and complete config types.  It never
  receives a raw port number that it has to combine with auth or TLS
  data from elsewhere.

## KDL structure

```kdl
station {
    id "N7LEM"
    ctext "Welcome to N7LEM\r"
    info "A node in a shed"
    locator "FN20xx"
    storage "/var/lib/ubbnode"
    sockets "/run/urf"
}

tls {
    cert_path "/etc/ubbnode/cert.pem"
    key_path "/etc/ubbnode/key.pem"
}

tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/sessions.sock"
    descriptors unix "/run/packetd/descriptors.sock"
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

## Cross-cutting concerns: auth and TLS

Auth and TLS are shared across services, and no single server owns
them.

- **Auth**: `userd` logs users in
  ([users](../../userd/design/users.md)).  main.rs makes one
  `userd_client::Client` and passes its `AuthService` to the servers, so
  no server makes its own.

- **TLS**: the `tls` section (`urf_config::Tls`: cert paths, or a
  self-signed certificate) is resolved once to a `TlsState` at startup,
  because reading or generating a certificate is runtime work.  The
  `TlsState` is passed to the servers whose bindings have a `tls` block.
  A binding without one is unencrypted.

Both belong in main.rs.  The config layer provides the inputs, and
main.rs does the IO that cannot happen at parse time.  It _resolves_ the
config and never _assembles_ it.

## A finished config from the parser

The parser returns a finished `urf_config::Config`, and there is no builder
type.  Each section parser starts from that section's `Default` and
overwrites the fields that the file names.  If the section is absent, it
is the default.  The parser checks each value by converting it to a type
that can hold only valid ones, as when it makes a service name a
`services::Name` or a spawn program a `services::Program`.  Parsing
therefore either yields a valid config or fails with a `ConfigError`,
and no half-initialized `Config` is ever visible.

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
