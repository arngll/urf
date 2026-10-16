# Service daemons: uaprsd, utncemud, and the monitor's MQTT feed in ukza

Ruled by the owner on 2026-09-22, deciding the questions
[aprs-placement](/docs/stationd/design/aprs-placement.md) and
[tnc-emu-placement](/docs/stationd/design/tnc-emu-placement.md) left open:
APRS and the TNC emulator leave usrv for daemons of their own, and
the MQTT monitoring bridge leaves usrv for ukza.

**Status (2026-10-16).**  The table below is the ruling of
2026-09-22.  Since urf-5l8 ([session-manager.md](session-manager.md)),
usrv is `stationd` and holds the sessions and terminals, the HTTP and
mail servers and the station's long-running services; noded is
`ubbnode`, the program stationd spawns for each session; ttylinkd is
deleted, and an operator's terminal is stationd's ttylink operator
port.  ukza is `packetd`, uaprsd is `aprsd` and utncemud is
`kissemud`, which are as ruled here.

## The shape

One binary per kind of service on the ports:

| Binary | Owns | Speaks to |
|---|---|---|
| ukza | the ports, the protocols, the monitor feed, and now its MQTT publisher | modems; clients of the `Sessions` service |
| usrv | sessions and terminals | ukza; noded |
| noded | the applications: node, BBS, mail, HTTP | usrv; uaprsd for its APRS pages and commands |
| ttylinkd | an operator's terminal | ukza |
| uaprsd | the APRS engine: IGate, beacons, messaging, the station database | ukza; APRS-IS; noded as its client |
| utncemud | TNC emulation: the PTYs, TNC2 command mode, later WA8DED hostmode | ukza |

uaprsd and utncemud are projects of their own beside usrv, ukza and
usession (`/home/cross/projects/utncemud`, `/home/cross/projects/uaprsd`),
ruled so on 2026-09-22 after a first cut as crates in the usrv
workspace: they do not use services the way noded does, and they
need nothing of usrv.  Each speaks the `usession` protocol directly,
as ukza's `call` tool does: a TNC needs `Connect`, `Listen` and
`Accept` and nothing else; the `Attached` adapter is usrv's way of
fitting the proto to its own session table and broadcasts, which
neither daemon has.  They depend on the `usession` proto crate and on
ukza's pure `protocol` crate for callsigns, and carry their own KDL
config.

## MQTT in ukza

The bridge publishes what the station hears and sends.  That feed is
ukza's: the switch's monitor is what the `Monitor` RPC serves, and the
bridge in usrv subscribed to usrv's copy of it and decoded frames a
second time.  In ukza the publisher subscribes to the switch's monitor
in-process and publishes one JSON document per frame, decoded by the
protocol crate: the port, the direction, source, destination, the
path with each hop's repeated mark, the protocol, what the control
field says, the PID, the length, the text, and the time.  The status
beacon (callsign, uptime, version) goes with it.  Its configuration is
a `mqtt` stanza in ukza's file; usrv's `services.mqtt` goes.  usrv's
monitor rendering (`core/monitor.rs`, [monitor](/docs/stationd/design/monitor.md))
stays for the terminal `MONITOR` command.

## utncemud

Done 2026-09-22.  `usrv::apps::tnc_emu` moved whole: `pty.rs`,
`tnc2.rs`, `server.rs` and the live test.  The listen half
(usrv-6so.141) landed there: each emulator listens at its MYCALL
through `Listen`/`Accept` and answers `*** CONNECTED to <call>` on
the PTY.  Two things the move found: the PTY loop treats EIO from the
master as "no program at the TNC" and waits rather than ending, and
the emulator sets its PTY raw when it opens it, since a slave opened
in cooked mode echoes every prompt the TNC writes back to it as if
typed, and that garbage was what the TNC read as the program's
command line.  `tnc_emu_port` is utncemud's config, gone from
usrv's; `nix` left usrv.

## uaprsd

Done 2026-09-22 as its own project.  `usrv::aprs` (the engine), `core::services::aprs` (the task) and
`apps::aprs_is` (the IGate client) move to uaprsd.  The daemon serves
noded a gRPC `Aprs` service shaped like `AprsHandle`: `Stations`,
`Station`, `MessagesPending`, `SendMessage`, and a `Heard` stream; the
HTTP APRS pages and the `APRS`/`APRSSEND` node commands become its
clients through a client shaped like the handle, so they change only
in what they hold.  `services.aprs` keeps its keys with its owner set
to uaprsd, and the integrations still to wire (weather, GPS, objects,
aliases: usrv-6so.102.2 to .5) are configured there, once, in uaprsd's own file.  The
digipeating question (usrv-6so.98: a repeated hop cannot be said over
the `Sessions` proto) moves with the engine and is not answered by the
move.

## Order

1. MQTT to ukza: smallest, and it deletes code from usrv.
2. utncemud: small, and the unfinished listen half is finished there.
3. uaprsd: the proto, the daemon, the client, then the deletion from
   usrv and noded.

Each step ends with the old code deleted in the same change that
lands the new home, and the live suites (`tools/interop.sh` in both
repositories) passing.
