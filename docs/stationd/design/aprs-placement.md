# APRS: in noded, or a daemon of its own

usrv-6so.102, asked by the owner on 2026-09-21.  This is an analysis
of the trade-offs, not a decision; the owner decides.

**Status (2026-10-16).**  A record: the owner decided on 2026-09-22
([service-daemons](service-daemons.md)), and APRS is aprsd's.  The
programs it names have changed since: usrv is stationd, noded is
ubbnode, spawned by stationd for each session
([session-manager.md](session-manager.md)), and ttylinkd is deleted.

## What APRS is today

The APRS implementation is three layers:

| Layer | Where | Size | Talks to |
|---|---|---|---|
| The engine: parsing, the station database, digipeating, dupe suppression, messaging with retries, beacons, IS gating, geo | `usrv::aprs` | about 4,500 lines, sans-IO, one `tick(now)` a second | nothing; it answers `Action`s |
| The task: owns the engine, runs the tick, dispatches actions | `usrv::core::services::aprs` | 330 lines | the engine's `Connector` (`send_ui`, `ports`), the datagram broadcast (UI frames heard on every port), the APRS-IS channel |
| The surfaces: APRS-IS client, HTTP station pages and map, node commands `APRS` and `APRSSEND` | `usrv::apps::aprs_is`, `apps::http::aprs_pages` and routes, `apps::node::service_commands` | about 900 lines | `AprsHandle`, a typed handle over the task's channel |

`noded` spawns the task from `services.aprs` in the station's config
and hands it the connector and a datagram subscription.  The RF frames
it hears and sends already cross the gRPC seam to ukza: `RecvMsg`,
`SendMsg`, `Monitor` and `Ports` on the `Sessions` service are what
the connector speaks.  Nothing APRS does needs a session.

The halves still to wire (usrv-6so.102.2 to .5) all add integrations
with things outside the process: a weather server over gRPC (the
owner's ruling: no server, no weather), a GPS feed, configured objects,
and digipeater aliases.  APRS is becoming a hub of external inputs,
which is the shape of a daemon.

## Keeping it in noded

For:

* Nothing to build.  The task, the handle and the surfaces exist and
  are tested in-process; the engine tests never leave the crate.
* One config file, one process, one log for an operator who runs a
  node with an IGate.
* The HTTP map and the node commands read the station database
  through a handle, not a network round trip.

Against:

* An IGate or digipeater that runs no BBS still runs noded: the mail
  engine, the stores, every internet server's code, to get APRS.  A
  fill-in digipeater on a small board is usrv, ukza and noded where
  usrv, ukza and an APRS daemon would do.
* APRS traffic and the one-second tick share noded's runtime with
  forwarding sessions and the internet servers; a restart of noded
  for a mail reason drops the IGate, and a stuck APRS-IS socket is
  noded's problem.
* The design already splits by kind of work: the session daemon owns
  sessions and terminals, ttylinkd owns its terminal, noded owns the
  applications.  APRS is neither a session nor an application a
  caller reaches; it is a protocol service on the ports, like the
  digipeating ukza itself does not do.  The owner's earlier decision
  (docs/design/extraction.md) kept the full engine in the tree; it did
  not decide where it runs.

## A daemon of its own

For:

* The boundary exists.  The engine is sans-IO and the task already
  reaches the world through the connector and a channel; `AprsHandle`
  has four methods (`stations`, `station`, `messages_pending`,
  `send_message`) and one inbound feed (`send_is_line`).  A gRPC
  service with those calls and a `Heard` stream, and a client shaped
  like the handle, leaves the HTTP pages and the node commands as
  they are.
* The new integrations land once, in the daemon's config: the weather
  server, the GPS feed, objects, aliases.  Today they would be parsed
  in the shared config crate and refused by every binary but noded,
  as `tnc_emu_port` and `sessions` are refused there now.
* An APRS-only station is usrv, ukza and aprsd.  A node with no APRS
  runs no APRS code.
* Failure isolation: the IGate stays up across a noded restart and
  the reverse.

Against:

* A fourth binary: its main, its config loading (it would take the
  same station file and accept `services.aprs` alone, as usrv accepts
  its own sections), its docs, its place in the workspace and in
  packaging.
* A proto and its clients: the `Sessions` proto is a model, but it is
  still a proto, a tonic client in noded, and error handling for a
  daemon that is not there (`AprsError::Gone` already says that).
* Integration tests: the engine and task tests stay in-process, but
  proving the node commands and the HTTP pages against a live daemon
  is an interop test, like `interop.sh` for ukza, not a unit test.
* Two processes must agree on the station: the APRS id is its own
  SSID already, but `station.position` is read by both, from the same
  file, so this is a matter of reading the same file.

## Order

If the daemon is wanted, extract before wiring usrv-6so.102.2 to .5:
the weather server address, the GPS feed and the object blocks belong
in the daemon's config, and wiring them into noded first means moving
them twice.  The engine and task code moves unchanged either way; only
the config glue and the surfaces' client differ.

If APRS stays in noded, the remaining halves are wired as planned and
nothing here is lost: the engine stays sans-IO, and the handle stays
the seam a daemon would later be cut along.

## Recommendation

Extract it.  The seam is already cut in the code, the work is plumbing
of a kind this workspace has done twice, and every reason APRS was
hard to place in noded (usrv-6so.98 on digipeating, the refused
sections, the integrations queueing up) is a reason it is not an
application.  The owner decides; this document records the case.

## Decision

On 2026-09-22 the owner ruled for the daemon; the plan is
[service-daemons](/docs/stationd/design/service-daemons.md).
