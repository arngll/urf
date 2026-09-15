# Configuration reference

`usrv` reads `usrv.kdl` and `noded` reads `noded.kdl`, or the path
given on the command line.  Both files use the same schema; each
binary refuses the sections it does not run.  `usrv --check` and
`noded --check` read a file, report every error in it, and otherwise
print what would run.

**Presence means enabled.**  A service runs when its section is
present in the file; leaving the section out turns it off.  The one
exception is `isp`, which also needs `enabled #true`.

## A daemon's config

```kdl usrv
station {
    callsign "N7LEM"
}
tnc {
    address "http://127.0.0.1:9100"
}
telemetry {
    log_filter "info"
}
tnc_emu_port {
    mode "TNC2"
    pty_path "/dev/tnc0"
    streams 4
    callsign "N7LEM-7"
}
```

## A node's config

```kdl noded
station {
    callsign "N7LEM"
    sysop_password "hunter2"
    tls {
        auto_cert #true
    }
}
tnc {
    address "http://127.0.0.1:9100"
}
services {
    aprs {
        id "N7LEM-9"
        is_passcode 12345
        lat 47.6
        lon -122.3
    }
    node {
        address {
            netrom "LEM" quality=200
        }
    }
    telnet { tcp "127.0.0.1" 8010 }
    ssh { tcp "*" 8022 }
    http { tcp "*" 8080 }
    finger { tcp "127.0.0.1" 79 }
    mail {
        address {
            ax25 "N7LEM-1"
            netrom "LEMBBS" quality=200
        }
        smtp { tcp "127.0.0.1" 2525 }
        pop3 { tcp "127.0.0.1" 1110 }
        ftp { tcp "127.0.0.1" 2121; passive_ports 50000 50100 }
        abtp { address { ax25 "N7LEM-3" } }
        data_dir "/var/lib/noded/mail"
        sysop_calls { - "N7LEM" }
        forward_remote {
            id "VK2DOT"
            fwd_interval 600
            ax25 port=1
            abtp password="s3cret" call="VK2DOT-3"
        }
        forward_remote {
            id "W1AW"
            to_calls { - "W1AW" }
        }
    }
    chat {
        address {
            ax25 "N7LEM-2"
            netrom "LEMCHT" quality=255
        }
        welcome "Welcome to LEM chat"
    }
    relay { tcp "127.0.0.1" 8772 }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address { ax25 "N7LEM-4" }
    }
}
```

## How to read the tables

Every key is listed under the section it belongs to, as
`section.key`.  A section that several places share — the listener
keys, an `address` block, a `duration` — is described once, under
the path it is first reached on, and the other places name it.

Value types: a *string* is quoted; a *callsign* is a string such as
`"N7LEM-1"`; a *bool* is `#true` or `#false`; an *integer* has the
range shown; a *path* is a string naming a file or directory; a
*list* is dash items, `sysop_calls { - "N7LEM" }`; a *block* has
children in braces; *blocks* may repeat; a *duration* is written any
of three ways:

```kdl

services {
    mail {
        maint_interval "24h"
    }
}
```

A section's table says which binary reads it: usrv, noded, or both.
Each binary refuses a section the other one reads.

## `station` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `station.callsign` | callsign | none; both binaries need it | The station's callsign: what the node answers at and calls as. |
| `station.netrom_callsign` | callsign | none | The callsign NET/ROM circuits are addressed to, when it is not `station.callsign`. |
| `station.ax25_callsign` | callsign | none | The callsign the node places AX.25 calls as, when it is not `station.callsign`. |
| `station.storage` | path | `"./data"` | Where the SQLite databases and the SSH host key live; `":memory:"` keeps nothing. |
| `station.ctext` | string | `""` | The connect text sent to a caller (noded). |
| `station.info` | string | `""` | What the `INFO` command shows (noded). |
| `station.locator` | string | `""` | The Maidenhead locator (noded). |
| `station.sysop_password` | string | `""` | The sysop password; empty disables sysop login everywhere (noded). |
| `station.srp_enable_bbs` | bool | `#false` | Offer SRP authentication to BBS callers (noded). |
| `station.tls` | block | none | The certificate for listeners that do not name their own (noded). |
| `station.tls.cert_path` | path | none | The certificate. |
| `station.tls.key_path` | path | none | Its private key. |
| `station.tls.auto_cert` | bool | `#false` | Generate a self-signed certificate instead. |

## `tnc` (both)

Present, the binary attaches to the protocol engine, ukza, which is
to the station what a TNC was; absent, it runs unattached.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tnc.address` | string | required | ukza's session interface: `"unix:/path"` for a socket on this host, `"http://host:port"` for one elsewhere. |

## `telemetry` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `telemetry.otlp_endpoint` | string | none | An OpenTelemetry collector to export to. |
| `telemetry.service_name` | string | `"ubpq"` | The service name reported to the collector. |
| `telemetry.log_filter` | string | `"info"` | The log filter, in `tracing` directive syntax. |

## `tnc_emu_port` (usrv, repeats)

One block per emulated TNC.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tnc_emu_port.enabled` | bool | `#true` | `#false` keeps the block but does not start it. |
| `tnc_emu_port.mode` | string | `"TNC2"` | `"TNC2"` or `"DED"` (WA8DED hostmode). |
| `tnc_emu_port.pty_path` | path | `""` | The PTY to present the TNC on. |
| `tnc_emu_port.streams` | integer 0–255 | `1` | How many channels the TNC offers. |
| `tnc_emu_port.callsign` | callsign | none | The callsign the emulated TNC identifies as. |

## `services` (noded)

Each child is a service; the service runs because its block is
present.  A service block written at the top level of the file is
read the same way when `services` does not also have it.

| Key | Type | Meaning |
| --- | --- | --- |
| `services.node` | block | The node's command interface: where it answers besides the station callsign. |
| `services.telnet` | block | A telnet listener; the listener keys below. |
| `services.ssh` | block | An SSH listener. |
| `services.http` | block | The web interface. |
| `services.finger` | block | A finger listener; the listener keys. |
| `services.chat` | block | The chat server. |
| `services.aprs` | block | The APRS digipeater and IGate. |
| `services.upnp` | block | Map the configured listeners through the router by UPnP; the block is empty. |
| `services.mqtt` | block | Publish what the station hears to an MQTT broker. |
| `services.mail` | block | The BBS: its settings, where it answers, and its listeners. |
| `services.relay` | block | The FBB relay port. |
| `services.spawn` | blocks | `spawn "NAME" { … }`, an external command offered as a service. |

### `services.node`

The node answers at the station callsign whatever this says; the
block adds addresses of its own.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.node.address` | block | none | Where the node also answers, and the NET/ROM aliases it is advertised under; the address keys below. An alias here is the node's alias, reaching the callsign NET/ROM circuits are addressed to. |

### The listener keys, `services.telnet`

Every listening service takes these.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.telnet.tcp` | host and port, repeats | none | `tcp "127.0.0.1" 8010`: bind this address; `"*"` is every interface. |
| `services.telnet.tcp.tls` | block | none | Serve TLS on this binding. |
| `services.telnet.tcp.tls.cert` | path | required | The certificate. |
| `services.telnet.tcp.tls.key` | path | required | Its private key. |
| `services.telnet.port` | integer 0–65535 | none | The legacy spelling: one binding on every interface. |

### `services.ssh`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.ssh.tcp` | host and port, repeats | none | As `services.telnet.tcp`. |
| `services.ssh.port` | integer | none | As `services.telnet.port`. |
| `services.ssh.host_key` | path | `ssh_host_key` under `storage.sqlite_data_dir` | The host key; generated when the file does not exist. |

### `services.http`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.http.tcp` | host and port, repeats | none | As `services.telnet.tcp`. |
| `services.http.port` | integer | none | As `services.telnet.port`. |
| `services.http.rhp_enabled` | bool | `#true` | Serve the RHP node map. |

### `services.chat`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.chat.address` | block | none | Where chat answers; the address keys. |
| `services.chat.welcome` | string | `""` | The text shown on joining. |
| `services.chat.link` | blocks | none | A link to another chat node. |
| `services.chat.link.remote` | callsign | required | The node to link to. |
| `services.chat.link.alias` | string | `""` | Its alias. |
| `services.chat.chat_link` | blocks | none | The legacy spelling of `services.chat.link`. |

### The address keys, `services.node.address`

Where a service answers callers.  Each key may repeat.

| Key | Type | Meaning |
| --- | --- | --- |
| `services.node.address.ax25` | callsign | Answer AX.25 calls to this callsign. |
| `services.node.address.netrom` | alias, `quality=` | Answer NET/ROM calls to this alias, advertised at this quality (1–255). |
| `services.node.address.tcp` | host and port | Answer TCP connections here. |

### `services.mail`

The BBS: its settings, its forwarding partners, where it answers,
and its listeners.  Present, the BBS runs.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.mail.data_dir` | path | `"./mail"` | Where messages are kept. |
| `services.mail.sysop_calls` | list of callsigns | none | Callsigns with sysop rights in the BBS. |
| `services.mail.otp_keyphrase` | string | none | The one-time-password keyphrase for sysop login over radio. |
| `services.mail.wp_enabled` | bool | `#false` | Take part in the white pages. |
| `services.mail.personal_lifetime_days` | integer | `30` | How long a personal message is kept. |
| `services.mail.bulletin_lifetime_days` | integer | `30` | How long a bulletin is kept. |
| `services.mail.traffic_lifetime_days` | integer | `30` | How long an NTS message is kept. |
| `services.mail.bid_lifetime_days` | integer | `60` | How long a BID is remembered. |
| `services.mail.maint_interval` | duration | `"24h"` | How often maintenance runs; `0` turns it off. |
| `services.mail.maint_interval.secs` | integer | `0` | The block spelling of a duration: seconds. |
| `services.mail.maint_interval.nanos` | integer | `0` | The block spelling of a duration: nanoseconds. |
| `services.mail.ltfrom_entry` | blocks | none | A lifetime override by sender. |
| `services.mail.ltfrom_entry.call` | string | `""` | The sender. |
| `services.mail.ltfrom_entry.days` | integer | `0` | The lifetime. |
| `services.mail.ltfrom` | list of blocks | none | The same overrides as dash items. |
| `services.mail.ltto_entry` | blocks | none | A lifetime override by recipient; the keys of `services.mail.ltfrom_entry`. |
| `services.mail.ltto` | list of blocks | none | The same as dash items. |
| `services.mail.ltat_entry` | blocks | none | A lifetime override by AT address; the keys of `services.mail.ltfrom_entry`. |
| `services.mail.ltat` | list of blocks | none | The same as dash items. |
| `services.mail.four_char_cont` | bool | `#false` | Match continents by four characters. |
| `services.mail.readdress_local` | bool | `#false` | Readdress locally entered messages. |
| `services.mail.readdress_received` | bool | `#false` | Readdress received messages. |
| `services.mail.warn_no_route` | bool | `#true` | Tell the sender when a message has no route. |
| `services.mail.send_p_to_multiple` | bool | `#false` | Send a personal message to every matching route. |
| `services.mail.max_tx_size` | integer | `99999` | The largest message sent. |
| `services.mail.max_rx_size` | integer | `99999` | The largest message accepted. |
| `services.mail.dont_hold_new_users` | bool | `#false` | Do not hold messages from unknown users. |
| `services.mail.send_sys_to_sysop_call` | bool | `#false` | Deliver messages to SYSOP to `services.mail.sysop_calls`. |
| `services.mail.send_bbs_to_sysop_call` | bool | `#false` | Deliver messages to the BBS callsign to the sysop. |
| `services.mail.send_non_delivery_msgs` | bool | `#true` | Send non-delivery notices. |
| `services.mail.localtime` | bool | `#false` | Show times in local time. |
| `services.mail.max_age_days` | integer | `30` | Refuse messages older than this. |
| `services.mail.user_lifetime_days` | integer | `0` | Forget users idle for this long; `0` keeps them. |
| `services.mail.fwd_aliases` | list of strings | none | Forwarding aliases. |
| `services.mail.override_unsent` | bool | `#false` | Let maintenance expire unsent messages. |
| `services.mail.suppress_maint_email` | bool | `#false` | Do not mail the maintenance report. |
| `services.mail.generate_traffic_report` | bool | `#true` | Mail the traffic report. |
| `services.mail.forward_remote` | blocks | none | A forwarding partner; below. |
| `services.mail.filters` | block | none | Message filters; below. |
| `services.mail.autofwd` | block | none | Automatic route selection; below. |
| `services.mail.address` | block | none | Where the BBS answers; the address keys. |
| `services.mail.smtp` | block | none | An SMTP listener; the listener keys. |
| `services.mail.pop3` | block | none | A POP3 listener; the listener keys. |
| `services.mail.nntp` | block | none | An NNTP listener; the listener keys. |
| `services.mail.imap` | block | none | An IMAP listener; the listener keys. |
| `services.mail.ftp` | block | none | An FTP listener. |
| `services.mail.ftp.tcp` | host and port, repeats | none | As `services.telnet.tcp`. |
| `services.mail.ftp.port` | integer | none | As `services.telnet.port`. |
| `services.mail.ftp.passive_ports` | two integers | `49152 65535` | The passive data port range. |
| `services.mail.abtp` | block | none | Answer ABTP forwarding partners. |
| `services.mail.abtp.address` | block | none | Where ABTP answers; the address keys. |

### `services.mail.forward_remote`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.mail.forward_remote.id` | callsign | required | The partner BBS. |
| `services.mail.forward_remote.enabled` | bool | `#true` | `#false` keeps the block but does not forward. |
| `services.mail.forward_remote.to_calls` | list of strings | none | Route messages to these callsigns here. |
| `services.mail.forward_remote.at_calls` | list of strings | none | Route messages at these BBSs here. |
| `services.mail.forward_remote.ha_patterns` | list of strings | none | Route bulletins whose hierarchical address matches here. |
| `services.mail.forward_remote.ha_patterns_personal` | list of strings | none | The same for personal messages. |
| `services.mail.forward_remote.fwd_interval` | integer seconds | `3600` | How often to call. |
| `services.mail.forward_remote.rev_fwd_interval` | integer seconds | `0` | How often to poll for reverse forwarding; `0` is `fwd_interval`. |
| `services.mail.forward_remote.reverse_flag` | bool | `#false` | Ask the partner for its mail after sending ours. |
| `services.mail.forward_remote.max_fbb_block_size` | integer | `10000` | The largest FBB block. |
| `services.mail.forward_remote.allow_blocked` | bool | `#false` | Offer FBB blocked mode. |
| `services.mail.forward_remote.allow_compressed` | bool | `#false` | Offer FBB compression. |
| `services.mail.forward_remote.allow_b1` | bool | `#false` | Offer FBB B1. |
| `services.mail.forward_remote.allow_b2` | bool | `#false` | Offer FBB B2. |
| `services.mail.forward_remote.send_ctrl_z` | bool | `#false` | End messages with Ctrl-Z rather than `/EX`. |
| `services.mail.forward_remote.personal_only` | bool | `#false` | Forward personal messages only. |
| `services.mail.forward_remote.send_new` | bool | `#false` | Call as soon as a message is queued. |
| `services.mail.forward_remote.con_timeout` | integer seconds | `120` | How long to wait for the connection. |
| `services.mail.forward_remote.bbsha` | string | `""` | The partner's hierarchical address. |
| `services.mail.forward_remote.fwd_times` | list of strings | none | When calling is allowed. |
| `services.mail.forward_remote.connect_script` | list of strings | none | The connect script. |
| `services.mail.forward_remote.ax25` | `port=` and `via=` | NET/ROM | Call on this AX.25 port (1–128, default `1`), through `via="A,B"`; absent, the partner is reached by NET/ROM. |
| `services.mail.forward_remote.abtp` | `password=` and `call=` | FBB | Forward by ABTP: the shared password, and the callsign to dial when it is not `id`. |

### `services.mail.filters`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.mail.filters.rej_from` | list of strings | none | Reject messages from these. |
| `services.mail.filters.rej_to` | list of strings | none | Reject messages to these. |
| `services.mail.filters.rej_at` | list of strings | none | Reject messages at these. |
| `services.mail.filters.rej_bid` | list of strings | none | Reject these BIDs. |
| `services.mail.filters.hold_from` | list of strings | none | Hold messages from these. |
| `services.mail.filters.hold_to` | list of strings | none | Hold messages to these. |
| `services.mail.filters.hold_at` | list of strings | none | Hold messages at these. |
| `services.mail.filters.hold_bid` | list of strings | none | Hold these BIDs. |
| `services.mail.filters.bad_words` | list of strings | none | Hold messages containing these. |
| `services.mail.filters.filter_wp_bulls` | bool | `#false` | Drop white-pages bulletins. |
| `services.mail.filters.dont_check_from_call` | bool | `#false` | Do not check the sender's callsign. |
| `services.mail.filters.refuse_bulls` | bool | `#false` | Refuse every bulletin. |
| `services.mail.filters.fbb_filter` | blocks | none | An FBB-style filter. |
| `services.mail.filters.fbb_filter.action` | one character | `" "` | What to do with a match. |
| `services.mail.filters.fbb_filter.msg_type` | one character | `" "` | The message type it applies to. |
| `services.mail.filters.fbb_filter.from` | string | `""` | The sender pattern. |
| `services.mail.filters.fbb_filter.at` | string | `""` | The AT pattern. |
| `services.mail.filters.fbb_filter.to` | string | `""` | The recipient pattern. |
| `services.mail.filters.fbb_filter.bid` | string | `""` | The BID pattern. |
| `services.mail.filters.fbb_filter.max_len` | integer | `0` | The largest size the filter passes. |

### `services.mail.autofwd`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.mail.autofwd.enabled` | bool | `#false` | Choose routes from observed forwarding. |
| `services.mail.autofwd.reselect_interval_secs` | integer | `3600` | How often to choose again. |
| `services.mail.autofwd.persist` | bool | `#false` | Keep the choices across restarts. |
| `services.mail.autofwd.file` | path | `""` | Where to keep them. |

### `services.aprs`

The APRS digipeater and IGate; `id` is required.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.aprs.id` | callsign | required | The station's APRS callsign. |
| `services.aprs.dest` | string | `"APBPQR"` | The destination (tocall). |
| `services.aprs.is_host` | string | `"rotate.aprs2.net"` | The APRS-IS server. |
| `services.aprs.is_port` | integer | `14580` | Its port. |
| `services.aprs.is_passcode` | integer | none | The APRS-IS passcode. |
| `services.aprs.is_filter` | string | `""` | The APRS-IS filter. |
| `services.aprs.beacon_interval` | integer seconds | `1800` | How often to beacon. |
| `services.aprs.beacon_path` | list of strings | `WIDE1-1`, `WIDE2-1` | The beacon's digipeater path. |
| `services.aprs.gated_path` | list of strings | none | The path for gated packets. |
| `services.aprs.symbol_table` | integer 0–255 | `47` (`/`) | The symbol table. |
| `services.aprs.symbol_code` | integer 0–255 | `35` (`#`) | The symbol. |
| `services.aprs.lat` | number | `0` | Latitude, decimal degrees. |
| `services.aprs.lon` | number | `0` | Longitude, decimal degrees. |
| `services.aprs.phg` | string | `""` | Power, height, gain. |
| `services.aprs.status_msg` | string | `""` | The status text. |
| `services.aprs.port_mask` | integer | `0` | Which ports APRS uses. |
| `services.aprs.rx_only` | bool | `#false` | Receive only. |
| `services.aprs.trace_call` | blocks | `WIDE`, 7 hops | A path alias that is traced. |
| `services.aprs.trace_call.call` | string | `""` | The alias. |
| `services.aprs.trace_call.max_hops` | integer 0–255 | `0` | Its largest hop count. |
| `services.aprs.trace_calls` | list of blocks | none | The same aliases as dash items. |
| `services.aprs.flood_call` | blocks | none | A path alias that is flooded; the keys of `services.aprs.trace_call`. |
| `services.aprs.flood_calls` | list of blocks | none | The same as dash items. |
| `services.aprs.max_stations` | integer | `5000` | How many heard stations to remember. |
| `services.aprs.icon_file` | path | none | The symbol icon sheet the web map uses. |

### `services.mqtt`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.mqtt.host` | string | required | The broker. |
| `services.mqtt.port` | integer | required | Its port. |
| `services.mqtt.user` | string | `""` | The user name. |
| `services.mqtt.password` | string | `""` | The password. |

### `services.relay`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.relay.tcp` | host and port, repeats | none | As `services.telnet.tcp`. |
| `services.relay.port` | integer | none | As `services.telnet.port`. |
| `services.relay.fallback_to_relay` | bool | `#false` | Tell a caller whose login fails that relay is available. |

### `services.spawn`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.spawn.command` | program and arguments | required | `command "/usr/local/bin/wx" "--raw"`. |
| `services.spawn.address` | block | none | Where the command answers; the address keys. |

## `isp` (noded)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `isp.enabled` | bool | `#false` | Exchange mail with an Internet mail provider. |
| `isp.smtp_host` | string | `""` | The SMTP server. |
| `isp.smtp_port` | integer | `25` | Its port. |
| `isp.smtp_tls` | `"none"`, `"starttls"` or `"tls"` | `"tls"` on port 465, else `"starttls"` | How the SMTP connection is secured. |
| `isp.pop3_host` | string | `""` | The POP3 server. |
| `isp.pop3_port` | integer | `110` | Its port. |
| `isp.pop3_tls` | `"none"`, `"starttls"` or `"tls"` | `"tls"` on port 995, else `"starttls"` | How the POP3 connection is secured. |
| `isp.account_name` | string | `""` | The account. |
| `isp.account_pass` | string | `""` | Its password. |
| `isp.auth_needed` | bool | `#false` | Authenticate to SMTP. |
| `isp.gmail_mode` | bool | `#false` | Address mail the way Gmail expects. |
| `isp.ehlo_name` | string | `""` | The name sent in EHLO. |
| `isp.my_domain` | string | `""` | The station's mail domain. |
| `isp.poll_interval_secs` | integer seconds | `300` | How often to poll. |
| `isp.ampr_direct` | bool | `#false` | Deliver to ampr.org addresses directly. |
| `isp.remote_email` | string | `""` | The address mail is sent from. |

## Legacy top-level services

A service block at the top level of the file is read when `services`
does not also have it: `telnet`, `ssh`, `http`, `finger`, `chat`,
`smtp`, `pop3`, `nntp`, `imap`, `ftp` and `spawn` take the same keys
as under `services`.

```kdl
station { callsign "N7LEM" }
telnet { tcp "127.0.0.1" 8010 }
chat { address { ax25 "N7LEM-2" } }
spawn "WX" { command "/usr/local/bin/wx" }
```
