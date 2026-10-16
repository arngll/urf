# Quality sweeps

The pre-public quality pass (epic `usrv-6so`) reviews the code in
sweeps.  A sweep reads the workspace in partitions, each against the
same matrix of lenses, and files every verified finding as a child
bead of the sweep; each bead lands as one commit.

## Partitions

As the tree was for `usrv-6so` (2026-09); the paths are that tree's.

1. Application core: `src/apps/session/`, `node/`, `bbs/`, the TTY,
   commands and formatting, auth, terminals, the session router.
2. Application protocols: HTTP, webmail, webconfig, mail admin, SMTP,
   POP3, IMAP, NNTP, FTP/SFTP, finger, RHP, the ISP gateway,
   forwarding, relay, UPnP, radio, chat, CONVERS.
3. Mail, store, types, identity: `src/mail/`, `src/store/`,
   `src/types/`, `src/identity/`.
4. Core, config, protocol, binaries: `src/core/`, `src/config/`,
   `src/protocol/`, `noded/`, `ttylinkd/`, `tools/`, and the docs
   where they describe code.

## Lenses

| Lens | What it finds |
| --- | --- |
| Words as primitives | A domain word held as `String`, `&str` or a bare integer where a type exists (`station::Id`, `Callsign`, `message::{Recipient, Sender, At, Bid}`, `port::Num`, `Timestamp`, `Duration`). |
| Types that lie | An `Option` or `Result` every caller unwraps or defaults; two bools that are one enum; an empty string meaning absent; a `_ =>` arm that cannot happen. |
| Written twice | The same helper, parse or format in two or more modules. |
| A crate does it | Hand-rolled code a dependency already provides (strum, num_enum, bitflags, jiff, winnow, thiserror, serde attributes, mail-parser, smtp-proto). |
| Visibility | `pub` that nothing outside the crate uses. |
| Clocks and randomness | `Timestamp::now`, `Instant::now` or `rand::rng` read inside logic a test would want to control. |
| Docs that are not true | A `//!` or `///` that no longer describes the code under it, or sits on the wrong item. |
| Inexact tests | `contains`, `starts_with`, `len()` or `is_empty()` where the exact value is fixed. |
| Coverage | Files and functions no test reaches, read from `tools/coverage.sh`: each is a missing test or dead code, and the finding says which. |
| Gate gaps | Code a [quality gate](/CLAUDE.md#quality-checks) should hold and does not: a codec with no round-trip property, shared state with no loom test, arithmetic with no Kani harness, a parser with no fuzz target, a protocol exchange with no TLA+ spec. |

Excluded from every sweep: `.lock().unwrap()` and lock poisoning,
requests to write new comment text, and style that changes nothing.

## Coverage

`tools/coverage.sh` runs the tests under `cargo llvm-cov` and prints
totals and per-file line, function and region coverage, least covered
first.  It passes its arguments to nextest as `test.sh` does, so
`--run-ignored all` includes the live tests that stand up ukza.
Until the coverage gate lands (usrv-6so.189.2) coverage never blocks a
build; a sweep reads the least covered files and asks, for each,
whether the code is untested or unused.
