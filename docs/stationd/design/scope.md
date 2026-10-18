# Scope — What usrv and ukza Are

DRAFT for owner review, 2026-09-02.  Records the owner's scope and
architecture rulings from the beads × salvage-audit direction review.
The programs have since been renamed: usrv is `stationd`, ukza is
`packetd` and noded is `ubbnode`.  The session and application rows
below are as [session-manager.md](session-manager.md) built them
(urf-5l8, 2026-10-16).
This document is the measure for roadmap decisions; when a feature is
weighed, the question is "does the Linux AX.25 stack and its daemon
suite do this," not "does LinBPQ do this."

## Target model

The system functionally replaces the Linux kernel AX.25/NET/ROM/ROSE
stack plus its daemon suite (ax25d, ax25ipd, netromd, mheardd),
implemented entirely in userspace.  Full LinBPQ feature parity is
explicitly not a goal.

| Layer | Component | Role |
|---|---|---|
| Device | timberwolf | Softmodem; gRPC frame source/sink.  The device model — no legacy hardware TNCs. |
| Device | AXUDP daemon (possible) | Same shape as timberwolf: a gRPC frame source/sink tunneling AX.25 over UDP.  ukza attaches to any frame transport, RF and IP alike. |
| Protocol | ukza | Solely the protocols: AX.25, NET/ROM, ROSE, ARNGLL, INP3.  State restricted to the protocol state machines. |
| Session | stationd (the station daemon) | Handles logical sessions for both RF and Internet protocols: implements telnet and SSH, takes incoming RF sessions from packetd; owns the session and its semantics — endpoints, registry, auth; routes each caller by destination and spawns a program for the session.  Hosts what is long-running: the chat and CONVERS conferences and their links, forwarding, beacons, and the station's HTTP/HTTPS (web app + terminal) and other Internet servers. |
| Application | ubbnode | The node/BBS program, spawned by stationd for each session like any other program.  It holds the session on standard input and output and reaches the station's services through the station socket. |

## The session interface

ukza and the session daemon speak gRPC.  ukza pushes
connection-created events (endpoints and so on) to the daemon, so the
session registry is event-fed rather than polled; outbound connects
flow from the daemon to ukza.  Session particulars travel in-band,
ordered with the data — an out-of-band control channel has buffering
and ordering hazards this avoids.

Both connected-mode AX.25 links (numbered I-frames) and NET/ROM
circuits present as peer sessions with the same primitives.  The
mixed-mode session semantics worked out in ubpq's connected-loop
rewrite — what happens when a user sends a text frame to an existing
NET/ROM session, L2-RNR and head-of-line behavior, the queue-free
drain model — are preserved requirements, not implementation detail
to rediscover.

State splits deliberately: protocol state lives in ukza; session
semantics live in the daemon.

The spawn model is ax25d's: the session daemon routes an incoming
session by destination callsign to a registered service and invokes
the program with plain fork/exec — children inherit their
descriptors, no fd passing between processes is needed.
`SpawnServiceConfig` finally gets its consumer here.

## Must-haves

* **ARNGLL** — ukza is essentially the reference implementation.
  HAM-64 callsign range (12 chars, `/`, `-`) rides along.
* NET/ROM L3 semantics, INP3 — ported from ubpq's protocol crate
  (route withdrawal, quality normalization, dest eviction, NODES
  fragmentation, L3RTT, NRR), redesigning the backing structs during
  the port.
* ROSE — in scope per the stack framing; the library exists in ukza.
* AXUDP — the ax25ipd replacement, likely as its own frame-transport
  daemon (table above).
* ax25d equivalence — destination routing and program invocation in
  the session daemon, as above.
* TNC emulation over a PTY (usrv-6ta, ruled 2026-09-16): presenting
  a TNC2 or WA8DED interface on a pseudo-terminal so legacy client
  software can use the station.  The Linux analogue is kissattach
  and mkiss on a pty, which the stack it replaces has; it is not
  hardware TNC support, which stays out.  It stays in scope and
  stays where it is, the session daemon.

## Out of scope

* VARA/ARDOP/Pactor and all session-oriented modem drivers
  (ubpq-8xg).  The ext-driver family in ubpq is deletable with no
  intent preserved.
* Legacy hardware TNC support (serial KISS TNCs, SCC, DED, …).
  timberwolf is the device model.
* LinBPQ feature-parity auditing as a roadmap instrument.

## Don't-care

* AXIP proper (IP protocol 93): if it is already present, keep it,
  but spend nothing on it.  AXUDP is the better design and the one
  that matters.

## On-air UI

The current node/BBS command surface is bespoke; it drifted from
LinBPQ conventions in subtle ways (help text and similar).  For
familiarity and ham convention, track back toward LinBPQ's on-air
behavior.  Method: audit the command surface, diff each divergence
against LinBPQ, and rule per command with a bias toward convention.

## Resolved questions

* **TTY discipline** (owner, 2026-09-02): per-service attachment
  configuration.  Session creation for a service is parameterized —
  a Unix domain socket with the daemon's built-in TTY discipline, a
  Unix domain socket raw, or a fresh PTY.  Details in
  [session-daemon.md](session-daemon.md).
* **Naming** (owner, 2026-09-02): the session daemon is `usrv`; the
  programs that plug into it have their own names (the node/BBS/
  mail application is `noded`; convers is convers).

## Porting caution

ubpq contains multiple implementations of several subsystems — a
residue of earlier tooling misapplying cleanup direction.  Before
porting anything from ubpq, establish which implementation is the
live one (callers, tests, wiring) rather than trusting the first
match found.
