# Extraction — usrv from ubpq

usrv is the standalone session server extracted from ubpq
(`~/projects/ubpq`, left untouched as the reference archive).  The
selection follows ubpq's `docs/design/salvage-audit.md` (2026-09-01)
plus owner decisions: MQTT/monitor bridge rides, full APRS engine
(RF half included) rides, chat rides with its extras.  AGW, the `ip`
crate, `rig`, and the ext-driver family stay behind in ubpq —
portable later on demand, never lost.

## Target architecture

usrv is the user-facing half of a two-process design:

```
usrv (session server)                    ukza (protocol engine)
  TTY / session modes / commands            AX.25 L2, NET/ROM, ROSE
  BBS, mail/FBB, chat, web, APRS     gRPC   digipeat, timers, windows
  stores (SQLite), auth, config    ◄─────►  modem gRPC client
```

The boundary sits at DL-primitive granularity — connect/disconnect/
PID-tagged data per session, flow-controlled, keyed by (remote,
local) — the `Indication`/`Event` shape ukza's state machine already
draws.  ukza has no upward API yet; until it does, usrv runs against
a **stub transport**: outbound connects fail with "no protocol
backend attached", protocol tables render as *absent* (typed
`Option`, never lying zeros).  Telnet, SSH, HTTP, webmail, BBS,
mail exchange over TCP, NNTP/IMAP/POP3/SMTP/FTP, finger, chat, and
APRS-IS are fully functional with no radio at all.

## Seam

`usrv-protocol::transport::Adapter` (ubpq's 71-line
`protocol/src/transport.rs`, unchanged) is the session↔transport
interface.  Phase one adds `transport::Unattached`, the stub
implementation.  The session registry (`sessions.rs`) and
`SessionPolicy` move into `usrv-core`; the L4 mux they used to live
beside stays in ubpq.  The eventual gRPC client is a second
`Adapter` implementation — nothing above the seam changes when it
lands.

## Module map

Owner decision (2026-09-01): usrv is a **single crate** — paths read
`usrv::core::sessions`, `usrv::apps::telnet` (internally
`crate::core::…`), matching the `ubpq::core` naming intent without
facade re-exports.  Former crate boundaries survive as top-level
modules; `pub(crate)` now does the visibility work the crate DAG
used to do.

| usrv module | Seeded from | Notes |
|---|---|---|
| usrv::types | ubpq types/ (trimmed) | keep station, message, user, wp, bid, fwd_history, mheard, crypto, keys::SessionKey, port::Num, netrom Quality, config (split — see below); drop ax25/arngll wire codecs, netrom frame/circuit, driver, i2c, error's parser variants |
| usrv::protocol | protocol/{transport,didadit,abtp} | plus the new `transport::Unattached` stub |
| usrv::store | store/ | minus dead bid store + no-op lifecycle API |
| usrv::mail | mail/ | minus the dead halo (mbl/adif/yapp/rms/hadr/otp/cms_auth/forward_state/profile) |
| usrv::chat | chat/ | complete, extras included (owner decision) |
| usrv::aprs | aprs/ | complete, RF half included (owner decision); RF frames arrive via the seam later |
| usrv::config | config/ (trimmed) | KDL parse for the surviving config; protocol sections stay behind |
| usrv::core | core/{sessions,monitor,events,l4_session,tasks/services/*,tasks/l4/policy} | no tasks/{ax25,l2,l3,l4,port}, no port_manager; service tasks' transport touchpoints re-cut to the seam |
| usrv::apps | apps/ (large subset) | tty, session+modes, node parsers, bbs, telnet, ssh(+sftp), http(+terminal), webmail, mail_admin, nntp, imap, pop3, smtp, ftp, finger, isp, rhp, tnc_emu, mqtt, relay, fbb_receive, auth, format, tls, util, aprs_is, radio, session_policy, commands, test_helpers |
| `main.rs` (bin target) | src/ (rewritten) | config → telemetry → stores → seam stub → services + servers; no port drivers, no protocol task spawns |
| `test_util` (cfg(test)), tools/ | verbatim | |

Left behind in ubpq (with why): agw (needs raw L2; owner deferred),
ip/rig/ext drivers (protocol-plane, ukza-side), ais/multicast/drats/
spawn_listener/codec/tnc/ded/rigctl_ws (dead or facade; wanted-
feature intents recorded in salvage-audit.md), beacons + node-map
broadcast (pure protocol TX; return with ukza), core protocol tasks
and wire-format types (ukza's domain), migrate/ (BPQ32 onboarding
tools; revisit against usrv's config later).

## Config split

`station::Config` survives minus its protocol half: keep identity,
services (telnet/ssh/http/mail/chat/spawn), mail/autofwd/filters,
security/tls, storage, logging/telemetry, isp, location, aprs, mqtt,
tnc_emu.  Dropped: ports, ax25, netrom, transport(L4), routes,
xdigis, axip peers, bridge maps, rig, agw.  Port/protocol
configuration belongs to ukza's own KDL.

## Phase plan

1. **Scaffold** — workspace, tools, docs (this file + the 13
   keep-worthy design docs from ubpq), jj colocated.  ✅
2. **Leaf crates** — types (trim), protocol (+stub), store, chat,
   aprs, mail, config (trim), test-util.  Compile + tests per crate.
3. **usrv-core** — registry/monitor/services with seam re-cut.
4. **usrv-apps** — the big subset; every ubpq-core protocol-handle
   import replaced at the seam; commands/parsers made honest
   (absent, not zero) where their data source left.
5. **usrv bin** — new main.rs; server boots with stub transport.
6. **Later phases** (tracked, not in extraction): ukza upward gRPC
   API + client Adapter; port beacons/node-map; fix the audit's
   bugs-in-keepers (webmail IDOR, auth empty-password bypass, ISP
   TLS, LZMA bomb, FBB subject/BID + stall + FS defects); honest-
   typing debts (session::Io → bytes, user.rs Callsign newtype,
   SessionRecord trim).

Every stage lands as jj commits with the workspace compiling and its
tests passing.  Renames are mechanical: `ubpq-*` → `usrv-*` crate
names, `ubpq_*` → `usrv_*` in code.

## Update: two binaries (2026-09-03)

Session-daemon phase 2 ([session-daemon](session-daemon.md))
superseded the single-binary shape: the repository is now a
workspace whose library backs two binaries — `usrv`, the session
daemon, and `noded`, the application.  The single-crate module map
above still describes the library.  "the seam" in the diagram
caption is the `Connector`/`Adapter` interface in
`usrv::core::transport` and `usrv::protocol::transport`;
`apps/session_policy` is now `apps/session_router`.
