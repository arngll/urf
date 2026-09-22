# Service daemons: aprsd, tncemud, and the monitor's MQTT feed in ukza

Ruled by the owner on 2026-09-22, deciding the questions
[aprs-placement](/docs/design/aprs-placement.md) and
[tnc-emu-placement](/docs/design/tnc-emu-placement.md) left open:
APRS and the TNC emulator leave usrv for daemons of their own, and
the MQTT monitoring bridge leaves usrv for ukza.

## The shape

One binary per kind of service on the ports:

| Binary | Owns | Speaks to |
|---|---|---|
| ukza | the ports, the protocols, the monitor feed, and now its MQTT publisher | modems; clients of the `Sessions` service |
| usrv | sessions and terminals | ukza; noded |
| noded | the applications: node, BBS, mail, HTTP | usrv; aprsd for its APRS pages and commands |
| ttylinkd | an operator's terminal | ukza |
| aprsd | the APRS engine: digipeating, IGate, beacons, messaging, the station database | ukza; APRS-IS; noded as its client |
| tncemud | TNC emulation: the PTYs, TNC2 command mode, later WA8DED hostmode | ukza |

aprsd and tncemud are crates in the usrv workspace beside ttylinkd,
built the same way: a `main` over the sans-IO code that already
exists, the shared config crate reading the same station file with the
section's owner changed to the new binary, and the engine reached
through the `Connector` usrv implements over the `Sessions` service.
Neither depends on the usrv daemon, only on the usrv library.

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
monitor rendering (`core/monitor.rs`, [monitor](/docs/design/monitor.md))
stays for the terminal `MONITOR` command.

## tncemud

`usrv::apps::tnc_emu` moves whole: `pty.rs`, `tnc2.rs`, `server.rs`
and the live test.  The listen half (usrv-6so.141) lands there: each
emulator attaches to the engine listening at its MYCALL and answers
`*** CONNECTED to <call>` on the PTY.  The PTY loop treats EIO from
the master as "no program at the TNC" and waits, rather than ending.
`tnc_emu_port` keeps its keys with its owner set to tncemud; `nix`
leaves the usrv daemon.

## aprsd

`usrv::aprs` (the engine), `core::services::aprs` (the task) and
`apps::aprs_is` (the IGate client) move to aprsd.  The daemon serves
noded a gRPC `Aprs` service shaped like `AprsHandle`: `Stations`,
`Station`, `MessagesPending`, `SendMessage`, and a `Heard` stream; the
HTTP APRS pages and the `APRS`/`APRSSEND` node commands become its
clients through a client shaped like the handle, so they change only
in what they hold.  `services.aprs` keeps its keys with its owner set
to aprsd, and the integrations still to wire (weather, GPS, objects,
aliases: usrv-6so.102.2 to .5) are configured there, once.  The
digipeating question (usrv-6so.98: a repeated hop cannot be said over
the `Sessions` proto) moves with the engine and is not answered by the
move.

## Order

1. MQTT to ukza: smallest, and it deletes code from usrv.
2. tncemud: small, and the unfinished listen half is finished there.
3. aprsd: the proto, the daemon, the client, then the deletion from
   usrv and noded.

Each step ends with the old code deleted in the same change that
lands the new home, and the live suites (`tools/interop.sh` in both
repositories) passing.
