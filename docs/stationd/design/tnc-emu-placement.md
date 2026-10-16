# The TNC emulator: in the session daemon, or a daemon of its own

Asked by the owner on 2026-09-21, alongside
[aprs-placement](/docs/stationd/design/aprs-placement.md).  This revisits the
ruling of 2026-09-16 (usrv-6ta, scope.md) that TNC emulation stays in
the session daemon, at the owner's request.  It is an analysis and a
recommendation, not a decision.

## What the emulator is today

`usrv::apps::tnc_emu` is about 930 lines: a PTY opener (`pty.rs`,
nix), a sans-IO TNC2 command-mode state machine (`tnc2.rs`: MYCALL,
CONNECT, DISCONNECT, CONVERS, TRANS, STREAMSW, MONITOR, and so on) and
a server (`server.rs`) that owns the PTY, feeds bytes to the state
machine and dispatches its actions.  The usrv daemon spawns one per
`tnc_emu_port` block from its config, handing it the engine's
address; each emulator attaches to the engine on its own, listening
at its MYCALL and dialing from it, and attaches again when MYCALL
changes.

What it needs from the outside is exactly what a terminal needs: to
place a call (`connector.connect(Endpoint)`), to send and receive on
the circuit (`Adapter`), and to disconnect.  It does not touch the
session table, the router, the terminals or anything else the session
daemon is for; it lives there because the daemon owned the connector
when the emulators were moved (session-daemon.md, phase 2).

One half is not built: a real TNC also *answers* a connect to its
MYCALL, and the emulator never listens.  `C <call>` works; nobody can
call the TNC.  That half needs `Listen` and `Accept`, which the engine
offers over gRPC and the session daemon uses for its own listeners.

## Keeping it in the session daemon

For:

* Nothing to build; the connector is in hand.
* One daemon on a station that presents a PTY to legacy software.
* The 2026-09-16 ruling placed it here deliberately: it is not a
  session the node routes, and not an application, so the daemon was
  the least wrong home.

Against:

* It is a session *endpoint*, not part of the session *router*.  The
  daemon's job is to turn ukza circuits into terminals and terminals
  into circuits for noded; the emulator is a third kind of terminal
  that reaches no application, and it is the only thing in the daemon
  that opens device files and needs `nix`.
* The missing listen half would be built with the daemon's listener
  machinery for want of anywhere else, entangling MYCALL with the
  daemon's own listeners and the router's destination table, which
  should know nothing about a PTY.
* Every emulator restart is a daemon restart, and the daemon's
  restart drops every terminal session on the station.
* If APRS becomes a daemon, the session daemon is left as the router
  plus one odd resident.

## A daemon of its own

For:

* It speaks ukza directly.  `Connect`, `Listen` and `Accept` on the
  `Sessions` service are the whole interface a TNC needs; the daemon
  is a gRPC client of the engine like usrv is, with no dependency on
  usrv at all.  The existing `Connector` implementation over gRPC is
  reusable as is.
* The listen half lands in the right place: the emulator daemon
  listens on ukza for MYCALL and answers `*** CONNECTED to` on the
  PTY, as a TNC does, without touching the router.
* WA8DED hostmode (usrv-6so.137) is a second front end on the same
  daemon, beside TNC2, rather than a second mode in the session
  daemon.
* One binary per kind of service on the ports: ukza is the engine,
  usrv routes sessions, noded runs applications, aprsd gates and
  digipeats, tncemud presents TNCs.  The config schema already names
  who reads each key (usrv-6so.92), so `tnc_emu_port` moves by
  changing one owner.
* `nix` and the PTY leave the session daemon.

Against:

* A fifth binary, with its main, its config loading, its docs and
  its packaging.  It is small (the server is 400 lines; main would be
  the size of usrv's).
* An operator who wants a PTY on a node runs one more process.
* It is a reversal of a ruling four days old; the reason for the
  ruling (the connector lived in the daemon) no longer holds once any
  daemon can hold a connector.

## Recommendation

If aprsd is made, make tncemud too, and by the same pattern: a binary
over the existing sans-IO code, speaking the engine's `Sessions`
service through the `Connector` usrv already implements, owning its
PTYs, reading `tnc_emu_port` from the shared config with its owner set
to it.  Build the listen half there, not in usrv.  If APRS stays in
noded, the emulator can stay in usrv without harm; the split is worth
making as a pattern, not for the emulator alone.  The owner decides.

## Decision

On 2026-09-22 the owner ruled for the daemon; the plan is
[service-daemons](/docs/stationd/design/service-daemons.md).
