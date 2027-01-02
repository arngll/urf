# stationd and ubbnode

stationd and ubbnode are the two programs that make up a packet radio
station's node and BBS.  stationd is a daemon that accepts the
station's callers, and it runs ubbnode once for each session.  Both are
built on the `urf` library, and descend from G8BPQ's LinBPQ.  stationd
speaks to [packetd](../packetd), the daemon that implements the packet
protocols, over [packet.v1](../api/packet).  Neither program touches a
modem or a frame.

| Binary | What it is |
|--------|------------|
| `stationd` | The station daemon and session manager.  It starts the station's modem, `ipmodemd`, packetd and services, listens on packetd and for telnet and SSH callers, logs them in against the identity database, routes each caller by destination and spawns a program for the session.  It also calls the forwarding partners, and hosts the beacons, the internet mail servers and the ttylink operator port. |
| `ubbnode` | The node, run for one session.  It provides the command interface, the BBS and the answering side of its mail forwarding (FBB and ABTP), and the chat and CONVERS user interfaces.  It reaches stationd through the station socket (`station.v1`) on descriptor 3. |

`urf` holds what the two share: the configuration, the stores, mail, and
the clients of packet.v1 and station.v1.  The terminal line discipline
is `urf-term`, in [urf/term](../urf/term).  APRS and the TNC
emulator are daemons of their own, [aprsd](../aprsd) and
[kissemud](../kissemud).  The node reads aprsd's station database for
its APRS pages and commands.

Commands and paths in this file are given from the top of the workspace.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
tools/check.sh          # compile
tools/test.sh           # build and test the workspace
tools/verify-build.sh   # format, clippy, doc, test: run before every commit
tools/interop.sh        # build packetd and run the tests of interop
```

`tools/verify-build.sh` names the test binaries that have ignored tests
it did not run.  In stationd those are the simulation's seeds, which
`tools/sim.sh` runs.  Over the whole workspace they also include
timberwolf's GPU tests, which `tools/gpu.sh` runs.  The live tests are
in the package `interop`, which only `tools/interop.sh` runs.

## Configuration

`stationd` and `ubbnode` read one station configuration, which is
`station.kdl` unless the command line gives another path.
`docs/stationd/config.md` is the reference.  It describes the file key
by key, and the tests check it against the schema.
`docs/stationd/stations/` holds worked configurations.

`stationd --check` and `ubbnode --check` read a file and report every
error in it, or, if there is none, print what would run.  `packetd`,
`aprsd`, `kissemud` and `timberwolf` take `--check` as well.

## Design

The design documents say why the code is the way it is; read them
before changing what they govern.

* `docs/stationd/design/session-manager.md`: stationd as the session
  manager, ubbnode as the per-session program, and the station socket
  between them.
* `docs/urf/design/session-wiring.md` and
  `docs/packetd/design/packet-api.md`: how a circuit reaches a session,
  and how a session reaches packetd.
* `docs/ubbnode/design/session-modes.md`, `docs/urf/design/tty.md`,
  `docs/ubbnode/design/command-definitions.md` and
  `composable-commands.md`: what a session is, its terminal, and
  its command language.
* `docs/ubbnode/design/bbs-mvc.md` and
  `docs/forward/design/abtp-wiring.md`: the BBS, and the forwarding of
  its mail by ABTP.
* `docs/messagesd/design/messages.md`, `mail-routing.md`,
  `mail-filters.md`, `r-lines.md` and `forward-session.md`: the
  messages, the rules about them, and the forwarding sessions that carry
  them.
* `docs/userd/design/users.md` and `white-pages.md`: identities, roles
  and the ways to log in, and the White Pages.
* `docs/config/design/services-config.md`, `config-schema.md` and
  `config-isomorphism.md`: the configuration model.
* `docs/stationd/design/keyboard-to-keyboard.md`: ttylink.
* `docs/Archive/service-daemons.md`: why APRS and the TNC
  emulator are daemons of their own, and why MQTT monitoring is in
  packetd.
* `docs/urf/design/monitor.md`, `docs/chatd/design/convers.md`
  and `chat-link-tasks.md`: the monitor, CONVERS and chat.
* `docs/webd/design/webd.md` and `http-terminal.md`: the web server,
  which stationd starts and passes connections to, and the web terminal.
* `docs/stationd/design/scope.md` and `docs/Archive/onair-audit.md`:
  what is in scope, and how the node and BBS commands compare with
  LinBPQ's.

## License

ISC.  See `LICENSE`.
