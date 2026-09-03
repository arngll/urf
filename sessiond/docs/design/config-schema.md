# Configuration Schema

DRAFT for owner review.  Governed by
[config-isomorphism](config-isomorphism.md) ("the config file *is*
the type, serialized") and [session-daemon](session-daemon.md)
(two config files since phase 2).

## Problem

There is no schema.  The parser reads the keys it knows and ignores
everything else: a config with `node_idd` (typo'd key) and
`telemetryy` (typo'd section) boots without a word — demonstrated
against the current binaries.  There is also no reference an
operator can write a config against; the only complete enumeration
of sections and keys is the parser source.  Both gaps got worse
with the usrv.kdl/noded.kdl split: the foreign-section rejection
catches known sections in the wrong file, but a misspelled or
misplaced unknown key vanishes silently in either.

## Design

**1. Strict parsing — the parser is the schema.**

Every key lookup already funnels through seven helper functions
(`kdl_str`, `kdl_bool`, `kdl_u16`, `kdl_u64`, `kdl_children`,
`kdl_string_list`, `kdl_collect_singular`; 85 call sites).  A
reading wrapper around `KdlDocument` records each key the parser
asks for; when a section finishes parsing, any child node the
parser never asked for is an error:

```
config error: unknown key "node_idd" in section "identity"
              (did you mean "node_id"?)
```

The same applies at the top level for unknown sections.  This makes
the parser total over the file with no hand-maintained key lists —
whatever the parser can read is, by construction, exactly what the
file may contain.  Legacy spellings the parser still reads (e.g.
`application` blocks) remain accepted automatically; anything else
is an error, not a warning, consistent with the phase-2
foreign-section rejection.  The nearest-match suggestion comes from
the recorded known-key set for that section.

**2. A reference document: `docs/config.md`.**

One page, kept in the repository: every section and key, with type,
default, which binary consumes it (usrv, noded, or both), and the
presence-means-enabled rule stated once.  Hand-written prose,
drift-guarded by tests:

* the reference contains one complete example config per binary;
  a test parses each strictly — every documented key must be
  accepted;
* the reading wrapper can report the full known-key inventory from
  a maximal parse; a test diffs that inventory against the keys
  named in the reference — every accepted key must be documented.

DECISION (owner): hand-written-with-drift-tests as above, or
generated?  Generation would require restructuring the parser
macros to carry descriptions; the drift tests give the same
no-rot guarantee for much less machinery, so hand-written is the
recommendation.

**3. `--check` on both binaries.**

`usrv --check usrv.kdl` / `noded --check noded.kdl` parses the
file, applies strict parsing and the binary's foreign-section
rejection, prints what would run (or the errors), and exits without
booting.  For migration after the split and for CI.

## What this does not do

No machine-readable schema artifact (KDL Schema document, JSON
Schema).  Rust tooling to validate against one does not exist, so
it would be a second, unverified statement of the same facts the
strict parser already enforces.  If an ecosystem validator appears,
the reference document is the source to transcribe.

## Order

1. Strict parsing (the safety property; smallest diff surface:
   helper signatures plus the wrapper).
2. `--check` (thin once strict parsing exists).
3. `docs/config.md` with its drift tests.

Dead config the strict parser will expose — sections and keys that
parse into fields nothing reads (wl2k, logging, node_enabled,
buffers, `upnp.mappings`, `relay.appl`, `tnc_emu.appl_mask`, and
the unread identity aliases) — gets its own audit task: each is
either wired up, or deleted from the type and the parser so strict
parsing rejects it honestly.
