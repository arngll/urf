# Services Config: Unified Service Hierarchy

## Northstar

Every service the station offers is configured under a single `services`
block, whether it listens on TCP, responds to an AX.25 callsign, or
advertises a NET/ROM alias.  Each service declares *what it does* (its
type and settings) and *where it's reachable* (its addresses).  A
service is enabled if its block is present.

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
station {
    id "N7LEM"
    storage "/var/lib/ubbnode"
}
netrom {
    id "N7LEM"
    alias "LEM"
}
tnc {
    // packetd is the radio side.
    address unix "/run/packetd/sessions.sock"
}
services {
    // ── Internet services ──────────────────────────────────────
    // Each `address tcp` takes an IP address, or "*" for any
    // interface, and a port.

    telnet {
        address tcp "*" 8010
        transmit "local"
    }

    ssh {
        address tcp "*" 8022
        host_key "/var/lib/ubbnode/ssh_host_key"
    }

    http {
        address tcp "*" 8080
        address tcp "*" 8443 {
            tls { cert "/etc/ubbnode/cert.pem"; key "/etc/ubbnode/key.pem" }
        }
        rhp_enabled #true
    }

    finger {
        address tcp "127.0.0.1" 79
    }

    // The FBB/Winlink relay port checks no password, as LinBPQ's
    // does; bind it to loopback and put a proxy in front when the
    // network is not trusted.  Only here: there is no top-level
    // relay block.
    relay {
        address tcp "127.0.0.1" 8772
        fallback_to_relay #false
    }

    // ── Built-in services ──────────────────────────────────────
    // A service declares where it answers, whoever implements it.

    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
        data_dir "/var/lib/ubbnode/mail"
        maint { interval "24h" }
        smtp { address tcp "127.0.0.1" 2525 }
        pop3 { address tcp "127.0.0.1" 1110 }
        nntp { address tcp "127.0.0.1" 1119 }
    }

    chat {
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=255
        link { remote "GB7CIP"; alias "CIP" }
        link { remote "VK2RZA"; alias "RZA" }
    }

    // ── Radio-reachable services ───────────────────────────────
    // A spawn service answers wherever its addresses say, over
    // AX.25, NET/ROM or TCP alike.

    spawn "TIP" {
        command "/usr/local/bin/tip" "--raw"
        address ax25 "N7LEM-3"
        address tcp "127.0.0.1" 8023
    }

    spawn "WLNK" {
        command "/usr/local/bin/pat" "http"
        address ax25 "N7LEM-10"
        address netrom "WLNK" quality=200
    }
}
```

### Design decisions

- **Presence means enabled.**  If there is no `services` block, there
  are no services.  If `services` has no `bbs` block, there is no mail.
  `Option<T>` is the enable flag, the same principle as in
  config-isomorphism.md.  A station configured purely as a
  digipeater/NET/ROM router with no interactive access has no `services`
  block at all, which is valid.

- **Address types match service categories.**  Not every service
  makes sense on every transport.

  - **Internet services** (telnet, ssh, http, finger, and the mail
    protocols) hold `Bindings`, one or more TCP sockets, each with
    its own interface, port and TLS.
  - **Radio-reachable services** (spawn, gateway) hold
    `address: Vec<Address>`, a list that mixes `tcp`, `ax25` and
    `netrom` entries.  A spawn service may be reachable by both radio
    and TCP.
  - **Built-in services** (bbs, chat) have `address` lines too.  A
    service declares where it answers, whoever implements it.  Routing
    these "by station identity" instead would leave the BBS and chat
    callsigns and aliases in `identity`, where nothing reads them.

- **An address names its kind first.**  `address tcp "host" port`,
  `address ax25 "N7LEM-1"`, `address netrom "LEMBBS" quality=200`,
  `address unix "/path"` and `address url "http://host:port"` are
  spelled the same way everywhere: for a listener binding, a service's
  radio address or the tnc's endpoint.  A bare value would be ambiguous,
  because a URL and a socket path are both "a string".  The kind says
  what the value is and what follows it.  When UDP services arrive
  (AXUDP is already a port-level transport), `address udp` follows the
  same pattern.

  - `tcp <host> <port>`: host is a name, address, or `"*"` for any
    interface.  Port is a number or `/etc/services` name.  Resolved via
    `getaddrinfo` at parse time.  Optionally has a `tls { ... }` child
    block.
  - `ax25 <callsign>`: AX.25 callsign-SSID.  `ports="1,3"` limits it to
    those ports, as LinBPQ's PERMITTEDAPPLS keeps an application off a
    port.  packetd holds the AX.25 listener on those ports alone, so a
    call on another is never answered.
  - `netrom <alias>` with `quality=N`: NET/ROM alias and quality.

- **TLS is per TCP binding, not global.**  A binding is plain unless
  it has a `tls` block of its own; nothing is inherited station-wide.
  The certificate source is configured once, in the top-level `tls`
  section (`cert_path` and `key_path`, or `auto_cert`), and a binding
  opts in to it with an empty block, `address tcp "*" 992 { tls {} }`.
  A binding may instead name a certificate of its own, `tls { cert
  "…"; key "…" }`.  An empty `tls` block in a file with no `tls`
  section is refused.  A service can have both a plaintext and TLS
  binding simultaneously (e.g., telnet on 23 and 992, HTTP on 8080
  and HTTPS on 8443).  If a station-wide certificate applied to every
  listener, all of them would be TLS-only, telnet on port 23 included,
  and plain telnet clients and LinBPQ and JNOS2 telnet forwarding would
  hear nothing.

- **Nesting follows ownership.**  SMTP, POP3, and NNTP are children
  of `bbs` because they serve the mail store.  Chat links are children
  of `chat`.  Disabling the parent therefore disables the children.

- **`spawn` names go on the KDL node.**  `spawn "TIP" { ... }`
  declares a service named TIP.  The name is what appears at the
  node prompt and in the `APPLICATIONS` listing.  Multiple spawn
  blocks declare multiple services.

- **`command` is a single node with repeated arguments.**  In
  `command "/usr/local/bin/pat" "http"`, the first argument is the
  program and the rest are argv.  This mirrors `execvp` semantics and
  avoids an artificial split between program and arguments.

- **Address and name uniqueness is enforced when the destination
  table is built.**  `Destinations::from_config` rejects duplicate
  addresses: two services binding the same TCP port, or two services
  claiming the same AX.25 callsign.  It also rejects duplicate spawn
  service names, because the name is the command typed at the node
  prompt, and two services with the same name would be ambiguous.
  Conflicting addresses or names are a configuration error, and the
  station does not start.

## The Rust types

`ServicesConfig` in `urf/src/config/services.rs` is the structure this
describes.  The types are not restated here, because a listing in a
document is a second place to keep them true.  These are the decisions
behind them:

- **Presence is the enable flag.**  Each service is an `Option<T>` on
  `ServicesConfig`, and `spawn` and `gateway` are `Vec`s because a
  station may run several.  Nothing carries an `enabled` bool.
- **A binding is proof, not a promise.**  `Bindings` holds at least one
  `TcpBinding`.  The parser and serde both refuse an empty list, so
  `first()` needs no `Option` and no caller re-checks.
- **An address knows its own kind.**  `Address` is `Tcp`, `Ax25 { id,
  ports }` or `Netrom { alias, quality }`, so a service reachable
  three ways holds one list rather than three fields.

## Routing

`urf::session::Router::route` receives `urf::session::Info`, which
names the callsign the remote called.

`urf::session::Destinations` is built from the services a station
configures: every `address` entry claims a callsign or an alias for its
service.  `Destinations::service_for` answers with the service the
caller reached: the BBS, chat, a spawn service, or, for a callsign no
service claimed, the node.  A caller therefore always reaches something.
stationd's `Router` (`stationd/src/router.rs`) turns that into the
program that serves the session.

Matching follows LinBPQ.  A service's own callsign matches exactly, SSID
included.  Failing that, a service's NET/ROM alias matches the callsign
regardless of SSID, in case packetd reports the alias a caller dialled
rather than the callsign it resolved to.

If two services claim one callsign, the station cannot know which the
caller wanted.  This is a configuration error, and the station does not
start.

A service reached over TCP is matched by its name instead.  A callsign
is an identity, but a socket address is only where a service answers,
and it is not even that when the address asks for port 0 and the daemon
chooses the port.  A `telnet` or `ssh` listen request therefore names
the service it answers for.  The daemon gives that name in its log and
on the circuits that listener accepts, and `Destinations` holds those
services by name.  A circuit that names no service reaches the node.  An
arrival on the station's own telnet or SSH port is such a circuit.

A NET/ROM address also says what packetd should advertise.  LinBPQ
advertises an application's alias with the application's own callsign
(`APPLCALL`), because a NET/ROM connect request names a callsign and not
an alias: the calling node resolves the alias, and what arrives is a
circuit to the callsign.  `Destinations::advertised` does the same.  It
yields each alias with its quality and the callsign it reaches, which is
the service's first `ax25` address, and packetd holds a NET/ROM listener
on that callsign advertising the alias.  If a service has a `netrom`
address and no `ax25` address, the alias has nowhere to reach.  That is
a configuration error, and the station does not start.  The node's own
alias is packetd's, advertised from its identity.  LinBPQ's `APPLQUAL`
of zero means "do not advertise".  Here that is written by having no
`netrom` address at all, because quality is a
`urf::types::netrom::routing::Quality`, which cannot be zero.

Spawn routing is data-driven from config; built-in routing uses station
identity.

A `gateway "NAME" { call …; address … }` service answers where its
addresses say and places the call it names for whoever reaches it, as
LinBPQ's CMDALIAS applications do (`L2Code.c`), without typing a command
into the caller's session.  stationd runs `ubbnode gateway NAME`, whose
session starts in `Next::Call` with the endpoint: an AX.25 link from the
caller's callsign, as the node's `CONNECT` places one, or a NET/ROM
circuit for the caller.  The call is parsed with the configuration, so a
gateway that names no call, or a call that does not parse, stops the
station from starting.

The node command interface also checks service names: typing "TIP"
at the node prompt matches the spawn service named "TIP" and
transitions to `Next::Spawn`.

Address uniqueness is validated at config build time.  If two services
claim the same address, that is a fatal configuration error, and the
station refuses to start.

## Application clocks

SMTP, NNTP and IMAP connections own a `urf::types::time::Clock`.  HTTP
state owns one too, shared with webmail and its BBS controller.  The
production entry points use the system clock, and tests inject fixed
moments into the same state.  Message identifiers, read times, profile
creation and login times, uptime and displayed ages derive from these
clocks.  The ISP task samples its clock once for each outbound queue
scan and passes that timestamp to the queue operation.

Protocol state machines and stores receive timestamps as values. Network
timeouts and webmail session expiry use monotonic time separately.

## Relation to other work

- **config-isomorphism.md**: This extends the isomorphism principle to
  a deeper level.  The config hierarchy mirrors the service hierarchy,
  as well as "presence means enabled."
- **Internet services**: FTP, SFTP, IMAP4 would be additional children
  of `bbs`, same as SMTP/POP3/NNTP.
- **Per-subsystem callsign**: the `address` lines provide this, because
  each service declares its own callsign.
