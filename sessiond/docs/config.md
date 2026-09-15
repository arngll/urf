# Configuration reference

`usrv` reads `usrv.kdl` and `noded` reads `noded.kdl`, or the path
given on the command line.  Both files use the same schema; each
binary refuses the sections it does not run.  `usrv --check` and
`noded --check` read a file, report every error in it, and otherwise
print what would run.

**Presence means enabled.**  A service runs when its section is
present in the file; leaving the section out turns it off.  The two
exceptions are `isp` and `upnp`, which also need `enabled #true`.

## A daemon's config

```kdl usrv
identity {
    node_id "N7LEM"
}
engine {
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
identity {
    node_id "N7LEM"
}
engine {
    address "http://127.0.0.1:9100"
}
security {
    sysop_password "hunter2"
}
tls {
    auto_cert #true
}
services {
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
mail {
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
aprs {
    id "N7LEM-9"
    is_passcode 12345
    lat 47.6
    lon -122.3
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
mail {
    maint_interval "24h"
}
beacons {
    id_interval 600
    bt_interval { secs 1800; nanos 0 }
}
```

A section's table says which binary reads it: usrv, noded, or both.
Each binary refuses a section the other one reads.

## `identity` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `identity.node_id` | callsign | none; both binaries need it | The station's callsign. |
| `identity.netrom_id` | callsign | none | The callsign the NET/ROM listener answers at, when it differs from `identity.node_id`. |
| `identity.ax25_id` | callsign | none | The callsign the AX.25 listener answers at, when it differs from `identity.node_id`. |

## `engine` (both)

Present, the binary attaches to the protocol engine; absent, it runs
unattached.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `engine.address` | string | required | The engine's gRPC endpoint, `"http://host:port"`. |

## `telemetry` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `telemetry.otlp_endpoint` | string | none | An OpenTelemetry collector to export to. |
| `telemetry.service_name` | string | `"ubpq"` | The service name reported to the collector. |
| `telemetry.log_filter` | string | `"info"` | The log filter, in `tracing` directive syntax. |

## `storage` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `storage.sqlite_data_dir` | path | `"./data"` | Where the SQLite databases and the SSH host key live; `":memory:"` keeps nothing. |

## `tnc_emu_port` (usrv, repeats)

One block per emulated TNC.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tnc_emu_port.enabled` | bool | `#true` | `#false` keeps the block but does not start it. |
| `tnc_emu_port.mode` | string | `"TNC2"` | `"TNC2"` or `"DED"` (WA8DED hostmode). |
| `tnc_emu_port.pty_path` | path | `""` | The PTY to present the TNC on. |
| `tnc_emu_port.streams` | integer 0–255 | `1` | How many channels the TNC offers. |
| `tnc_emu_port.callsign` | callsign | none | The callsign the emulated TNC identifies as. |

## `beacons` (noded)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `beacons.id_interval` | duration | `10` seconds | How often the ID beacon goes out; `#null` turns it off. |
| `beacons.id_interval.secs` | integer | `0` | The block spelling of a duration: seconds. |
| `beacons.id_interval.nanos` | integer | `0` | The block spelling of a duration: nanoseconds. |
| `beacons.bt_interval` | duration | off | How often the beacon text goes out. |
| `beacons.id_msg` | string | `""` | The ID beacon's text. |
| `beacons.ctext` | string | `""` | The connect text sent to a caller. |
| `beacons.info_msg` | string | `""` | The text the `INFO` command shows. |
| `beacons.btext` | string | `""` | The beacon text. |
| `beacons.hf_ctext` | string | `""` | The connect text sent on HF ports. |

## `security` (noded)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `security.sysop_password` | string | `""` | The sysop password; empty disables sysop login everywhere. |
| `security.srp_enable_bbs` | bool | `#false` | Offer SRP authentication to BBS callers. |

## `tls` (noded)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tls.cert_path` | path | none | The certificate for listeners that do not name their own. |
| `tls.key_path` | path | none | Its private key. |
| `tls.auto_cert` | bool | `#false` | Generate a self-signed certificate instead. |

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
| `services.mail` | block | Where the BBS answers, and its protocol services. |
| `services.smtp` | block | The same as `services.mail.smtp`, written flat. |
| `services.pop3` | block | The same as `services.mail.pop3`, written flat. |
| `services.nntp` | block | The same as `services.mail.nntp`, written flat. |
| `services.imap` | block | The same as `services.mail.imap`, written flat. |
| `services.ftp` | block | The same as `services.mail.ftp`, written flat. |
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

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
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

## `mail` (noded)

The BBS.  Present, the BBS runs.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `mail.data_dir` | path | `"./mail"` | Where messages are kept. |
| `mail.sysop_calls` | list of callsigns | none | Callsigns with sysop rights in the BBS. |
| `mail.otp_keyphrase` | string | none | The one-time-password keyphrase for sysop login over radio. |
| `mail.wp_enabled` | bool | `#false` | Take part in the white pages. |
| `mail.personal_lifetime_days` | integer | `30` | How long a personal message is kept. |
| `mail.bulletin_lifetime_days` | integer | `30` | How long a bulletin is kept. |
| `mail.traffic_lifetime_days` | integer | `30` | How long an NTS message is kept. |
| `mail.bid_lifetime_days` | integer | `60` | How long a BID is remembered. |
| `mail.maint_interval` | duration | `"24h"` | How often maintenance runs; `0` turns it off. |
| `mail.ltfrom_entry` | blocks | none | A lifetime override by sender. |
| `mail.ltfrom_entry.call` | string | `""` | The sender. |
| `mail.ltfrom_entry.days` | integer | `0` | The lifetime. |
| `mail.ltfrom` | list of blocks | none | The same overrides as dash items. |
| `mail.ltto_entry` | blocks | none | A lifetime override by recipient; the keys of `mail.ltfrom_entry`. |
| `mail.ltto` | list of blocks | none | The same as dash items. |
| `mail.ltat_entry` | blocks | none | A lifetime override by AT address; the keys of `mail.ltfrom_entry`. |
| `mail.ltat` | list of blocks | none | The same as dash items. |
| `mail.four_char_cont` | bool | `#false` | Match continents by four characters. |
| `mail.readdress_local` | bool | `#false` | Readdress locally entered messages. |
| `mail.readdress_received` | bool | `#false` | Readdress received messages. |
| `mail.warn_no_route` | bool | `#true` | Tell the sender when a message has no route. |
| `mail.send_p_to_multiple` | bool | `#false` | Send a personal message to every matching route. |
| `mail.max_tx_size` | integer | `99999` | The largest message sent. |
| `mail.max_rx_size` | integer | `99999` | The largest message accepted. |
| `mail.dont_hold_new_users` | bool | `#false` | Do not hold messages from unknown users. |
| `mail.send_sys_to_sysop_call` | bool | `#false` | Deliver messages to SYSOP to `mail.sysop_calls`. |
| `mail.send_bbs_to_sysop_call` | bool | `#false` | Deliver messages to the BBS callsign to the sysop. |
| `mail.send_non_delivery_msgs` | bool | `#true` | Send non-delivery notices. |
| `mail.localtime` | bool | `#false` | Show times in local time. |
| `mail.max_age_days` | integer | `30` | Refuse messages older than this. |
| `mail.user_lifetime_days` | integer | `0` | Forget users idle for this long; `0` keeps them. |
| `mail.fwd_aliases` | list of strings | none | Forwarding aliases. |
| `mail.override_unsent` | bool | `#false` | Let maintenance expire unsent messages. |
| `mail.suppress_maint_email` | bool | `#false` | Do not mail the maintenance report. |
| `mail.generate_traffic_report` | bool | `#true` | Mail the traffic report. |
| `mail.forward_remote` | blocks | none | A forwarding partner; below. |
| `mail.filters` | block | none | Message filters; below. |
| `mail.autofwd` | block | none | Automatic route selection; below. |
| `mail.address` | block | none | The legacy spelling of `services.mail.address`. |
| `mail.smtp` | block | none | The legacy spelling of `services.mail.smtp`. |
| `mail.pop3` | block | none | The legacy spelling of `services.mail.pop3`. |
| `mail.nntp` | block | none | The legacy spelling of `services.mail.nntp`. |
| `mail.imap` | block | none | The legacy spelling of `services.mail.imap`. |
| `mail.ftp` | block | none | The legacy spelling of `services.mail.ftp`. |

### `mail.forward_remote`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `mail.forward_remote.id` | callsign | required | The partner BBS. |
| `mail.forward_remote.enabled` | bool | `#true` | `#false` keeps the block but does not forward. |
| `mail.forward_remote.to_calls` | list of strings | none | Route messages to these callsigns here. |
| `mail.forward_remote.at_calls` | list of strings | none | Route messages at these BBSs here. |
| `mail.forward_remote.ha_patterns` | list of strings | none | Route bulletins whose hierarchical address matches here. |
| `mail.forward_remote.ha_patterns_personal` | list of strings | none | The same for personal messages. |
| `mail.forward_remote.fwd_interval` | integer seconds | `3600` | How often to call. |
| `mail.forward_remote.rev_fwd_interval` | integer seconds | `0` | How often to poll for reverse forwarding; `0` is `fwd_interval`. |
| `mail.forward_remote.reverse_flag` | bool | `#false` | Ask the partner for its mail after sending ours. |
| `mail.forward_remote.max_fbb_block_size` | integer | `10000` | The largest FBB block. |
| `mail.forward_remote.allow_blocked` | bool | `#false` | Offer FBB blocked mode. |
| `mail.forward_remote.allow_compressed` | bool | `#false` | Offer FBB compression. |
| `mail.forward_remote.allow_b1` | bool | `#false` | Offer FBB B1. |
| `mail.forward_remote.allow_b2` | bool | `#false` | Offer FBB B2. |
| `mail.forward_remote.send_ctrl_z` | bool | `#false` | End messages with Ctrl-Z rather than `/EX`. |
| `mail.forward_remote.personal_only` | bool | `#false` | Forward personal messages only. |
| `mail.forward_remote.send_new` | bool | `#false` | Call as soon as a message is queued. |
| `mail.forward_remote.con_timeout` | integer seconds | `120` | How long to wait for the connection. |
| `mail.forward_remote.bbsha` | string | `""` | The partner's hierarchical address. |
| `mail.forward_remote.fwd_times` | list of strings | none | When calling is allowed. |
| `mail.forward_remote.connect_script` | list of strings | none | The connect script. |
| `mail.forward_remote.ax25` | `port=` and `via=` | NET/ROM | Call on this AX.25 port (1–128, default `1`), through `via="A,B"`; absent, the partner is reached by NET/ROM. |
| `mail.forward_remote.abtp` | `password=` and `call=` | FBB | Forward by ABTP: the shared password, and the callsign to dial when it is not `id`. |

### `mail.filters`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `mail.filters.rej_from` | list of strings | none | Reject messages from these. |
| `mail.filters.rej_to` | list of strings | none | Reject messages to these. |
| `mail.filters.rej_at` | list of strings | none | Reject messages at these. |
| `mail.filters.rej_bid` | list of strings | none | Reject these BIDs. |
| `mail.filters.hold_from` | list of strings | none | Hold messages from these. |
| `mail.filters.hold_to` | list of strings | none | Hold messages to these. |
| `mail.filters.hold_at` | list of strings | none | Hold messages at these. |
| `mail.filters.hold_bid` | list of strings | none | Hold these BIDs. |
| `mail.filters.bad_words` | list of strings | none | Hold messages containing these. |
| `mail.filters.filter_wp_bulls` | bool | `#false` | Drop white-pages bulletins. |
| `mail.filters.dont_check_from_call` | bool | `#false` | Do not check the sender's callsign. |
| `mail.filters.refuse_bulls` | bool | `#false` | Refuse every bulletin. |
| `mail.filters.fbb_filter` | blocks | none | An FBB-style filter. |
| `mail.filters.fbb_filter.action` | one character | `" "` | What to do with a match. |
| `mail.filters.fbb_filter.msg_type` | one character | `" "` | The message type it applies to. |
| `mail.filters.fbb_filter.from` | string | `""` | The sender pattern. |
| `mail.filters.fbb_filter.at` | string | `""` | The AT pattern. |
| `mail.filters.fbb_filter.to` | string | `""` | The recipient pattern. |
| `mail.filters.fbb_filter.bid` | string | `""` | The BID pattern. |
| `mail.filters.fbb_filter.max_len` | integer | `0` | The largest size the filter passes. |

### `mail.autofwd`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `mail.autofwd.enabled` | bool | `#false` | Choose routes from observed forwarding. |
| `mail.autofwd.reselect_interval_secs` | integer | `3600` | How often to choose again. |
| `mail.autofwd.persist` | bool | `#false` | Keep the choices across restarts. |
| `mail.autofwd.file` | path | `""` | Where to keep them. |

## `aprs` (noded)

Present with an `id`, the APRS digipeater and IGate run.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `aprs.id` | callsign | none | The station's APRS callsign; without it APRS is off. |
| `aprs.dest` | string | `"APBPQR"` | The destination (tocall). |
| `aprs.is_host` | string | `"rotate.aprs2.net"` | The APRS-IS server. |
| `aprs.is_port` | integer | `14580` | Its port. |
| `aprs.is_passcode` | integer | none | The APRS-IS passcode. |
| `aprs.is_filter` | string | `""` | The APRS-IS filter. |
| `aprs.beacon_interval` | integer seconds | `1800` | How often to beacon. |
| `aprs.beacon_path` | list of strings | `WIDE1-1`, `WIDE2-1` | The beacon's digipeater path. |
| `aprs.gated_path` | list of strings | none | The path for gated packets. |
| `aprs.symbol_table` | integer 0–255 | `47` (`/`) | The symbol table. |
| `aprs.symbol_code` | integer 0–255 | `35` (`#`) | The symbol. |
| `aprs.lat` | number | `0` | Latitude, decimal degrees. |
| `aprs.lon` | number | `0` | Longitude, decimal degrees. |
| `aprs.phg` | string | `""` | Power, height, gain. |
| `aprs.status_msg` | string | `""` | The status text. |
| `aprs.port_mask` | integer | `0` | Which ports APRS uses. |
| `aprs.rx_only` | bool | `#false` | Receive only. |
| `aprs.trace_call` | blocks | `WIDE`, 7 hops | A path alias that is traced. |
| `aprs.trace_call.call` | string | `""` | The alias. |
| `aprs.trace_call.max_hops` | integer 0–255 | `0` | Its largest hop count. |
| `aprs.trace_calls` | list of blocks | none | The same aliases as dash items. |
| `aprs.flood_call` | blocks | none | A path alias that is flooded; the keys of `aprs.trace_call`. |
| `aprs.flood_calls` | list of blocks | none | The same as dash items. |
| `aprs.max_stations` | integer | `5000` | How many heard stations to remember. |
| `aprs.icon_file` | path | none | The symbol icon sheet the web map uses. |

## `location` (noded)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `location.locator` | string | `""` | The Maidenhead locator. |
| `location.map_comment` | string | `""` | The comment shown on node maps. |
| `location.node_map_server` | string | `""` | The node map to report to. |
| `location.chat_map_server` | string | `""` | The chat map to report to. |
| `location.enable_m0lte_map` | bool | `#false` | Report to the M0LTE map. |
| `location.enable_oarc_api` | bool | `#false` | Report to the OARC API. |

## `upnp` (noded)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `upnp.enabled` | bool | `#false` | Map the configured listeners through the router by UPnP. |

## `mqtt` (noded)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `mqtt.host` | string | `""` | The broker. |
| `mqtt.port` | integer | `0` | Its port. |
| `mqtt.user` | string | `""` | The user name. |
| `mqtt.password` | string | `""` | The password. |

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
identity { node_id "N7LEM" }
telnet { tcp "127.0.0.1" 8010 }
chat { address { ax25 "N7LEM-2" } }
spawn "WX" { command "/usr/local/bin/wx" }
```
