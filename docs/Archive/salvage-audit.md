# Salvage Audit — Toward the Standalone Session Server

Audited 2026-09-01 by a 26-agent adversarially-verified review (every
subsystem surveyed, every keep/junk verdict spot-checked against the
tree with `rg` and direct reads).  This document is the durable record
of the verdicts and of the target architecture that motivates them.

## End-state

ubpq is stripped to a **standalone session-handling server**: the TTY
model, session modes, command processing, and user-facing services
(BBS, mail, chat, web).  The protocol stack — AX.25 L2, NET/ROM,
digipeating, modem drivers — is owned by **ukza**
(`/home/cross/projects/ukza`), which the session server reaches over
**gRPC**.

ukza today: pure protocol crate (AX.25 v2.2 typestate machine with
proptests and TLA+ models, tx/rx windows, XID, segmentation,
compression; NET/ROM and ROSE as unwired libraries; ARNGLL), a
thread-per-port/thread-per-link daemon, and a *downward* gRPC client
boundary to the timberwolf softmodem (`proto/modem.proto`).  ukza has
**no upward API yet**: `Indication::Data` is logged and discarded, the
daemon never emits `ConnectRequest`/`DataRequest`, and NET/ROM has no
router thread.  The session API must be built there, at DL-primitive
granularity — connect/disconnect/PID-tagged data streams keyed by
(remote, local), pull-based reads so gRPC backpressure drives RNR,
listener registration, port enumeration, UI-frame send.

On the ubpq side the seams already exist:

* `protocol/src/transport.rs` — the `Adapter` trait is the exact
  interface a gRPC-to-ukza client implements; session modes already
  speak it.
* `core/src/tasks/l4/policy.rs` — `SessionPolicy` is the
  incoming-session ingress seam.
* `apps/src/session/mode/mod.rs` — `Maker` must split into a pure
  mode factory plus a transport connector (the gRPC client).

The fault line for every verdict below: **anything that touches an
AX.25 frame, a NET/ROM packet, or modem hardware belongs to ukza;
anything that touches a user belongs here.**

## Verdict summary

Nothing is deployed, so "delete without changing running behavior"
covers everything below; the constraint is only that the workspace
compiles and its tests pass after each deletion commit.

**Standing rule (owner, 2026-09-01): this document is analysis, not a
work order.**  The junk verdicts are role-based; several unwired or
unreachable modules are features the owner wanted that earlier
tooling failed to integrate (the MQTT/monitor bridge is confirmed
kept; others TBD).  Nothing gets deleted without item-level owner
approval — treat the lists below as a review agenda.

| Disposition | ~LoC | What |
|---|---|---|
| Keep | ~55k | TTY, session modes, transports, BBS/mail/web/chat services, store, auth, config-parse half, migrate/cfg, tooling |
| Delete now (dead or junk-by-role) | ~40k | ext drivers, rig, ip, mail halo, migrate/data, agw, mqtt, apps orphans, aprs dead half, nrtcp, uiarq |
| Delete at the gRPC split | ~45k | core tasks (ax25/l2/l3/l4/port), protocol l2/l3/l4/arngll, wire-format types, frame drivers, port_manager |
| Port to ukza first | ~4k | NET/ROM L3 semantics, AXIP, protocol lore (see below) |

## Keep (verified good, session-server role)

* `apps/src/tty.rs` — faithful implementation of [tty.md](tty.md):
  split `TtyReader`/`TtyWriter`, biased inline commands,
  `raw_pending` vs `line_buf`, cancel-safety tests.  Known debt: the
  `TtyIo` adapter (`tty.rs:775`) converts lines through
  `from_utf8_lossy`, so no production session sees bytes — the
  `session::Io` trait must go byte-oriented and the adapter deleted.
* `apps/src/session/` — lifecycle loop, `Mode` trait + cache,
  the four real modes (node, bbs, chat, gateway).
* `apps/src/node/` — logos lexer, `CommandParser`/`CommandStack`,
  structural sysop gating (parser pushed only after PASSWORD).
* Transports: `telnet/` (duplex-stream integration tests), `ssh/`
  (+ read-only SFTP), `http/terminal.rs` WebSocket terminal,
  `relay.rs` (the *working* B2F inbound path, socket-pair tested).
* Services: `bbs/` (sans-IO MVC, ~90 exact tests), `webmail/`,
  `nntp/`, `imap/`, `pop3.rs`, `smtp.rs`, `ftp.rs`, `finger.rs`,
  `mail_admin/`, `isp/` (needs TLS), chat engine, APRS parse/ +
  StationDb + dupe filter.
* `mail/` core: fbb codecs (sid/proposal/transfer/b2/compress),
  engine, routing, filters, housekeeping, connect scripts, ui_beacon.
* `store/` — SQLite closure-dispatch actor; message, profile, hadr,
  mheard, wp stores.
* Substrate: `auth.rs` (SRP-6a/Argon2), `format.rs`, `util.rs`,
  `tls.rs`, `src/telemetry.rs`, `tools/`, `test-util/`,
  `migrate/cfg` (BPQ32→KDL onboarding), config KDL parse
  (session-side half).
* Session-side types: `station::Id`/`Callsign`/`Ssid`, `message`,
  `user`, `wp`, `keys::SessionKey`, `config/services.rs`, `crypto/`,
  `bid.rs`, `fwd_history.rs`, `port::Num`, `netrom::routing::Quality`.
* `apps/src/mqtt/` — kept by owner decision (2026-09-01): the
  monitor/session/mail-event MQTT bridge is a wanted feature.
  Rework notes from the audit: replace the hand-rolled MQTT 3.1.1
  client with a crate, derive uptime from `started_at` instead of
  accruing 60 per ping tick (`bridge.rs:160`), and wire or drop the
  unused pub surface (`SessionPayload`, `MailEventPayload`, topic
  builders).

## Deletion candidates (owner review required; none executed)

Everything here has zero live consumers (rg-verified) or is
junk-by-role with nothing running against it.  Per the standing rule
above, each item needs explicit owner approval before removal — some
of these are wanted-but-unwired features, not abandoned code.

* **drivers ext family (~15.6k)**: `tcpmodem/` (vara, ardop, winmor,
  v4, hsmodem, freedata), `scspactor/`, `aeapactor/`, `kampactor/`,
  `halpactor/`, `serialtnc/`, `winrpr/`, `multipsk/`, `drats/`,
  `fldigi/`, `agwclient/driver.rs`, `kiss/hf_driver.rs`.
  `create_ext_driver` has no production caller; `main.rs` skips ext
  drivers with a ubpq-8xg warning.  Coupled: `drivers/src/i2c.rs` +
  `pitnc.rs` + the kiss I2c transport arms + `types/src/i2c.rs` +
  `PortConfig.i2c`.  Also the `create_driver` factory, driver-api's
  `ExtPortDriver`/`NodeApplication`/`SessionReport`, kiss raw
  `RxData` mode.
* **`rig/` crate (5.4k)**: zero `ubpq_rig` references in any .rs
  file; phantom Cargo.toml edges from root and drivers.
* **`ip/` crate (2.6k)**: bridge/ARP/TUN/ICMP have zero consumers;
  only `IpStats` counters (tx permanently zero) and two log stubs are
  wired.  Consumers (IPROUTE/NAT commands, metrics) render lying
  zeros and go with it.
* **mail dead halo (~3.3k)**: `mbl.rs`, `adif.rs`, `yapp.rs`,
  `rms.rs`, `hadr.rs` (duplicate of store's), `otp.rs`,
  `forward_state.rs`, `cms_auth.rs`, `profile/mod.rs`, plus dead
  engine/routing surface (`prioritize_by_hadr`, `ForwardResult`,
  `new_with_filters`, `set_filter_config`, `check_flood_control`,
  `check_nts_routing`, `reroute_all_messages`).
* **`migrate/data/` (2.0k)**: no `[[bin]]`, zero consumers.  The
  BPQ32 binary-layout knowledge (32/64-bit record autodetection,
  65 tests) is recoverable from history; see the wanted-features
  register.
* **apps orphans (~3.7k)**: `ais.rs`, `multicast.rs`, `drats.rs`
  (dead duplicate of the driver's private codec), `spawn_listener.rs`
  (not even in the module tree — never compiled), `codec.rs` (defective
  `\r\r\n` duplicate of tty's conversion; sole caller chain is dead),
  `tnc/` (zero callers, admitted stub), `tnc_emu/ded.rs` (parsed but
  never dispatched), `http/rigctl_ws.rs` (hardcoded facade),
  `abtp/` module (orphaned second ABTP wiring), `agw/monitor.rs`,
  `session/mode/spawn.rs` + `mode/abtp.rs` + dead
  `SessionPolicy::{Bbs,FbbRelay,Abtp}` / `Next::{Spawn,Abtp}` /
  `SpawnCommand`, telnet `server_echo`/`write_crlf`,
  `isp/config.rs` re-export shim.
* **junk-by-role, wired but nothing runs**: `agw/` (needs
  `l2::LinkLayer`, which dies with the stack; also half-broken —
  port-0 ConnKey corruption, dead monitor stream).  `mqtt/` was in
  this category but is KEPT by owner decision — see the keep list.
* **core dead (~1.3k)**: `nrtcp/` (zero external refs, sole winnow
  user), `tasks/l2/arngll.rs` (orphan — no `mod` declaration, never
  compiled), `PortTimingParams`.
* **protocol dead (0.9k)**: `l2/uiarq.rs` (self-referential only),
  top-level `compress.rs` (not declared in lib.rs — never compiled).
* **aprs dead half (~1.6k)**: `digi.rs` (unreachable; integration
  discards the computed path — could never digipeat correctly),
  `gps.rs`, `weather.rs` (no data source; `last_wx_report` never
  written), `message_handler.rs` (both enqueue paths dead),
  `gate.rs::gate_is_to_rf` (dead duplicate with a wrong-callsign
  bug), `geo.rs`, `is_client.rs` dead enums (keep
  `build_login_string`), smart-beacon block, `add_object`/
  `kill_object`, `decode_mic_e_full`, `Config.gated_path`.
* **store/chat dead**: `store/src/bid.rs` (BID dedup lives in the
  message store's `msg_bids`), the no-op `load`/`save`/
  `save_if_dirty`/`is_dirty` lifecycle API and its dutiful callers,
  the unused `mock` feature; chat `monitor_log`/history-JSON/
  `execute_connect_script`, `frame_user_info`, `Link.rtt`
  (always `None`).
* **types dead**: `ApplCall`, error.rs duplicate `Io`/`IoError`
  variants, `lib.rs` protocol re-exports, unused `num-bigint` dep.
* **manifest edges**: root `ubpq-ip`/`ubpq-rig` deps, drivers
  `ubpq-rig` dep, stale `exclude = ["migrate/db"]`.

## Delete at the gRPC split (not before)

Good-quality code whose role moves to ukza.  Do not polish it.

* `core/src/tasks/{ax25,l2,l3,l4,port}.rs` (~12.8k) — including the
  recently reworked connected loop and the L4 circuit mux (which has
  a real premature-`Connected` bug: `circuit_mux.rs:243-254` fires
  before CACK; only the `l4_session` path is affected).
* `protocol/src/{l2,l3,l4,arngll}` — after porting L3 semantics to
  ukza (below).
* `types/src/{ax25,netrom::frame+circuit,arngll,driver.rs}` and
  `station.rs` WireId section (~3.3k).
* Frame-level drivers (`kiss/`, `axip/`, `ether/`, `hdlc/`,
  `vkiss/`, `sixpack/`, `bpqtoagw/` + `agwclient/{base,codec}`)
  — these stay as the transitional radio path until the gRPC client
  works, then move behind ukza.
* `core/src/port_manager.rs` (stats never incremented, STOP PORT
  display-only), `monitor.rs` byte-level parse half, `node_map.rs`
  hand-encoded UI frame, protocol config sections in `kdl_parse.rs`
  (port/route/ax25/netrom/xdigi/axip/bridge), and the protocol
  half of `src/main.rs` wiring.

## Port to ukza before deleting here

* **NET/ROM L3 semantics** (`protocol/src/l3/router.rs`, `inp3.rs`,
  `nrr.rs`, `dest.rs`): route withdrawal, `OtherendsRouteQual`
  normalization, dest-table eviction, NODES fragmentation, INP3/RIF,
  L3RTT, NRR record-route — none of it exists in ukza, whose NET/ROM
  is not even wired to a router thread yet.  Port the logic and its
  ~1k lines of tests; redesign the backing structs (`Neighbor` is a
  30-field grab-bag) during the port.
* **AXIP** (`drivers/src/axip/`): the one transport ukza does not
  own; native-async, 30 routing tests.
* **Protocol lore**: [connected-loop-rewrite.md](/docs/packetd/design/protocol-lore.md)
  L2-RNR/head-of-line analysis; [netrom-protocol.md](/docs/packetd/design/protocol-lore.md);
  the WIDEn-N digipeat concept (ubpq has it, ukza does not);
  `tables.rs` active-session eviction-protection refcount idea.

## Wanted features that never landed (re-add against the new architecture)

The deleted implementations below were unwired, broken, or both; the
*intents* are preserved here so ruthless deletion does not erase the
roadmap.

* TCP spawn service (inetd-style) — `spawn_listener.rs` was never in
  the module tree; config plumbing (`SpawnServiceConfig`) is live.
* BPQ32 data import (messages/users/WP/MH) — `migrate/data` parsers
  worked but no import binary was ever written.
* WP timestamp-aware merge + broadcast — the richer algorithm sat
  dead in `mail/src/wp/logic.rs` while the live store ignores
  timestamps and stubs housekeeping/broadcast.
* LZHUF (B1) compression — never implemented anywhere; SID
  advertises `F` while FB transfers send raw bytes, so classic
  compressed-FBB interop with LinBPQ/FBB cannot work.
* Incoming FbbMailRelay as a session mode — BBS SID-detection
  transitions to an ErrorStub; the real B2F receive lives separately
  in `relay.rs`/`fbb_receive.rs` (the session-modes.md unification
  never landed).
* APRS: outbound messaging (retry/backoff machinery existed,
  unreachable), WIDEn-N digipeat (belongs in ukza), GPS-fed smart
  beaconing, weather beacons (no data source).
* WA8DED host-mode TNC emulation — parsed from config, silently ran
  TNC2 instead.
* AGW monitor stream (`m`/`k` flags) — parsed, never fed.
* Outbound ABTP relay; ABTP receive currently logs and discards
  completed transfers.
* NNTP XHDR; IMAP STATUS counts and SEARCH criteria (stubs lie to
  clients today).
* Interlock groups (`interlock-groups.md`) —
  designed, never built; a ukza-side concern now.
* Runtime config mutation from web admin — webconfig/mail_admin
  forms render "saved" while discarding input; the honest path is
  the raw KDL editor.
* UPnP lease renewal — mappings silently expire after 1h.
* ~25 sysop/node commands that print success and do nothing
  (RESTART, PORTVAL SET, ROUTES SET/LOCK/CLEAR, CQ, UNPROTO,
  ATTACH, PING, LINKS…) — delete the lying arms in the salvage
  round; re-add each only when it can be real (mostly as ukza RPCs).

## Bugs in keepers (fix during salvage, independent of the split)

* **webmail IDOR**: `handle_read`/`handle_attachment` serve any
  message to any authenticated user (`webmail/routes.rs:324-329,
  374-385`); the list-view filter is navigation-only.
* **HTTP sysop auth**: empty configured password authenticates an
  empty Basic password; non-constant-time compare
  (`http/auth.rs:106-110`).
* **ISP gateway**: no TLS/STARTTLS at all — credentials cleartext.
* **LZMA bomb**: `mail/fbb/compress.rs:24-33` checks `max_size`
  after full decompression.
* **FBB receive**: stores BID as subject (`mail/src/session.rs:535,
  550,606`), hangs forever on checksum errors (`:567-571`), drops a
  concatenated second message (`:534-536`), FS accepts everything
  (`:365-368`).
* **ABTP**: EOT set on every full-size chunk (`abtp/session.rs:257`),
  unbounded retransmit cache, `assert_eq!` state guards.
* **`session::Io` is stringly**: `TtyIo` converts through
  `from_utf8_lossy`, contradicting tty.md's byte contract; nectar's
  `RawMessage(String)` makes telnet output lossy too.
* smtp.rs dual parsers (hand-rolled branch is tests-only);
  pop3 serialize-then-reparse ceremony and pre-auth `Transaction`
  state; `format.rs` reads `Timestamp::now()` during rendering
  (mheard entries); engine `truncate()` can panic on UTF-8
  boundaries fed a B2 subject.

## Design-document disposition

Keep (13): tty, session-modes, composable-commands, bbs-mvc,
http-terminal, authentication, services-config, config-isomorphism,
maker-decomposition, forward-session, chat-link-tasks, abtp-wiring,
session-wiring (for the `transport::Adapter` seam).  One editing pass
needed: resolve the `session::Io`-vs-TTY contradiction and re-point
transport references at the gRPC boundary.

Delete with their subsystems (9): architecture (stale even now),
port-architecture, port-params-ownership, port-events,
async-driver-interface, interlock-groups, l2-l3-separation,
l3-architecture, netrom-protocol + connected-loop-rewrite (donate
their lore to ukza first).

Historical, delete freely (11): event-handler-elimination,
main-wiring, node-mvc (superseded by composable-commands),
core-decomposition, handle-decomposition, station-coupling,
station-fields, station-rename, tables-usage, mac-handle.
