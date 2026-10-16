# stationd and ubbnode

A packet radio station: a daemon and the program it runs for each
session, over the `urf` library, descended from `ubpq-rs` and from
G8BPQ's LinBPQ.  stationd speaks to [packetd](../packetd), the
protocol engine, over [packet.v1](../proto/packet); neither program
touches a modem or a frame.

| Binary | What it is |
|--------|------------|
| `stationd` | The station daemon and session manager: it listens on packetd and for telnet and SSH callers, logs them in against the identity database, routes each caller by destination and spawns a program for the session.  It hosts the bus and the chat and CONVERS links, the forwarding schedule, beacons, the web pages, the internet mail servers and the ttylink operator port. |
| `ubbnode` | The node, run for one session: the command interface, the BBS and the answering side of its mail forwarding (FBB and ABTP), and the chat and CONVERS user interfaces.  It reaches stationd through the station socket (`station.v1`) on descriptor 3. |

`urf` holds what they share: the configuration, the stores, mail,
the TTY, and the clients of packet.v1 and station.v1.  APRS and the
TNC emulator are daemons of their own, [aprsd](../aprsd) and
[kissemud](../kissemud); the node reads aprsd's station database
for its APRS pages and commands.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
tools/check.sh          # compile
tools/test.sh           # build and test the workspace
tools/verify-build.sh   # format, clippy, doc, test: run before every commit
tools/interop.sh        # build packetd and run the live tests against it
```

`tools/verify-build.sh` names the test binaries it did not run; those
are the live ones, and only `tools/interop.sh` runs them.

## Configuration

`stationd` reads `stationd.kdl` and `ubbnode` reads `ubbnode.kdl`, or the path
given on the command line; both use one schema, and each binary
refuses the sections it does not run.  `docs/stationd/config.md` is the reference, key by key, and is held
to the schema by the tests; `docs/stationd/stations/` holds worked
configurations.  `stationd --check` and `ubbnode --check` read a file,
report every error, and otherwise print what would run; `packetd`, `aprsd`, `kissemud` and `timberwolf` take `--check` as well.

## Design

The design documents say why the code is the way it is; read them
before changing what they govern.

* `docs/stationd/design/session-manager.md`: stationd as the session
  manager, ubbnode as the per-session program, and the station socket
  between them; `session-daemon.md` is the record of what came before.
* `docs/stationd/design/session-wiring.md` and
  `docs/packetd/design/packet-api.md`: how a circuit reaches a session,
  and how a session reaches packetd.
* `docs/ubbnode/design/session-modes.md`, `docs/stationd/design/tty.md`,
  `docs/ubbnode/design/command-definitions.md` and
  `composable-commands.md`: what a session is, its terminal, and
  its command language.
* `docs/ubbnode/design/bbs-mvc.md`, `mail-routing.md`, `mail-filters.md`,
  `forward-session.md`, `abtp-wiring.md` and `white-pages.md`: the
  BBS and its mail.
* `docs/stationd/design/authentication.md`: identities, roles and the ways in.
* `docs/stationd/design/services-config.md`, `config-schema.md` and
  `config-isomorphism.md`: the configuration model.
* `docs/stationd/design/keyboard-to-keyboard.md`: ttylink.
* `docs/stationd/design/service-daemons.md`: why APRS and the TNC emulator
  live beside this repository, and MQTT monitoring in packetd.
* `docs/stationd/design/monitor.md`, `docs/ubbnode/design/convers.md`,
  `chat-link-tasks.md`, `http-terminal.md`: the monitor, convers, chat
  and the web terminal.
* `docs/stationd/design/scope.md`, `extraction.md`, `salvage-audit.md`,
  `onair-audit.md`: what is in scope, and where the code came from.

## License

MIT.  See `LICENSE`.
