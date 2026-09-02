# Scope — What usrv and ukza Are

DRAFT for owner review, 2026-09-02.  Records the owner's scope and
architecture rulings from the beads × salvage-audit direction review.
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
| Device | AXUDP daemon (possible) | Same shape as timberwolf: a gRPC frame source/sink tunneling AX.25 over UDP.  ukza's downward boundary generalizes to "frame transports," RF and IP alike. |
| Protocol | ukza | Solely the protocols: AX.25, NET/ROM, ROSE, ARNGLL, INP3.  State restricted to the protocol state machines. |
| Session | session daemon | Split out of usrv's session-management code.  Muxes radio sessions from ukza and IP-side entries (SSH, telnet, web terminal); owns the actual session and its semantics — endpoints, registry, auth; invokes programs for incoming sessions. |
| Application | usrv | The node/BBS/mail application, spawned by the session daemon like any other program. |

## The session interface

ukza and the session daemon speak gRPC.  ukza pushes
connection-created events (endpoints and so on) to the daemon, so the
session registry is event-fed rather than polled; outbound connects
flow from the daemon to ukza.  Session particulars travel in-band,
ordered with the data — an out-of-band control channel has buffering
and ordering hazards this avoids.

Both connected-mode AX.25 links (numbered I-frames) and NET/ROM
circuits present as peer sessions carrying the same primitives.  The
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

## Open questions (owner, undecided)

* **TTY discipline placement.**  A session that spawns a program
  must get terminal discipline from somewhere, and mode changes
  (echo, raw/cooked for binary transfer) must stay ordered with the
  data.  Live sub-options: (a) discipline in the session daemon,
  mode changes as in-band control messages; (b) a TTY crate linked
  by native applications — they negotiate raw and own their
  discipline, so mode changes stay process-local; (c) a kernel PTY
  pair for spawned programs — cooked mode from the line discipline,
  `ISIG` cleared so `^C` is a byte rather than a signal, binary mode
  toggled by the child via `tcsetattr` (kernel-serialized with the
  data flow).  (b) and (c) likely compose: PTY-with-discipline for
  foreign programs, raw-plus-crate for native ones — the sshd
  pty-req precedent.

## Porting caution

ubpq contains multiple implementations of several subsystems — a
residue of earlier tooling misapplying cleanup direction.  Before
porting anything from ubpq, establish which implementation is the
live one (callers, tests, wiring) rather than trusting the first
match found.
