# Scope: what stationd and packetd are

This document says what the system is for, and it is the measure for
roadmap decisions.  When a feature is weighed, the question is "does the
Linux AX.25 stack and its daemon suite do this," not "does LinBPQ do
this."

## Target model

The system functionally replaces the Linux kernel's AX.25, NET/ROM and
ROSE stack and its daemon suite (ax25d, ax25ipd, netromd, mheardd), and
is implemented entirely in userspace.  Full LinBPQ feature parity is
explicitly not a goal.

| Layer | Component | Role |
|---|---|---|
| Device | timberwolf | Softmodem; a gRPC frame source and sink.  It is the device model: there are no legacy hardware TNCs. |
| Device | `ipmodemd` | An IP modem.  It has the same shape as timberwolf, a gRPC frame source and sink, and carries frames over UDP and TCP.  packetd attaches to any frame transport, RF and IP alike. |
| Protocol | packetd | Solely the protocols: AX.25, NET/ROM, ROSE, ARNGLL, INP3.  Its state is restricted to the protocol state machines. |
| Session | stationd (the station daemon) | Handles logical sessions for both RF and Internet protocols.  It accepts incoming RF sessions from packetd, routes each caller by destination, and hands the call to a program.  It has the station's Internet listeners, and starts a program for each connection.  It starts the station's services, and also hosts what is long-running: the forwarding partners' timers, beacons, and the slots of TTY-Link. |
| Session | `telnet`, `ssh` | Each serves one Internet connection: it logs the caller in and spawns a program for the session.  `ssh` also starts `sftp` for a client that asks for files. |
| Session | webd | The station's HTTP/HTTPS server: the web pages, webmail and the web terminal, for which it spawns a program as `telnet` and `ssh` do.  stationd starts it and passes it each connection. |
| Application | ubbnode | The node/BBS program, one process for each session, spawned like any other program.  It answers a call over the air itself, or holds the session on standard input and output, and reaches the station's services through the station socket. |
| Application | `rfmsgsfwd` | Calls one forwarding partner and exchanges messages with it.  `messagesd` starts one for each call to a partner. |
| Application | `term` | Answers a call over the air for a program that has no packetd client, and runs that program on a PTY or a socket.  stationd starts one for each such call. |

[session-manager.md](session-manager.md) describes the session and
application layers.

## The session interface

packetd and stationd speak gRPC.  packetd pushes connection-created
events (endpoints and so on) to stationd, so the session registry is fed
by events rather than polled.  Outbound connects go from stationd to
packetd.  The particulars of a session travel in-band, ordered with the
data, which avoids the buffering and ordering hazards of an out-of-band
control channel.

Connected-mode AX.25 links (numbered I-frames) and NET/ROM circuits are
peer sessions with the same primitives.  The semantics of mixed-mode
sessions are requirements: what happens when a user sends a text frame
to an existing NET/ROM session, L2-RNR and head-of-line behavior, and
the queue-free drain model.

State is split deliberately: protocol state is in packetd, and session
semantics are in stationd.

The spawn model is ax25d's.  stationd routes an incoming session by
destination callsign to a registered service and invokes the program
with plain fork/exec.  Children inherit their descriptors, so
stationd passes none to them over a socket.  `SpawnServiceConfig`
configures such a service.

## Must-haves

* **ARNGLL.**  packetd is essentially the reference implementation.
  This includes the HAM-64 callsign range (12 chars, `/`, `-`).
* NET/ROM L3 semantics and INP3: route withdrawal, quality
  normalization, dest eviction, NODES fragmentation, L3RTT, NRR.
* ROSE, because the stack being replaced has it.  It is implemented in
  packetd.
* AXUDP, which replaces ax25ipd, as a frame-transport daemon of its own
  (table above).
* The equivalent of ax25d: destination routing and program invocation in
  stationd, as above.
* TNC emulation over a PTY: presenting a TNC2 or WA8DED interface on a
  pseudo-terminal so that legacy client software can use the station.
  The Linux analogue is kissattach and mkiss on a pty, which the stack
  being replaced has.  It is not hardware TNC support, which stays out
  of scope.  kissemud, a daemon of its own, does this.

## Out of scope

* VARA/ARDOP/Pactor and all session-oriented modem drivers.
* Legacy hardware TNC support (serial KISS TNCs, SCC, DED, …).
  timberwolf is the device model.
* LinBPQ feature-parity auditing as a roadmap instrument.

## Don't-care

* AXIP proper (IP protocol 93): if it is already present, keep it,
  but spend nothing on it.  AXUDP is the better design and the one
  that matters.

## On-air UI

For familiarity and ham convention, the node and BBS commands follow
LinBPQ's on-air behavior.  Where the command surface diverges from
LinBPQ, in help text for example, each divergence is compared with
LinBPQ and decided per command, with a bias toward convention.

## Resolved questions

* **TTY discipline** is configured per service.  A service's program is
  attached to a Unix domain socket with stationd's built-in TTY
  discipline, to a raw Unix domain socket, or to a fresh PTY.  Over the
  air `term` provides the socket or PTY.  Details
  are in [session-manager.md](session-manager.md) 4.1.1.
* **Naming.**  The session daemon is `stationd`, and the programs that
  plug into it have their own names (the node/BBS/mail application is
  `ubbnode`; convers is convers).
