# Crate layering

## Problem

`sessiond` is meant to be the session daemon, a program.  It is also
the library that `ubbnode` (noded) and `ttylinkd` link: noded uses
nearly all of it, and the daemon itself uses about a sixth.  The
library's `apps/` module was the boundary of the session-daemon
split ("code that runs in noded"), not a layer, and it shows:

- Infrastructure that every program needs lives under `apps/`: the
  TTY, the TCP accept loop, TLS, authentication.
- The daemon runs code from `apps/` (`apps::auth`,
  `apps::terminals`), so `apps/` is the daemon's too.
- Lower layers import upward into it: `mail` uses `apps::bbs`,
  `chat` uses `apps::command`, `core::services::forward` uses
  `apps::forward`.
- `types` reaches up into `config`, `store`, `identity` and `mail`.
- The station configuration re-exports a type from `aprsd`, an
  application.

## Layers

From the bottom:

1. **`urf`** — the core library every urf program shares.  It
   knows nothing of any one program.  Modules:

   | Module | What it is | From |
   |---|---|---|
   | `urf::types` | Domain types: station identity, ports, NET/ROM, ROSE, ARNGLL and e-mail addresses, BBS message words, hierarchical addresses, positions, clocks | `sessiond::types` (less `keys`, `mheard`, `user`, `wp`, `fwd_history`), `mail::ha`, `aprsd::types::Position` |
   | `urf::config` | The station configuration and its KDL parser | `sessiond::config`, `sessiond::types::config` |
   | `urf::circuit` | A circuit as a program holds it: the in-memory pair, `Sender`, `Received` | `sessiond::protocol::transport` |
   | `urf::transport` | The session interface's terms: `Address`, `Protocol`, `Endpoint`, `Connector` | `sessiond::core::transport` |
   | `urf::session`, `urf::sessions` | Routing a circuit to a session, and the table of live sessions | `sessiond::core::{session, sessions}` |
   | `urf::engine` | The gRPC attachment to a packet engine, and its backoff | `sessiond::core::{engine, backoff, events}` |
   | `urf::monitor` | Decoding and keeping monitored frames | `sessiond::core::monitor`, less the MHEARD updater |
   | `urf::tty` | The terminal line discipline | `sessiond::apps::tty` |
   | `urf::identity`, `urf::auth` | Who a caller is, and logging them in | `sessiond::identity`, `sessiond::apps::auth` |
   | `urf::store` | The SQLite actor that every store runs on | `sessiond::store::{actor, error, schema}`, `db_path` |
   | `urf::serve`, `urf::tls` | The TCP accept loop and TLS for every server | `sessiond::apps::{serve, tls}` |
   | `urf::telemetry`, `urf::shutdown` | Tracing/OTLP setup and signal handling | `sessiond::{telemetry, shutdown}` |
   | `urf::test_util` | Fixtures for tests in any crate (feature `test-util`) | `sessiond::test_util` |

2. **Programs**, each depending on `urf` and never on another
   program:
   - **`sessiond`** — the session daemon, a binary: it terminates
     telnet and SSH and offers their circuits on the session
     interface (`terminals`, `telnet`).
   - **`ubbnode`** (package `noded`) — the node, BBS, mail and chat
     application and every server in front of its stores.  A library
     (`noded`) for its integration tests, and the binary.  Its
     modules are siblings, with no `apps/` umbrella: `session` (the
     session modes), `router`, `command`, `node`, `bbs`, `mail`,
     `chat`, `convers`, `forward`, `store`, `http`, the protocol
     servers, and `services`.
   - **`ttylinkd`**, **`aprsd`**, **`kissemud`** — unchanged in
     shape; `ttylinkd` and `aprsd` take what they shared with
     sessiond from `urf`.

Within `urf` and within each program, a module depends only on
modules at or below its own level.  No module imports a program.

## What this does not do

- **Unify `urf::types` with `packetd/protocol`'s station types.**
  That needs decisions about case folding and the NET/ROM alias
  alphabet, and it changes packetd; it comes after this.  When it
  does, `urf`'s heavier modules go behind features so that the
  sans-IO protocol crate can take `urf::types` alone.
- **Split the station configuration by program.**  One KDL schema
  configures every daemon today (`config::schema::Owner` says whose
  each node is), so it stays one module in `urf`, carrying the mail
  and BBS settings it already holds.
- **Change behavior.**  Every step moves code and rewrites paths;
  the tests that pass before a step pass after it.

## Steps

Each step is one change that builds and passes the workspace's tests
and the live interop tests.

1. **Write this document.**
2. **Make `urf` and move the shared layer into it.**  `sessiond`
   keeps working by re-exporting each moved module at its old path,
   so nothing else changes yet.  Items the other crates use become
   `pub`; nothing else's visibility widens.  `aprsd::types::Position`
   moves to `urf::types`, and `aprsd` re-exports it.
3. **Move noded's code into `ubbnode`.**  Everything of sessiond's
   that only noded runs moves to the `noded` library: the
   applications, the servers, mail, chat, CONVERS, the remaining
   stores, the services and the MHEARD updater.  `ubbnode` and
   `ttylinkd` stop depending on `sessiond`.
4. **Make `sessiond` a program.**  It loses its library: what remains
   is the daemon's `main`, `terminals` and `telnet`.  The re-exports
   from step 2 go.
5. **Flatten noded.**  `apps/` dissolves into sibling modules, and the
   upward imports (`mail`→`bbs`, `chat`→`command`,
   `services::forward`→`forward`) are resolved by moving what they
   import to the level that both sides use.
6. **Update the documents** that describe the old layout (README,
   `session-daemon.md`, module doc comments).
