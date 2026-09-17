# Services Config: Unified Service Hierarchy

Epic: ubpq-hq1 (Services config)

## Northstar

Every service the station offers — whether it listens on TCP, responds
to an AX.25 callsign, or advertises a NET/ROM alias — is configured
under a single `services` block.  Each service declares *what it does*
(its type and settings) and *where it's reachable* (its addresses).
Presence means enabled.

## Current state

Service config is scattered across `station::Config`:

- TCP services (`telnet`, `ssh`, `http`, `smtp`, `pop3`, `nntp`,
  `finger`, `agw`) are top-level `Option<XxxConfig>` fields, each
  holding a port number.
- `mail` and `chat` are top-level fields alongside the TCP services,
  even though SMTP/POP3/NNTP exist only because mail does.
- External commands are `applications: Vec<ApplConfig>` — a flat list
  with stringly-typed command names, where `"BBS"` and `"CHAT"` are
  magic strings that route to built-in modes, and everything else
  falls through to BBS.
- `ApplConfig` mixes callsign aliases (`appl_id`, `l2_alias`),
  NET/ROM advertising (`appl_qual`), command names, and program
  identity into a single struct with no type safety.
- `AliasResolution` has only `Bbs` and `Chat` variants; generic
  applications fall through to BBS.  `resolve_alias()` on
  `StationHandle` is defined but never called from the apps layer.
- TLS is a single global `TlsConfig` — one cert for everything,
  no per-service control.

The KDL file reflects this: `telnet {}` and `ax25 {}` sit at the same
level despite being fundamentally different things.

## Problems

1. **No hierarchy**.  A `telnet` port and the `ax25` link-layer config
   are peers in the struct.  There's no way to ask "what services does
   this station offer?" without enumerating every `Option` field.
2. **Internet protocols orphaned from their parent**.  SMTP, POP3, and
   NNTP exist because the mail service exists, but they're top-level
   siblings of it.  Disabling mail should disable its internet
   protocols; currently nothing enforces this.
3. **No spawn routing**.  `SpawnMode` exists but there's no config-level
   way to declare an external command service or route sessions to it.
4. **Address conflation**.  A TCP port, an AX.25 callsign-SSID, and a
   NET/ROM alias are all "addresses where a service is reachable," but
   each service type handles its own address differently (or not at
   all).
5. **ApplConfig is a dead end**.  It can't express anything beyond BBS
   and chat routing, and its mechanism (`check_appl_alias`) isn't
   wired into session routing.

## Target KDL structure

```kdl
services {
    // ── Internet services ──────────────────────────────────────
    // These listen on TCP sockets.  Each "tcp" entry takes a host
    // (name, address, or "*" for any) and a port (number or
    // service name from /etc/services).  Resolved at parse time
    // via getaddrinfo.

    telnet {
        address tcp "*" 8010
    }

    ssh {
        tcp "*" "ssh"
    }

    http {
        address tcp "*" 8080
        address tcp "*" 8443 {
            tls { cert "/path/to/cert.pem"; key "/path/to/key.pem" }
        }
        rhp true
    }

    finger {
        tcp "localhost" "finger"
    }

    // The FBB/Winlink relay port checks no password, as LinBPQ's
    // does; bind it to loopback and put a proxy in front when the
    // network is not trusted.  Only here: there is no top-level
    // relay block.
    relay {
        address tcp "localhost" 8772
        fallback_to_relay false
    }

    // ── Built-in services ──────────────────────────────────────
    // No address block — routing is via station identity and
    // session policy.

    mail {
        // Mail-specific config (forwarding, retention, etc.)

        // Internet-facing protocols nested under mail.
        smtp {
            tcp "localhost" "smtp"
        }
        pop3 {
            tcp "localhost" "pop3"
        }
        nntp {
            tcp "localhost" "nntp"
        }
    }

    chat {
        link { remote "GB7CIP"; alias "CIP" }
        link { remote "VK2RZA"; alias "RZA" }
    }

    // ── Radio-reachable services ───────────────────────────────
    // These can be reached via AX.25, NET/ROM, and/or TCP.
    // An "address" block lists all the ways to reach the service.
    // Protocol names are the node names: tcp, ax25, netrom.

    agw {
        sessions 10
        address address tcp "localhost" 8000
        address ax25 "N7LEM-7"
    }

    spawn "TIP" {
        command "/usr/local/bin/tip" "--raw"
        address ax25 "N7LEM-3"
        address address tcp "localhost" 8023
    }

    spawn "WLNK" {
        command "/usr/local/bin/pat" "http"
        address ax25 "N7LEM-10"
        address netrom "WLNK" quality=200
    }
}
```

### Design decisions

- **Presence means enabled.**  No `services` block = no services.
  No `mail` block within services = no mail.  `Option<T>` is the
  enable flag, same principle as config-isomorphism.md.  A station
  configured purely as a digipeater/NET/ROM router with no
  interactive access has no `services` block at all — this is valid.

- **Address types match service categories.**  Not every service
  makes sense on every transport.

  - **Internet services** (telnet, ssh, http, finger, smtp, pop3,
    nntp) hold `tcp: Vec<TcpBinding>`.  These are TCP protocols
    that listen on sockets.  Multiple bindings are supported
    (different interfaces, ports, TLS settings).
  - **Radio-reachable services** (spawn, agw) hold
    `address: Vec<Address>` — which includes `tcp`, `ax25`, and
    `netrom` entries.  A spawn service reachable via both radio
    and TCP is a legitimate configuration.
  - **Built-in services** (mail, chat) have `address` lines too.
    An earlier draft gave them none, routing them "by station
    identity" instead; that left the BBS and chat callsigns and
    aliases sitting in `identity` where nothing read them.  A
    service declares where it answers, whoever implements it.

- **An address names its kind first.**  `address tcp "host" port`,
  `address ax25 "N7LEM-1"`, `address netrom "LEMBBS" quality=200`,
  `address unix "/path"`, `address url "http://host:port"` — the
  same spelling everywhere, whether a listener binding, a service's
  radio address or the tnc's endpoint.  A bare value was ambiguous
  (a URL and a socket path were both "a string"); the kind says
  what the value is and what follows it.  When UDP services arrive
  (AXUDP is already a port-level transport), `address udp` follows
  the same pattern.

  - `tcp <host> <port>` — host is a name, address, or `"*"` for
    any interface.  Port is a number or `/etc/services` name.
    Resolved via `getaddrinfo` at parse time.  Optionally has
    a `tls { ... }` child block.
  - `ax25 <callsign>` — AX.25 callsign-SSID.
    `ports="1,3"` limits it to those ports, as LinBPQ's
    PERMITTEDAPPLS keeps an application off a port: the engine
    holds the AX.25 listener on those ports alone, so a call on
    another is never answered.
  - `netrom <alias>` with `quality=N` — NET/ROM alias and quality.

- **TLS is per TCP binding, not global.**  Each `tcp` entry can
  have its own TLS configuration.  This replaces the global
  `TlsConfig`.  A service can have both a plaintext and TLS
  binding simultaneously (e.g., HTTP on 8080 and HTTPS on 8443).

- **Nesting follows ownership.**  SMTP, POP3, and NNTP are children
  of `mail` because they serve the mail store.  Chat links are
  children of `chat`.  This is not arbitrary grouping — disabling
  the parent disables the children.

- **`spawn` names go on the KDL node.**  `spawn "TIP" { ... }`
  declares a service named TIP.  The name is what appears at the
  node prompt and in the `APPLICATIONS` listing.  Multiple spawn
  blocks declare multiple services.

- **`command` is a single node with repeated arguments.**
  `command "/usr/local/bin/pat" "http"` — the first argument is
  the program, the rest are argv.  This mirrors `execvp` semantics
  and avoids an artificial split between program and arguments.

- **Address and name uniqueness is enforced at build time.**  The
  config builder rejects duplicate addresses: two services binding
  the same TCP port, or two services claiming the same AX.25
  callsign.  Duplicate spawn service names are also rejected — the
  name is the command typed at the node prompt, so two services
  with the same name would be ambiguous.  Conflicting addresses or
  names are a configuration error — the station does not start.

## Target Rust types

```rust
/// All services offered by this station.
pub struct ServicesConfig {
    pub telnet: Option<TelnetConfig>,
    pub ssh: Option<SshConfig>,
    pub http: Option<HttpConfig>,
    pub finger: Option<FingerConfig>,
    pub agw: Option<AgwServiceConfig>,
    pub mail: Option<MailProtocols>,
    pub chat: Option<ChatConfig>,
    pub spawn: Vec<SpawnServiceConfig>,
}

/// A resolved TCP binding, optionally with TLS.
/// Host and port are resolved from names at parse time.
#[derive(Debug, Clone)]
pub struct TcpBinding {
    pub addr: SocketAddr,
    pub tls: Option<TlsConfig>,
}

/// Per-binding TLS configuration.
#[derive(Debug, Clone)]
pub struct TlsConfig {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// A multi-transport address binding.
/// Used by services reachable via AX.25, NET/ROM, and/or TCP.
#[derive(Debug, Clone)]
pub enum Address {
    Tcp(TcpBinding),
    Ax25(station::Id),
    Netrom {
        alias: netrom::Alias,
        quality: u8,
    },
}

// ── Internet services ──────────────────────────────────────────

pub struct TelnetConfig {
    pub tcp: Vec<TcpBinding>,
}
pub struct SshConfig {
    pub tcp: Vec<TcpBinding>,
}
pub struct HttpConfig {
    pub tcp: Vec<TcpBinding>,
    pub rhp_enabled: bool,
}
pub struct FingerConfig {
    pub tcp: Vec<TcpBinding>,
}
pub struct SmtpConfig {
    pub tcp: Vec<TcpBinding>,
}
pub struct Pop3Config {
    pub tcp: Vec<TcpBinding>,
}
pub struct NntpConfig {
    pub tcp: Vec<TcpBinding>,
}

// ── Built-in services (no address block) ───────────────────────

/// Mail internet protocols wrapper.
pub struct MailProtocols {
    pub smtp: Option<SmtpConfig>,
    pub pop3: Option<Pop3Config>,
    pub nntp: Option<NntpConfig>,
}

/// Chat service with optional remote links.
pub struct ChatConfig {
    pub welcome: String,
    pub links: Vec<ChatLinkConfig>,
}

/// A remote chat link to another station.
pub struct ChatLinkConfig {
    pub remote: Option<station::Id>,
    pub alias: String,
}

// ── Radio-reachable services ───────────────────────────────────

/// External command service.
pub struct SpawnServiceConfig {
    /// Command name (typed at node prompt, shown in APPLICATIONS).
    pub name: String,
    /// Program path.
    pub program: PathBuf,
    /// Arguments (not including argv[0]).
    pub args: Vec<OsString>,
    /// Where this service is reachable.
    pub address: Vec<Address>,
}

/// AGW protocol emulator.
pub struct AgwServiceConfig {
    pub sessions: u16,
    pub address: Vec<Address>,
}
```

## Routing

`core::session::Router::route` receives `core::session::Info`, which
names the callsign the remote called.

`core::session::Destinations` is built from the services a station
configures: every `address` entry claims a callsign or an alias for
its service.  `Destinations::service_for` answers with the service
the caller reached — the BBS, chat, a spawn service, or the node for
a callsign no service claimed, so a caller always reaches something.
`apps::session_router::ServiceRouter` turns that into the mode the
session starts in.

Matching follows LinBPQ: a service's own callsign matches exactly,
SSID included; failing that, a service's NET/ROM alias matches the
callsign regardless of SSID, for an engine that reports the alias a
caller dialled rather than the callsign it resolved to.

Two services claiming one callsign is a configuration error — the
station cannot know which the caller wanted, so it does not start.

A NET/ROM address also says what the engine should advertise, and
LinBPQ says how: an application's alias is advertised with the
application's own callsign (`APPLCALL`), because a NET/ROM connect
request names a callsign, not an alias — the calling node resolves
the alias, and what arrives is a circuit to the callsign.  So
`Destinations::advertised` yields each alias with its quality and
the callsign it reaches, which is the service's first `ax25`
address, and the engine holds a NET/ROM listener on that callsign
advertising the alias.  A service with a `netrom` address and no
`ax25` address has nowhere for the alias to reach; that is a
configuration error, and the station does not start.  The node's own
alias is the engine's, advertised from its identity.  LinBPQ's
`APPLQUAL` of zero, meaning "do not advertise", is spelled here as
having no `netrom` address at all — quality is a
[`netrom::routing::Quality`], which cannot be zero.

This eliminates `ApplConfig`, `check_appl_alias`, and
`AliasResolution` entirely.  Spawn routing is data-driven from
config; built-in routing uses station identity.

A `gateway "NAME" { call …; address … }` service answers where its
addresses say and places the call it names for whoever reaches it,
as LinBPQ's CMDALIAS applications do (`L2Code.c`), without typing a
command into the caller's session: the router starts the session in
`Next::Call` with the endpoint, an AX.25 link from the caller's
callsign as the node's `CONNECT` places one, or a NET/ROM circuit for
the caller.  The call is parsed with the configuration, so a gateway
that names no call, or a call that does not parse, stops the station
from starting.

The node command interface also checks service names: typing "TIP"
at the node prompt matches the spawn service named "TIP" and
transitions to `Next::Spawn`.

Address uniqueness is validated at config build time.  Two services
claiming the same address is a fatal configuration error — the
station refuses to start.

## Relation to other work

- **config-isomorphism.md**: This extends the isomorphism principle
  to a deeper level — the config hierarchy mirrors the service
  hierarchy, not just "presence means enabled."
- **ubpq-6pe** (session architecture): the session router gains
  config-driven routing, subsuming the current hard-coded
  AGW-or-radio dispatch.
- **ubpq-49s** (internet services): FTP, SFTP, IMAP4 would be
  additional children of `mail`, same as SMTP/POP3/NNTP.
- **ubpq-paf.44** (per-subsystem callsign): Subsumed by the
  `address` lines — each service declares its own callsign.
