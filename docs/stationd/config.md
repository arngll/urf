# Configuration reference
`stationd` reads `stationd.kdl` and `ubbnode` reads `ubbnode.kdl`, or the path
given on the command line.  Both files use the same schema; each
binary refuses the sections it does not run.  `ttylinkd` reads its
own file, described last.  `stationd --check` and
`ubbnode --check` read a file, report every error in it, and otherwise
print what would run; so does `ttylinkd --check`.  `packetd`, `aprsd`,
`kissemud` and `timberwolf` take `--check` too: each reads its file,
holds it to its own schema, and prints what would run, or names every
key the schema refuses, or the first value its parser refuses, and
exits.  None of them binds, dials, or opens a device.

**Presence means enabled.**  A service runs when its section is
present in the file; leaving the section out turns it off.

## A daemon's config

```kdl stationd
station {
    id "N7LEM"
}
sessions {
    address unix "/run/stationd/sessions.sock"
}
tnc {
    address url "http://127.0.0.1:9100"
}
telemetry {
    log_filter "info"
}
```

## A node's config

```kdl ubbnode
station {
    id "N7LEM"
    position 47.6 -122.3
}
tls {
    auto_cert #true
}
netrom {
    id "N7LEM-3"
}
daemon {
    address unix "/run/stationd/sessions.sock"
}
tnc {
    address url "http://127.0.0.1:9100"
}
services {
    aprs {
        address url "http://127.0.0.1:60053"
    }
    node {
        address netrom "LEM" quality=200
    }
    telnet { address tcp "127.0.0.1" 8010 }
    ssh { address tcp "*" 8022 }
    http {
        address tcp "*" 8080
        address tcp "*" 8443 { tls {} }
    }
    finger { address tcp "127.0.0.1" 79 }
    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
        smtp { address tcp "127.0.0.1" 2525 }
        pop3 { address tcp "127.0.0.1" 1110 }
        ftp { address tcp "127.0.0.1" 2121; passive_ports 50000 50100 }
        abtp { address ax25 "N7LEM-3" }
        data_dir "/var/lib/ubbnode/mail"
        forward_remote {
            id "VK2DOT"
            fwd_interval 600
            ax25 port="vhf0"
            abtp password="s3cret" id="VK2DOT-3"
        }
        forward_remote {
            id "W1AW"
            to_calls { - "W1AW" }
        }
    }
    chat {
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=255
        welcome "Welcome to LEM chat"
    }
    relay { address tcp "127.0.0.1" 8772 }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-4"
    }
}
```

## A ttylinkd's config

```kdl ttylinkd
daemon {
    address unix "/run/packetd/sessions.sock"
}
talk {
    address ax25 "KZ2X-4"
    address netrom "KZTALK" quality=200
    at_once 2
    operator {
        address tcp "127.0.0.1" 9030
        callsign "KZ2X"
        identity "/var/lib/ubbnode/identity.db"
    }
}
```

## How to read the tables

Every key is listed under the section it belongs to, as
`section.key`.  A section that several places share — the listener
keys, the address kinds, a `duration` — is described once, under
the path it is first reached on, and the other places name it.

An `address` names its kind first: `address tcp "127.0.0.1" 8010`,
`address ax25 "N7LEM-1"`, `address netrom "LEMBBS" quality=200`,
`address unix "/run/packetd/sessions.sock"`, `address url
"http://host:port"`.  Which kinds a section takes is listed with it.

Value types: a *string* is quoted; a *station ID* is a string such as
`"N7LEM-1"`; a *bool* is `#true` or `#false`; an *integer* has the
range shown; a *path* is a string naming a file or directory; a
*list* is dash items, `bad_words { - "drat" }`; a *block* has
children in braces; *blocks* may repeat; a *duration* is written any
of three ways:

```kdl

services {
    bbs {
        maint { interval "24h" }
    }
}
```

A section's table says which binary reads it: stationd, ubbnode, or both.
Each binary refuses a section the other one reads.

## `station` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `station.id` | station ID | required | The station ID: what the node answers at and calls as. |
| `station.storage` | path | `"./data"` | Where the SQLite databases and the SSH host key live; `":memory:"` keeps nothing. |
| `station.ctext` | string | `""` | The connect text sent to a caller (ubbnode). |
| `station.info` | string | `""` | What the `INFO` command shows (ubbnode). |
| `station.locator` | string | `""` | The Maidenhead locator (ubbnode). |
| `station.position` | latitude and longitude | none | Where the station is, in decimal degrees; what the APRS beacon reports (ubbnode). |
| `station.password_hash` | block | the three below | How hard a new password is to hash: the Argon2id work factor ubbnode hashes passwords and `--add-sysop` with (ubbnode).  A hash keeps the factor it was made with. |
| `station.password_hash.memory_kib` | integer, 8 × `lanes` or more | `19456` | The memory each hash takes, in KiB. |
| `station.password_hash.passes` | integer, 1 or more | `2` | The passes over that memory. |
| `station.password_hash.lanes` | integer, 1 or more | `1` | The lanes the memory is split into. |
| `station.max_data_wait` | duration | `"20ms"` | How long output to a radio circuit waits for more before it goes, from its first byte, so a burst of lines goes as few packets as paclen allows; a full paclen goes at once, and the session's flush or a switch to binary sends what is held.  Telnet and SSH circuits hold nothing (ubbnode). |

## `tnc` (both)

Present, the binary attaches to the protocol engine, packetd, which is
to the station what a TNC was; absent, it runs unattached.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tnc.address` | `unix "/path"` or `url "http://host:port"` | required | packetd's session interface: a socket on this host, or an endpoint elsewhere. |

## `netrom` (ubbnode)

How this station is reached over NET/ROM.  The aliases services are
advertised under are each service's own `address netrom`: a caller
asking for `KZPAD` gets whichever service claimed it.

The node answers NET/ROM circuits at `netrom.id`, or at `station.id`
when there is no `netrom` block, advertised under the node service's
`address netrom` alias.  packetd names the node in NODES by its own NET/ROM
callsign and announces it only while something answers there (ukza-4y8),
so the two must agree: a node at the station callsign needs nothing more
in packetd, and a node at another ID, say `AB8PA-3`, needs packetd's `netrom`
block `callsign "AB8PA-3"` and its NET/ROM ports named `AB8PA-3`.  The
station callsign is then never advertised, since nothing answers it over
NET/ROM (usrv-6so.227).

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `netrom.id` | station ID | required in the block | The station ID NET/ROM circuits are addressed to, when it is not `station.id`. |
| `netrom.route` | neighbour, `port=`, `quality=`, `inp3=`, repeats | none | A static NET/ROM route: `route "VK2DOT" port="vhf" quality=200 inp3=#true`, the neighbour locked at that quality (0 to 255), measured by INP3 when `inp3` is `#true`. |

stationd gives packetd the station's identity and static routes with
`Configure` and the `Route*` operations (packet-api.md 6.11, 6.13),
at boot and again after packetd restarts, when the configuration
names any of `netrom`, `rose`, `arngll` or `port`: the NET/ROM node
is `netrom.id` and the node service's `address netrom` alias, and the
static routes become exactly the ones named here.  A configuration
that names none of them leaves packetd's identity to `packetctl`.

## `rose` (stationd)

The ROSE node, in `packetctl`'s grammar.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `rose.callsign` | station ID | required in the block | The ROSE layer 2 callsign. |
| `rose.address` | X.121 address, repeats | none | The node's ten-digit addresses: `address "3100555123"`. |
| `rose.route` | prefix, `via=`, `port=`, `mask=`, repeats | none | A static ROSE route: `route "3100" via="VK2DOT" port="vhf" mask=4`, the prefix 1 to 10 digits, the mask 0 to 10 significant digits and by default the prefix's length. |

## `arngll` (stationd)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `arngll.address` | HAM-64 address | required in the block | The station's ARNGLL address. |

## `port` (stationd)

`port "vhf" { … }`, one block for each port whose identity the
station names.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `port.callsign` | station ID | the NET/ROM node callsign, else the ROSE callsign | The port's callsign. |
| `port.digipeat` | station IDs | none | The addresses the port repeats for: `digipeat "N7LEM-7" "RELAY"`. |

## `tls` (ubbnode)

The station's certificate: what a binding that says `tls` and names
no certificate of its own presents.  It makes no listener TLS by
itself; a binding without a `tls` block of its own is plain, whatever
this says.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tls.cert_path` | path | none | The certificate. |
| `tls.key_path` | path | none | Its private key. |
| `tls.auto_cert` | bool | `#false` | Generate a self-signed certificate instead. |

## `daemon` (ubbnode, ttylinkd)

Present, ubbnode listens on the station daemon, stationd, for what it
answers over TCP: each `services.telnet` binding, each
`services.ssh` binding, and each spawn service's `address tcp`.  stationd
binds those addresses, speaks telnet and SSH there, logs callers in
against `identity.db`, and hands each logged-in caller to ubbnode as a
circuit, the way packetd hands it a radio caller.  ubbnode refuses a
telnet or SSH binding, or a spawn port on TCP, without it.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `daemon.address` | `unix "/path"` or `url "http://host:port"` | required | stationd's session interface: its `sessions.address`.  For a ttylinkd, the session interface it answers calls through: packetd's `sessions.address`, or stationd's. |

## `talk` (ttylinkd)

Where a ttylinkd answers a person calling to talk, and where the
operators who answer them attach their terminals.  The addresses
are the radio kinds every listener takes; a NET/ROM alias
advertises the first `ax25` address, so the block names one.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `talk.address` | `ax25 "CALL-N"` (with `ports="vhf,uhf"`) or `netrom "ALIAS" quality=N` | at least one `ax25` | Where callers reach the talk service; repeats. |
| `talk.operator` | block | required | Where an operator attaches a terminal. |
| `talk.operator.address` | `tcp "host" port` | required in the block | The port a terminal connects to. |
| `talk.operator.callsign` | station callsign | at least one | Who may answer: an operator attaching a terminal logs in as one of these, with the password `identity` holds for them.  Repeats. |
| `talk.operator.identity` | path | required in the block | The identity database (`identity.db`, the station's) whose passwords the operators prove. |
| `talk.at_once` | integer, 1 or more | `1` | How many conversations the station holds at once; past that a caller is told the operator is busy. |
| `talk.busy` | string | `"The operator is busy.  Please leave mail."` | What a caller is told when every operator is in a conversation. |
| `talk.away` | string | `"Nobody is at the keyboard.  Please leave mail."` | What a caller is told when no operator is attached. |
| `talk.offer` | string | `"*** call from"` | What an operator's terminal shows when a call arrives, followed by who is calling. |

## `telemetry` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `telemetry.otlp_endpoint` | string | none | An OpenTelemetry collector to export to. |
| `telemetry.service_name` | string | the binary's name (`stationd` or `ubbnode`) | The service name reported to the collector. |
| `telemetry.log_filter` | string | `"info"` | The log filter, in `tracing` directive syntax. |

## `sessions` (stationd)

Where stationd serves the session interface for the terminal protocols,
telnet and SSH, which it speaks for the application the way packetd
speaks the radio protocols.  ubbnode names this address in its
`daemon` section and listens there for its telnet and SSH bindings.
stationd authenticates those callers against `identity.db` under
`station.storage`, the same file ubbnode opens.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `sessions.address` | `unix "/path"` or `tcp "host" port` | required | Where the session interface is served. |

## `services` (ubbnode)

Each child is a service; the service runs because its block is
present.  A service block written at the top level of the file is
read the same way when `services` does not also have it.

| Key | Type | Meaning |
| --- | --- | --- |
| `services.node` | block | The node's command interface: where it answers besides the station ID. |
| `services.telnet` | block | Telnet bindings, which stationd serves for ubbnode (see `daemon`); the listener keys below. |
| `services.ssh` | block | SSH bindings, which stationd serves for ubbnode (see `daemon`). |
| `services.http` | block | The web interface. |
| `services.finger` | block | A finger listener; the listener keys. |
| `services.finger.address` | `tcp "host" port`, repeats | As `services.telnet.address`.  Every service that only listens takes it. |
| `services.chat` | block | The chat server. |
| `services.convers` | block | The CONVERS conference. |
| `services.aprs` | block | The APRS daemon, aprsd, that the node's APRS pages and commands read. |
| `services.upnp` | block | Map the HTTP and telnet listeners through the router by UPnP; the block is empty. |
| `services.bbs` | block | The BBS: its settings, where it answers, and its listeners. |
| `services.relay` | block | The FBB relay port. |
| `services.spawn` | blocks | `spawn "NAME" { … }`, an external command offered as a service. |
| `services.gateway` | blocks | `gateway "NAME" { … }`, a callsign that places a call for whoever reaches it, as LinBPQ's CMDALIAS. |

### `services.node`

The node answers at the station ID whatever this says; the
block adds addresses of its own.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.node.address` | an address kind, repeats | none | Where the node also answers, and the NET/ROM aliases it is advertised under; the address kinds below. An alias here is the node's alias, reaching the station ID NET/ROM circuits are addressed to. |

### The listener keys, `services.telnet`

Every listening service takes these.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.telnet.address` | `tcp "host" port`, repeats | none | Bind this address; `"*"` is every interface.  Every address given is listened on. |
| `services.telnet.address.tls` | block | none | Serve TLS on this binding.  Empty, `tls {}`, it presents the station's certificate, and the file must have a `tls` section; with `cert` and `key`, its own.  Without it the binding is plain. |
| `services.telnet.address.tls.cert` | path | none | The binding's own certificate; given with `key`. |
| `services.telnet.address.tls.key` | path | none | Its private key; given with `cert`. |
| `services.telnet.transmit` | `"anyone"`, `"local"` or `"proved"` | `"local"` | Who may connect out over the air from a session here without having proved the callsign they logged in as: anyone who reaches the listener, only a caller who reached a loopback listener, or nobody.  A caller who gave a password or an SRP-6a proof may regardless, and so may a station that arrived over the air, which is transmitting already. |

### `services.ssh`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.ssh.address` | `tcp "host" port`, repeats | none | As `services.telnet.address`. |
| `services.ssh.host_key` | path | `ssh_host_key` under `station.storage` | The host key stationd presents; generated when the file does not exist. |
| `services.ssh.transmit` | `"anyone"`, `"local"` or `"proved"` | `"local"` | As `services.telnet.transmit`.  An SSH caller authenticates in the handshake either way, so this bears only on a listener reached without one. |

### `services.http`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.http.address` | `tcp "host" port`, repeats | none | As `services.telnet.address`. |
| `services.http.rhp_enabled` | bool | `#true` | Serve the RHP node map. |

### `services.chat`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.chat.address` | an address kind, repeats | none | Where chat answers; the address kinds. |
| `services.chat.welcome` | string | `""` | The text shown on joining. |
| `services.chat.link` | blocks | none | A link to another chat node. |
| `services.chat.link.remote` | station ID | required | The node to link to. |
| `services.chat.link.alias` | NET/ROM alias | none | Its alias. |

### `services.convers`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.convers.address` | an address kind, repeats | none | Where the conference answers; empty means by command from the node alone. |
| `services.convers.host` | string | the station's callsign | This host's name, as CONVERS spells it on the wire. |
| `services.convers.channel` | string and number, repeats | none | `channel "wx" 3`, a name the conference accepts for a channel. |
| `services.convers.link` | station IDs, repeats | none | Another conference host to keep a link to. |

### The address kinds, `services.node.address`

Where a service answers callers.  Each line is one address, and
lines may repeat.

| Form | Meaning |
| --- | --- |
| `address ax25 "N7LEM-1"` | Answer AX.25 calls to this station ID. |
| `address ax25 "N7LEM-1" ports="vhf0,udp0"` | Answer AX.25 calls to this station ID on those ports only, named as packetd names them, as LinBPQ's PERMITTEDAPPLS keeps a service off a port; a call on another port is not answered at all. |
| `address netrom "LEMBBS" quality=200` | Answer NET/ROM calls to this alias, advertised at this quality (1–255). |
| `address tcp "host" port` | Answer telnet here, through stationd (see `daemon`); a `tls` block as under `services.telnet.address`.  A spawn service answering here is a spawn port. |

### `services.bbs`

The BBS: its settings, its forwarding partners, where it answers,
and its listeners.  Present, the BBS runs.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.data_dir` | path | `"./mail"` | Where messages are kept. |
| `services.bbs.operator` | station ID | none | Where `O` reaches a person: the address the talk service answers at. |
| `services.bbs.otp_keyphrase` | string | none | The one-time-password keyphrase for sysop login over radio. |
| `services.bbs.wp_enabled` | bool | `#false` | Take part in the White Pages: send the broadcast `wp_broadcast_to` names, and take the updates other BBSs send to `WP`.  The station keeps, looks up and shows the White Pages either way. |
| `services.bbs.wp_broadcast_to` | `"TO@BBS"`, repeats | none | Where the white pages broadcast goes: a bulletin titled `WP Update` to each address at every housekeeping run, saying what changed in the last five days. |
| `services.bbs.srp` | bool | `#false` | Offer SRP authentication to callers. |
| `services.bbs.personal_lifetime_days` | integer | `30` | How long a personal message is kept. |
| `services.bbs.bulletin_lifetime_days` | integer | `30` | How long a bulletin is kept. |
| `services.bbs.traffic_lifetime_days` | integer | `30` | How long an NTS message is kept. |
| `services.bbs.bid_lifetime_days` | integer | `60` | How long a BID is remembered. |
| `services.bbs.max_age_days` | integer | `30` | The oldest a received message may be, by the date on its first R: line, or by the BID lifetime if that is shorter; an older one is held. |
| `services.bbs.maint` | block | none | Present, the station keeps its own mail: expiring messages past their lifetime, purging what it killed, and forgetting old BIDs.  Absent, it does none of that. |
| `services.bbs.maint.interval` | duration | `"24h"` | How often maintenance runs.  Zero is refused: to run none, leave the `maint` block out. |
| `services.bbs.maint.interval.secs` | integer | `0` | The block spelling of a duration: seconds. |
| `services.bbs.maint.interval.nanos` | integer | `0` | The block spelling of a duration: nanoseconds. |
| `services.bbs.maint.packet_log_days` | integer | none | Each maintenance run deletes the packet logs (`PacketLog_YYYY-MM-DD.log` in `storage.data_dir`, written by the sysop's monitor-to-file command) older than this many days.  Absent, they are kept.  Zero is refused. |
| `services.bbs.beacon` | block | none | Send the FBB mail beacons on UI frames; below. |
| `services.bbs.beacon.every` | duration | required | How often.  Zero is refused: to send none, leave the `beacon` block out. |
| `services.bbs.beacon.port` | strings | every port | The ports to send on, by the names packetd gives them. |
| `services.bbs.beacon.headers` | bool | `#true` | Send the header beacon, addressed to `FBB`: one line per bulletin stored since the last beacon, ended by a line naming the last message number and `!!`.  Nothing is sent while no bulletin has arrived. |
| `services.bbs.beacon.mail_for` | bool | `#true` | Send the mail-for beacon, addressed to `MAIL`: `Mail for:` and the callsigns with unread personal mail here.  Nothing is sent while nobody has any. |
| `services.bbs.lifetime_from` | list of blocks | none | Lifetime overrides by sender. |
| `services.bbs.lifetime_from.call` | string | `""` | The sender. |
| `services.bbs.lifetime_from.days` | integer | `0` | The lifetime. |
| `services.bbs.lifetime_to` | list of blocks | none | Lifetime overrides by recipient; the keys of `services.bbs.lifetime_from`. |
| `services.bbs.lifetime_at` | list of blocks | none | Lifetime overrides by AT address; the keys of `services.bbs.lifetime_from`. |
| `services.bbs.hierarchical_address` | string | `""` | This station's own hierarchical address, such as `GB7XXX.GBR.EU`: the area a bulletin has reached when its address holds ours, and the address in the R: line of every message forwarded from here.  One the routing tables cannot read is refused. |
| `services.bbs.four_char_continents` | bool | `#false` | Match continents by four characters. |
| `services.bbs.forward_personal_to_many` | bool | `#false` | Send a personal message to every matching route. |
| `services.bbs.sys_messages_to_sysop` | bool | `#false` | Address the station's own notices to its sysop, such as a message the filters held, to the operator of `station.id` rather than to SYSOP, as LinBPQ's SendSYStoSYSOPCall does. |
| `services.bbs.forward_remote` | blocks | none | A forwarding partner; below. |
| `services.bbs.filters` | block | none | Message filters; below. |
| `services.bbs.autofwd` | block | none | Automatic route selection; below. |
| `services.bbs.address` | an address kind, repeats | none | Where the BBS answers; the address kinds. |
| `services.bbs.smtp` | block | none | An SMTP listener; the listener keys. |
| `services.bbs.pop3` | block | none | A POP3 listener; the listener keys. |
| `services.bbs.nntp` | block | none | An NNTP listener; the listener keys. |
| `services.bbs.imap` | block | none | An IMAP listener; the listener keys. |
| `services.bbs.ftp` | block | none | An FTP listener. |
| `services.bbs.ftp.address` | `tcp "host" port`, repeats | none | As `services.telnet.address`. |
| `services.bbs.ftp.passive_ports` | two integers | `49152 65535` | The passive data port range. |
| `services.bbs.abtp` | block | none | Answer ABTP forwarding partners. |
| `services.bbs.abtp.address` | an address kind, repeats | none | Where ABTP answers; the address kinds. |

### `services.bbs.forward_remote`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.forward_remote.id` | station ID | required | The partner BBS, as it is called; it is known calling from any SSID of its callsign, and a message @ its callsign is for it, as LinBPQ names a BBS. |
| `services.bbs.forward_remote.enabled` | bool | `#true` | `#false` keeps the block: nothing is routed to the partner and the timer does not call it; the partner may still call and is answered. |
| `services.bbs.forward_remote.to_calls` | list of strings | none | Route messages to these callsigns here. |
| `services.bbs.forward_remote.at_calls` | list of strings | none | Route messages at these BBSs here. |
| `services.bbs.forward_remote.ha_patterns` | list of strings | none | Route bulletins whose hierarchical address matches here. |
| `services.bbs.forward_remote.ha_patterns_personal` | list of strings | none | The same for personal messages. |
| `services.bbs.forward_remote.fwd_interval` | duration | `"1h"` | How often the timer calls; `0` never calls on the timer. |
| `services.bbs.forward_remote.rev_fwd_interval` | duration | `0` | The least time between reverse calls, from the last call that reached the partner; `0` is every `fwd_interval`. |
| `services.bbs.forward_remote.reverse_flag` | bool | `#false` | Call the partner for its mail even with nothing to send. |
| `services.bbs.forward_remote.max_fbb_block_size` | integer | `10000` | The largest FBB block. |
| `services.bbs.forward_remote.mbl` | block, `ctrl_z=#true` | absent | Forward to this partner MBL style: a message goes as plain ASCII at its prompt, with no proposals and no compression, ended by `/EX` or, with `ctrl_z=#true`, by Ctrl-Z.  Its SID then offers neither `F` nor `B`.  A partner that sets `allow_b1` or `allow_b2` cannot also be MBL. |
| `services.bbs.forward_remote.allow_b1` | bool | `#false` | Offer FBB B1. |
| `services.bbs.forward_remote.allow_b2` | bool | `#false` | Offer FBB B2. |
| `services.bbs.forward_remote.personal_only` | bool | `#false` | Forward personal messages only. |
| `services.bbs.forward_remote.send_new` | bool | `#false` | Call as soon as a message is queued. |
| `services.bbs.forward_remote.con_timeout` | duration | `"2m"` | How long the partner has to answer our SID when it calls us, and how long a connect script may run, retries included; a caller no block names has 120 seconds. |
| `services.bbs.forward_remote.hierarchical_address` | string | `""` | The partner's hierarchical address, such as `W1AW.CT.USA.NA`.  One the routing tables cannot read is refused. |
| `services.bbs.forward_remote.fwd_times` | list of strings | none | Bands of the day, `HHMM-HHMM` in UTC, when the timer may call; a band may pass midnight. |
| `services.bbs.forward_remote.connect_script` | list of strings | none | The connect script, one line per string: `TIMES`, `C`, `ELSE DELAY`, `PAUSE`, `MSGTYPE`, `SKIPCON`, `SKIPPROMPT`, `TEXTFORWARDING`, `INTERLOCK`, `IDLETIME`, `NEEDLF` as LinBPQ spells them, and anything else sent as typed (forward-session.md). |
| `services.bbs.forward_remote.ax25` | `port=` and `via=` | NET/ROM | Call on this AX.25 port, named as packetd names it, through `via="A,B"`; `port=` is required.  Absent, the partner is reached by NET/ROM. |
| `services.bbs.forward_remote.abtp` | `password=` and `id=` | FBB | Forward by ABTP: the shared password, and the station ID to dial when it is not `id`. |

### `services.bbs.filters`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.filters.rej_from` | list of strings | none | Reject messages from these. |
| `services.bbs.filters.rej_to` | list of strings | none | Reject messages to these. |
| `services.bbs.filters.rej_at` | list of strings | none | Reject messages at these. |
| `services.bbs.filters.rej_bid` | list of strings | none | Reject these BIDs. |
| `services.bbs.filters.hold_from` | list of strings | none | Hold messages from these. |
| `services.bbs.filters.hold_to` | list of strings | none | Hold messages to these. |
| `services.bbs.filters.hold_at` | list of strings | none | Hold messages at these. |
| `services.bbs.filters.hold_bid` | list of strings | none | Hold these BIDs. |
| `services.bbs.filters.bad_words` | list of strings | none | Hold messages containing these. |
| `services.bbs.filters.filter_wp_bulls` | bool | `#false` | Drop white-pages bulletins. |
| `services.bbs.filters.dont_check_from_call` | bool | `#false` | Do not check the sender's callsign. |
| `services.bbs.filters.refuse_bulls` | bool | `#false` | Refuse every bulletin. |
| `services.bbs.filters.fbb_filter` | blocks | none | An FBB-style filter. |
| `services.bbs.filters.fbb_filter.action` | `A`, `R` or `H` | `"A"` | Accept, reject or hold a match. |
| `services.bbs.filters.fbb_filter.msg_type` | `P`, `B`, `T` or `*` | `"*"` | The message type it applies to. |
| `services.bbs.filters.fbb_filter.from` | string | `""` | The sender pattern. |
| `services.bbs.filters.fbb_filter.at` | string | `""` | The AT pattern. |
| `services.bbs.filters.fbb_filter.to` | string | `""` | The recipient pattern. |
| `services.bbs.filters.fbb_filter.bid` | string | `""` | The BID pattern. |
| `services.bbs.filters.fbb_filter.min_len` | integer | `0` | The rule applies to messages at least this long; `0` is any length. |

### `services.bbs.autofwd`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.autofwd.enabled` | bool | `#false` | Choose among equally good partners from observed forwarding. |
| `services.bbs.autofwd.reselect_interval` | duration | `"1h"` | How long a choice stands before it is made again. |

### `services.aprs`

APRS itself, the digipeater, the IGate, the beacon and the station
database, is aprsd's, configured in its own file; ubbnode reads the
database for its `APRS` command and its web pages.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.aprs.address` | `unix "/path"` or `url "http://host:port"` | required | Where aprsd serves ubbnode: its `serve.address`. |
| `services.aprs.icon_file` | path | none | The symbol icon sheet the web map uses. |

### `services.relay`

The FBB relay port.  A caller gives a callsign and a password, and
the port takes the mail it forwards.  A password of the form
`password$port$call` is a PAT gateway login, as LinBPQ's: the station
calls `call`, over AX.25 on the port `port` names, or by NET/ROM when
that is `0`, from the caller's callsign, says `Connected to
call` or why not, and joins the caller to the call until either end
hangs up.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.relay.address` | `tcp "host" port`, repeats | none | As `services.telnet.address`. |
| `services.relay.fallback_to_relay` | bool | `#false` | Tell a caller whose login fails that relay is available. |
| `services.relay.authenticate` | bool | `#false` | Check the caller's password, or the part of a PAT gateway login before the first `$`, against the identity database, and refuse a wrong one or a disabled account. Unchecked, as LinBPQ's relay is, by default. |

### `services.beacons`

Periodic UI frames.  One `beacon` node per beacon, its text the
node's own argument.  `KZ2X-1/N` addressed to `ID` is the Kantronics
node advertisement; a line addressed to `BEACON` is the
informational kind.

```kdl

services {
    beacons {
        beacon from="KZ2X-1" to="ID" every="30m" port="2m" "KZ2X-1/N"
        beacon to="BEACON" via="BROCK" every="1h" port="2m" "KZ2X, Cambridge MA"
    }
}
```

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.beacons.beacon` | text, and properties | none, repeats | One beacon, its text the node's own argument.  `to=` is the destination it is addressed to, such as `ID` or `BEACON`, and is required; `every=` is how often, and is required.  `from=` is the station ID it is transmitted as, `station.id` when absent; `via=` names digipeaters, comma separated; `port=` names the ports to send on, comma separated, by the names packetd gives them, every port when absent; `name=` is what the logs call it. |

### `services.heard`

What the station remembers of the stations it has heard, which
`MHEARD` lists.  A station is remembered once per port and per way it
was heard, so one that both sends frames and connects is two lines.
The list is trimmed in the background rather than as a station is
heard: `MHEARD` never shows more than `keep` of them, and the rest
are deleted on the next pass.

```kdl

services {
    heard { keep 500; every "5m" }
}
```

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.heard` | block | `keep 500`, `every "5m"` | The heard list's size and how often it is trimmed.  Absent, the defaults apply: the list is always bounded. |
| `services.heard.keep` | integer | `500` | The most stations to remember, and the most `MHEARD` shows.  Zero is refused. |
| `services.heard.every` | duration | `"5m"` | How often the stations past `keep` are deleted. |


### `services.spawn`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.spawn.command` | program and arguments | required | `command "/usr/local/bin/wx" "--raw"`. |
| `services.spawn.attach` | `"tty"`, `"socket"` or `"pty"` | `"tty"` | How stationd attaches the program to the session: `tty` is a socket pair under stationd's line discipline, which the program controls through `Tty` on its station socket; `socket` is a socket pair with no discipline; `pty` is a fresh pseudo-terminal, `signals=#false` clearing `ISIG` (session-manager.md 4.1.1). |
| `services.spawn.address` | an address kind, repeats | none | Where the command answers; the address kinds. |

### `services.gateway`

A caller who reaches a gateway's address is joined to the call it
names, placed as the node's `CONNECT` places one: from the caller's
callsign, its SSID flipped when the caller came over the air.  When
the call ends the caller is at the node.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.gateway.call` | `ax25 "call" port="name" [via="digi,…"]` or `netrom "node"` | required | The call placed: an AX.25 link on the port named, through the digipeaters named, or a NET/ROM circuit. |
| `services.gateway.address` | an address kind, repeats | none | Where the gateway answers; the address kinds. |

## `isp` (ubbnode)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `isp.smtp_host` | string | none | The SMTP server; without it no mail goes out. |
| `isp.smtp_port` | integer | `25` | Its port. |
| `isp.smtp_tls` | `"none"`, `"starttls"` or `"tls"` | `"tls"` on port 465, else `"starttls"` | How the SMTP connection is secured. |
| `isp.pop3_host` | string | none | The POP3 server; without it no mail is fetched. |
| `isp.pop3_port` | integer | `110` | Its port. |
| `isp.pop3_tls` | `"none"`, `"starttls"` or `"tls"` | `"tls"` on port 995, else `"starttls"` | How the POP3 connection is secured. |
| `isp.account_name` | string | none | The account; required with `pop3_host`, and with `auth_needed`. |
| `isp.account_pass` | string | `""` | Its password. |
| `isp.auth_needed` | bool | `#false` | Authenticate to SMTP as `account_name`. |
| `isp.gmail_mode` | bool | `#false` | Address mail the way Gmail expects. |
| `isp.ehlo_name` | string | `"ubb"` | The name sent in EHLO. |
| `isp.my_domain` | string | `"ubb.local"` | The station's mail domain. |
| `isp.poll_interval` | duration | `"5m"` | How often to poll, no oftener than `"30s"`. |
| `isp.remote_email` | string | none | The address mail is sent from. |
