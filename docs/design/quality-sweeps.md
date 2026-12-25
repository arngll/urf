# Quality sweeps

A quality sweep reviews the whole workspace.  The code is divided into
partitions, each read against the same list of lenses.  Every verified
finding is filed as a child bead of the sweep, and is fixed in one
commit.

## Partitions

The partitions are by subject.  Where the code of a subject is in one
place, the list names it.

1. Application core: sessions (`ubbnode/src/session/`), the node
   (`ubbnode/src/node/`), the BBS (`ubbnode/src/bbs/`), the TTY
   (`urf/term/`), commands and formatting, auth, terminals, the session
   router (`stationd/src/router.rs`).
2. Application protocols: HTTP, webmail, webconfig and mail admin
   (`webd/`), SMTP (`smtp/`), POP3 (`pop3/`), IMAP (`imap/`), NNTP
   (`nntp/`), FTP (`ftp/`), SFTP (`sftp/`), finger (`finger/`), the ISP
   gateway (`isp/`), forwarding, relay (`relay/`), chat and CONVERS
   (`chatd/`).
3. Mail, stores, types, identity (`userd/src/identity/`).
4. The station's configuration (`urf/src/config/`), TTY-Link
   (`stationd/src/ttylink/`), `tools/`, and the docs where they describe
   code.

These four do not cover the whole workspace.  packetd, timberwolf,
lsockemud, librax25, aprsd, kissemud and ipgated, for example, are in
none of them.

## Lenses

| Lens | What it finds |
| --- | --- |
| Words as primitives | A domain value held as a `String`, `&str` or bare integer where a type exists (`station::Id`, `Callsign`, `message::{Recipient, Sender, At, Bid}`, `port::Num`, `Timestamp`, `Duration`). |
| Types that lie | An `Option` or `Result` every caller unwraps or defaults; two bools that are one enum; an empty string meaning absent; a `_ =>` arm that cannot happen. |
| Written twice | The same helper, parse or format in two or more modules. |
| A crate does it | Hand-written code that a dependency already provides (strum, num_enum, bitflags, jiff, winnow, thiserror, serde attributes, mail-parser, smtp-proto). |
| Visibility | A `pub` item that nothing outside the crate uses. |
| Clocks and randomness | `Timestamp::now`, `Instant::now` or `rand::rng` read inside logic a test would want to control. |
| Docs that are not true | A `//!` or `///` comment that no longer describes the code under it, or is attached to the wrong item. |
| Inexact tests | `contains`, `starts_with`, `len()` or `is_empty()` where the exact value is fixed. |
| Coverage | Files and functions that no test reaches, according to `tools/coverage.sh`.  Each is either missing a test or dead code, and the finding says which. |
| Check gaps | Code that a [quality check](/CLAUDE.md#quality-checks) should cover and does not: a codec with no round-trip property, shared state with no loom test, arithmetic with no Kani harness, a parser with no fuzz target, a protocol exchange with no TLA+ spec. |

Every sweep excludes `.lock().unwrap()` and lock poisoning, requests to
write new comment text, and style changes that make no difference.

## Coverage

`tools/coverage.sh` runs the tests under `cargo llvm-cov` and prints
total and per-file line, function and region coverage, with the least
covered files first.  It passes its arguments to nextest as `test.sh`
does.  The live tests are in the package `interop`, which the default
nextest profile leaves out, so a run includes them only with
`--profile interop`.
The report never blocks a build.  A sweep asks, for each of the least
covered files, whether the code is untested or unused.
