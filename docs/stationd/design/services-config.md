# Services Config: Unified Service Hierarchy

## Northstar

Every service the station offers is configured under a single `services`
block, whether it listens on TCP, responds to an AX.25 address, or
advertises a NET/ROM alias.  Each service declares *what it does* (its
type and settings) and *where it's reachable* (its addresses).  A
service is enabled if its block is present.

## KDL structure

```kdl
station {
    id "N7LEM"
    storage "/var/lib/ubbnode"
    sockets "/run/urf"
}
netrom {
    id "N7LEM"
}
tnc {
    // packetd is the radio side.
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/sessions.sock"
    descriptors unix "/run/packetd/descriptors.sock"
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
    }

    finger {
        address tcp "127.0.0.1" 79
    }

    // The FBB/Winlink relay port takes passwords in the clear; bind
    // it to loopback and put a proxy in front when the network is
    // not trusted.  Only here: there is no top-level relay block.
    relay {
        address tcp "127.0.0.1" 8772
    }

    // ── Built-in services ──────────────────────────────────────
    // A service declares where it answers, whoever implements it.

    node {
        address netrom "LEM"
    }

    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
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
        attach "pty"
    }

    spawn "WLNK" {
        command "/usr/local/bin/pat" "http"
        address ax25 "N7LEM-10"
        address netrom "WLNK" quality=200
        attach "socket"
    }
}
```

### Design decisions

- **Presence means enabled.**  If there is no `services` block, there
  are no services.  If `services` has no `bbs` block, there is no mail.
  This is the same principle as in
  [config-isomorphism.md](config-isomorphism.md).  A station configured
  purely as a digipeater/NET/ROM router with no interactive access has
  no `services` block at all, which is valid.

- **Address types match service categories.**  Not every service
  makes sense on every transport.

  - **Internet services** (telnet, ssh, http, finger, and the mail
    protocols) hold `Bindings`, one or more TCP sockets, each with
    its own interface, port and TLS.
  - **Radio-reachable services** (spawn, gateway) hold
    `address: Vec<Address>`, a list that mixes `tcp`, `ax25` and
    `netrom` entries.  A spawn service may be reachable by both radio
    and TCP.  At a `tcp` address, stationd answers telnet for the
    service.
  - **Built-in services** (node, bbs, chat, convers) have `address` lines
    too, because a service declares where it answers, whoever implements
    it.  The node's `netrom` address is the alias of the station's
    NET/ROM node, so it differs from a service's: it takes no quality,
    and the node has at most one (below, "Routing").  ABTP takes no
    `tcp` address, because `telnet` prompts a caller to log in before it
    runs the service, and a forwarding partner's program sends binary
    frames from the start.

- **An address names its kind first.**  `address tcp "host" port`,
  `address ax25 "N7LEM-1"`, `address netrom "LEMBBS" quality=200`,
  `address unix "/path"` and `address url "http://host:port"` are
  spelled the same way everywhere: for a listener binding, a service's
  radio address or the tnc's endpoint.  A bare value would be ambiguous,
  because a URL and a socket path are both "a string".  The kind says
  what the value is and what follows it.  One kind is not a place where
  anything answers: `address hierarchical "N7LEM.#AZ.USA.NOAM"`, in the
  block of the BBS or of a forwarding partner, is where that BBS is for
  mail routing.  It is kept apart from the service's `Address` list, so
  it is never bound or given to packetd.  If UDP services are added,
  `address udp` will follow the same pattern.  (AXUDP is a transport for
  a port, not a service.)

  - `tcp <host> <port>`: host is an IP address, or `"*"` for any
    interface, and port is a number.  Names are not looked up, so what a
    file binds does not depend on a resolver.  Optionally has a `tls {
    ... }` child block.
  - `ax25 <address>`: AX.25 address.  `ports="vhf,uhf"` limits it
    to those ports, as LinBPQ's PERMITTEDAPPLS does.  packetd then listens
    for it on those ports alone, so a call on any other port is never
    answered.
  - `netrom <alias>` with `quality=N`: NET/ROM alias and quality.  The
    node's takes no quality.

- **TLS is per TCP binding, not global.**  A binding is plain unless it
  has a `tls` block of its own; nothing is inherited station-wide.  The
  certificate source is configured once, in the top-level `tls` section
  (`cert_path` and `key_path`, or `auto_cert`), and a binding opts in to
  it with an empty block, `address tcp "*" 992 { tls {} }`.  A binding
  may instead name a certificate of its own, `tls { cert "…"; key "…"
  }`.  An empty `tls` block in a file with no `tls` section is refused.
  A service can have both a plaintext and TLS binding simultaneously
  (e.g., telnet on 23 and 992, HTTP on 8080 and HTTPS on 8443).  If a
  station-wide certificate applied to every listener, all of them would
  be TLS-only, including telnet on port 23, and neither plain telnet
  clients nor LinBPQ and JNOS2 telnet forwarding could connect.

- **Nesting follows ownership.**  SMTP, POP3, NNTP, IMAP and FTP are
  children of `bbs` because they serve the mail store.  Chat links are children
  of `chat`.  Disabling the parent therefore disables the children.

- **`spawn` names go on the KDL node.**  `spawn "TIP" { ... }`
  declares a service named TIP.  stationd uses the name in its log and
  in `userd`, and to match a TCP listener to its service
  (below, "Routing").  A caller reaches the service only at its
  addresses.  The node prompt does not take the name as a command, and
  no listing at the node shows it.  Multiple spawn blocks declare
  multiple services.

- **`command` is a single node with repeated arguments.**  In `command
  "/usr/local/bin/pat" "http"`, the first argument is the program and
  the rest are its arguments, as in `execvp`.

- **Address and name uniqueness is enforced when the destination table
  is built.**  `Destinations::from_config` rejects two services that
  claim the same AX.25 address, SSID included.  It also rejects two
  services of the same name that have TCP addresses, because a TCP
  caller's service is found by name.  A NET/ROM alias stands for one
  address, so two claims to one alias are rejected as well.  The aliases
  compared are those of the services and of the `ttylink` port, the
  node's own, and those of lsockemud's interfaces, because packetd
  advertises all of them for this station.  Any of these conflicts is a
  configuration error that names both claimants, and the station does
  not start.  `from_config` does not compare TCP ports.  If two services
  name the same one, the second to bind it fails, and stationd logs the
  failure and runs without that listener.

## The Rust types

`ServicesConfig` in `config/src/services.rs` is the structure that
this document describes.  These are the decisions behind its types:

- **Presence is the enable flag.**  Each service is an `Option<T>` on
  `ServicesConfig`, and `spawn` and `gateway` are `Vec`s because a
  station may run several.  No service has an `enabled` flag.
- **A `Bindings` is never empty.**  It holds at least one `TcpBinding`.
  `Bindings::new` returns `None` for an empty list, so no caller has to
  check for one.
- **An address knows its own kind.**  `Address` is `Tcp`, `Ax25 { id,
  ports }` or `Netrom { alias, quality }`, so a service reachable
  three ways holds one list rather than three fields.
- **The node's addresses are fields.**  `NodeService` has its AX.25
  addresses, its TCP bindings and an `Option` of one alias.  A list of
  `Address` could hold two aliases, or one with a quality, and neither
  means anything for the node.

## Routing

`urf::session::Router::route` receives `urf::session::Info`, which
names the address the remote called.

`urf_config::destinations::Destinations` is built from the services a
station configures: every `address` entry claims an address or an alias for its
service.  `Destinations::service_for` returns the service the caller
reached: the BBS, chat or a spawn service.  If no service claimed the
address, it returns the node, so a caller always reaches something.
The table also has the node at `station.id` unless a service claims that
address.  packetd is told to listen at the addresses in the table,
`CONNECT` at the node prompt calls each of them over the loopback, and
`stationd --check` names the node's among the addresses it answers at.
`stationd_session::session::Runs` then says which program serves the
session.

Matching follows LinBPQ.  A service's own address matches exactly, SSID
included.  Failing that, a service's NET/ROM alias matches the address
regardless of SSID, in case packetd reports the alias a caller dialed
rather than the address it resolved to.

If two services claim one address, the station cannot know which the
caller wanted.  This is a configuration error, and the station does not
start.

A service reached over TCP is matched by its name instead.  Its socket
address cannot identify it, because the address may ask for port 0, in
which case the daemon chooses the port.  stationd therefore tells the
program that serves a connection, `telnet` or `ssh`, what the listener is
for: the node, or a service by its name
(`urf_config::services::Destination`).  The program passes that to
`Destinations::service_named`, and `Destinations` holds the services that
have TCP addresses by name.  It also lists those addresses, and stationd
listens at each one it lists.  The station's own telnet and SSH ports are
for the node.  Because the node is not one of the names, a `spawn` block
may have any name, `telnet` and `ssh` included, without taking the node's
callers.

A NET/ROM address also says what packetd should advertise, and which
address the alias stands for depends on whose address it is.  A NET/ROM
connect request names an address and not an alias: the calling node
resolves the alias, and what arrives is a circuit to the address.

A service's alias stands for the service's own address.  LinBPQ
advertises an application's alias with the application's own address
(`APPLCALL`), and `Destinations::advertised` does the same.  It yields
each alias with its quality and the address it reaches, which is the
service's first `ax25` address.  packetd then listens on that address
over NET/ROM and advertises the alias.  If a service has a `netrom`
address and no `ax25` address, there is no address for the alias to
reach.  That is a configuration error, and the station does not start.

The node's alias stands for `netrom.id`, the address of the NET/ROM
node, whatever `ax25` address the node's block has.  With `netrom { id
"KZ2X-10" }` and `node { address ax25 "KZ2X-2"; address netrom "KZNODE"
}`, other nodes list `KZNODE:KZ2X-10`, and a circuit to that address
reaches the node.  `Destinations::advertised` does not yield this alias.
`Config::node_alias` returns it, and stationd gives it to packetd with
`netrom.id` as the node's identity.  packetd puts it in the header of
its NODES broadcasts.  A neighbor hears it there with no quality and
works out what the route is worth from its own setting for the link,
which is why the line takes none.  A node with an alias in a station
with no `netrom` block is a configuration error, because there is no
address for the alias to stand for.

In LinBPQ, an `APPLQUAL` of zero means "do not advertise".  Here, a
service that should not be advertised has no `netrom` address, because
quality is a `urf::netrom::routing::Quality`, which cannot be
zero.

A `gateway "NAME" { call …; address … }` service answers at its
addresses and places the call it names for whoever reaches it.  LinBPQ's
CMDALIAS applications do the same by typing a command into the caller's
session (`L2Code.c`).  Here, stationd runs `ubbnode gateway NAME`, whose
session starts in `Next::Call` with the station called.  The call is an
AX.25 link from the caller's callsign, as the node's `CONNECT` places
one, or a NET/ROM circuit for the caller.  The call is parsed with the
configuration, so if a gateway names no call, or one that does not
parse, the station does not start.

## Application clocks

SMTP, NNTP and IMAP connections own a `urf::time::Clock`.
`webd`'s state owns one too, shared with webmail.  The
production entry points use the system clock, and tests inject fixed
moments into the same state.  Message identifiers, read times, profile
creation and login times, uptime and displayed ages derive from these
clocks.  The ISP task samples its clock once for each outbound queue
scan and passes that timestamp to the queue operation.

Protocol state machines and stores receive timestamps as values. Network
timeouts and webmail session expiry use monotonic time separately.
