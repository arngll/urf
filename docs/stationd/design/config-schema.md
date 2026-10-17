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
with the stationd.kdl/ubbnode.kdl split: the foreign-section rejection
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

**2. A reference document: `docs/stationd/config.md`.**

One page, kept in the repository: every section and key, with type,
default, which binary consumes it (stationd, ubbnode, or both), and the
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
macros to hold descriptions; the drift tests give the same
no-rot guarantee for much less machinery, so hand-written is the
recommendation.

**3. `--check` on both binaries.**

`stationd --check station.kdl` / `ubbnode --check station.kdl` parses the
file, applies strict parsing, prints what would run (or the errors),
and exits without booting.  For migration after the split and for CI.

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
3. `docs/stationd/config.md` with its drift tests.

Dead config the strict parser will expose — sections and keys that
parse into fields nothing reads — gets its own audit task: each is
either wired up, or deleted from the type and the parser so strict
parsing rejects it honestly (done; see below).

## What shipped (2026-09-03, usrv-1ny.1)

**The schema is data.**  `src/config/schema.rs` declares every
section and, for each key, what it takes: a value, a value with an
optional block, a block, repeated blocks, dash items with values,
dash items with blocks, or free-form keys.  `schema::validate` walks
a parsed document against that declaration at the
`parse_kdl_station_config` boundary, before the parser builds
anything.

This replaces the mechanism proposed above.  Recording keys as a
side effect of *lookup* makes the accepted key set depend on the
parser's control flow: a lookup skipped by an early return, a `?`, an
`&&` guard, or a fallback leaves a valid key undeclared, and the
audit then rejects a correct config.  Two review rounds found
nineteen and then five such defects — `ssh.host_key` behind its
binding guard, `tcp` behind the legacy `port` return, the flat mail
protocols behind a nested `mail` block, an empty winning block
hiding the real one, and so on.  Each fix made the inference rules
more baroque and the next round found more.  With the schema as
data, that entire class is gone by construction: no branch the
parser takes can change what a file may contain.

What the audit reports, each line naming the offending line number:

* a key no section accepts, with the key most plausibly intended —
  a completion when the operator truncated or extended a real key,
  otherwise the nearest spelling by optimal-string-alignment
  distance, which counts a transposition as one slip;
* a service written where services are not read, pointed at the
  top level or `services` rather than called unknown;
* a block after a key that takes a value, and a key that takes a
  block written without one;
* a section configured twice where one is allowed, without blaming
  the keys inside it;
* a dash list given named keys, stating the item form it takes.

Every problem in the file is reported together, in document order.

**Parser changes that came with it.**  A service is now read from
`services` and from the top level, `services` winning, and a mail
protocol from `services { mail }`, either flat place, or the
top-level `mail` section.  Before, which spellings worked depended
on whether an unrelated `services` block existed anywhere in the
file, and a flat `smtp` block beside a `mail` section was parsed and
silently discarded — it now starts SMTP.

**Drift.**  A key the parser reads but the schema omits is rejected;
the parser's own tests, which set real keys and assert the values
that come back, are what catch it.  A key the schema accepts but no
code reads is dead config, which usrv-1ny.4 audits.  `docs/stationd/config.md`
(usrv-1ny.3) is hand-written and checked against the schema, below.

Out of scope then and landed since: values (usrv-1ny.5, below).

Landed since (2026-09-15): a key that may appear once and appears
twice is reported, `"node_id" is already set in identity`, while the
keys that repeat by design — `tcp` bindings, the `ax25` and `netrom`
entries of an address block, and repeated blocks — are declared as
such (`Type::Values`, `Type::ValuesOrBlocks`, `Type::Blocks`) and
pass (usrv-1ny.7); the parser matches a node name by its value, so a
quoted `"node_id"` is the key `node_id` (usrv-1ny.8); and every key
declares how many values it takes and which properties it accepts —
one value and no properties unless said otherwise, `tcp` two,
`netrom` one with `quality=`, a partner's `ax25` and `abtp` none with
their properties, `spawn` its name, `command` at least the program,
`passive_ports` two — so `netrom "HUB" qualiti=200` is reported with
the property intended and `node_id "A" "B"` with the count it takes,
in the same pass as unknown keys (usrv-1ny.6).

**Dead config (usrv-1ny.4).**  Every key the schema accepted but no
code read was ruled on 2026-09-15: deleted from the type, the parser
and the schema, so the audit now refuses it as an unknown key — `wl2k`,
`logging`, the top-level `node_enabled`, `host_cmd_enabled`,
`autosave`, `simple` and `buffers`, `embedded_configs` (and with it
the free-form key type), `upnp { upnp_mapping }` (the mappings come
from the configured listeners), `tnc_emu_port { appl_mask }`,
`security { srp_enable_internode }` (ABTP always uses SRP),
`aprs { gps_source; save_msgs }`, and `beacons { full_ctext }` (the
engine sends the connect text at layer two; if it is ever suppressed
per alias, that is packetd's setting).  Kept, because something reads
them: `identity { netrom_id }` (the NET/ROM listener) and
`aprs { icon_file }` (the HTTP icon sheet).  Found while writing the
reference and deleted the same way: `spawn { timeout }`, which the
session router never passed on, and `storage { config_file_path;
data_dir }`, which the binary sets from the config file's own path
before anything reads them.

**Values (usrv-1ny.5).**  Every typed reader in `kdl_parse` answers
`Result<Option<T>>`: absent keeps the default, present and unusable is
`ConfigError::InvalidValue { key, value, reason }` — `expected a
string`, `expected #true or #false`, `expected an integer from 0 to
65535`, `not a callsign: …`, `not a duration such as "24h" or "90m"`,
`expected an IP address or *`, `expected a port number from 1 to
128` — and a required part that is missing is `ConfigError::Missing`
(`link.remote`, `tls.cert`).  Nothing falls back: a bad host no
longer drops a whole service, a bad partner port no longer means
NET/ROM, a chat link without a remote is refused rather than dropped.
The parse functions that returned plain values return `Result`, and
the setter macros propagate with `?`.

**`--check` (usrv-1ny.2).**  `stationd --check station.kdl` and
`ubbnode --check station.kdl` read the file, run the schema audit and the
value parsing, and then either print one line per thing that would run (the identity,
the engine, each listener with its bindings, each service with the
addresses it answers at, each forwarding partner with its protocol
and route, APRS, ISP, UPnP) and exit 0, or
print the errors and exit 1.  Nothing is bound, spawned or attached.
The flag and the path may come in either order; the path defaults as
it does when booting.  `config::summary::summary` renders the lines
from the finalized `station::Config`, so what `--check` prints is what
the binary would read, not a second reading of the file.

**The reference (usrv-1ny.3).**  `docs/stationd/config.md` is hand-written:
every section and key with its type, default and meaning, the binary
that reads each section, the presence-means-enabled rule stated once
with its two exceptions (`isp` and `upnp` also need `enabled #true`),
and one complete example station config.  A section several
places share is described once, under the path it is first reached
on, and every key is named as `section.key`.  Three tests hold it to
the schema: `schema::inventory` walks the schema as data and yields
every accepted key as such a path, and the reference must name each
one (accepted ⊆ documented); every path the reference names must be
in that inventory (documented ⊆ accepted); and every fenced `kdl`
example must pass the schema audit and the value parsing, the one
tagged `kdl station` by running each binary with `--check` and
comparing what it says would run.  The document is not
generated, as the 2026-09-03 note above supposed: the drift tests
give the same no-rot guarantee and the prose stays prose.

**The station stanza (2026-09-15, usrv-b1h).**  Dan: the config
should have a top-level station stanza with the identifier, ctext,
storage, location and so on, and `ctext` does not belong in
`beacons`.  `station { callsign; netrom { id }; ax25_callsign;
ctext; info; locator; storage; srp_enable_bbs }`
replaces `identity`, `storage`, `location`, `beacons` and, at Dan's
word the same day, `security` (usrv-ha2) and `tls` (usrv-t5u), which
is `station { tls { cert_path; key_path; auto_cert } }`.  The keys those held that nothing read --
`beacons { id_interval; bt_interval; id_msg; btext; hf_ctext }` and
`location { map_comment; node_map_server; chat_map_server;
enable_m0lte_map; enable_oarc_api }` -- are deleted; an ID beacon,
if one is ever sent, is a service to add, not text to keep.  The
node's alias is an endpoint of the node service (usrv-cgn; since
2026-10-17, urf-6ku.82, it is `netrom { alias }`, as packetctl.kdl
spells it), and APRS
(usrv-e0f), UPnP (usrv-cvv, an empty `upnp {}` block, since
presence is what turns it on) and mail (usrv-88x: one `services {
mail { … } }` block holds the BBS's settings, its forwarding
partners, where it answers and its listeners; the top-level `mail`
section and the flat `smtp`/`pop3`/`nntp`/`imap`/`ftp` spellings
are gone) are services.  The MQTT bridge (usrv-36t) left for packetd on
2026-09-22 ([service-daemons](service-daemons.md)).  `isp` stays at
the top level: it is a gateway between
the BBS and Internet mail providers, not something the station
offers (Dan, 2026-09-15).

## The APRS service (2026-09-15, usrv-s7l)

`services { aprs }` groups what the service does instead of listing
LinBPQ's flat keys: `beacon { interval; path; symbol; phg; status }`
sends the position beacon, `igate { address tcp "host" port;
passcode; filter; path }` gates to APRS-IS, and `digipeat { trace
"WIDE" hops=7; flood … }` answers path aliases.  Presence means on:
without `beacon` nothing is beaconed, without `igate` there is no
uplink (the old default host turned it on silently), and without
`digipeat` nothing is digipeated (WIDE 7 was on by default).  The
station's position is a station fact, `station { position lat lon }`
next to the locator, and a beacon requires it.  `ports 1 2` names
the ports APRS uses in place of a bit mask.  The APRS-IS server is
an address like every other: `address tcp "host" port`.

Since 2026-10-08 (uaprsd-841) digipeating is packetd's: a port's
`digipeat-trace` and `digipeat-flood` name the n-N aliases it repeats,
and aprsd refuses a `digipeat` block.

## Which binary reads a key (2026-09-21, usrv-6so.92)

Each key declares who reads it: both binaries, the stationd daemon, or
ubbnode.  A binary loading its config asks the schema for the keys it
does not read and refuses the file naming each with its line and the
config it belongs in, in place of the hand-kept lists the two mains
used to carry.  The declaration is the schema's, so a new key says
where it goes once.

## The other daemons' schemas (2026-10-16, ukza-831.128)

packetd, aprsd, kissemud and timberwolf held their files to nothing but
their parsers, which stop at the first error, so `--check` named one
error a run and a key no parser read was ignored.  Each now declares
its sections in its own `config/schema.rs` and runs the same audit
before its parser, so `--check` names every key the schema refuses at
once, as stationd and ubbnode do; the first value the parser
refuses is still the only one named.

The audit and the types a schema is written in moved from
`urf::config::schema`, which only the `full` build has, to
`urf::kdl::schema` in the `kdl` feature, which the four daemons build
with; `urf::config::schema` keeps the station's sections.
urf-5l8.16 deleted the misplaced-key check: there is one station
configuration, which stationd and ubbnode both read.  urf-5l8.12 deleted ttylinkd; its talk is
the station configuration's `ttylink` block.  Two additions came with the move:

* `Type::Table` is a block of keys the operator names, each held to
  the values it takes: packetd's `peers { "NJ7P" "v22" }`.
* `audit_noting` names a key written where it does not belong with
  where it does, as the station's services always were; aprsd's
  `digipeat` block is refused that way, pointing at packetd's
  `digipeat-trace` and `digipeat-flood`, in place of its parser's own
  refusal.

The audit found dead config in what the repository ships: KZ2X's
`packetd.kdl` gave each port a `quality`, which packetd never read
(a port's NET/ROM quality is `netrom { quality }` in its block, where
the file now says it), and testkit's ports, ubbnode's two-port test
station and packetd's README numbered each port with a `number` that
packetd ignores, a port being numbered by where it stands.  A port's
`digipeat-aliases` takes no properties; one given any is refused
rather than read past.

## Open questions from review (2026-09-03)

Raised against the schema once it made the whole config surface
visible in one place.  Each is a change to the configuration model
rather than to validation, so each is filed rather than folded in:

* The `identity` section holds the BBS and chat callsigns,
  aliases and qualities.  They belong to those services
  (usrv-18m).
* `beacons` is a flat set of `*_msg`/`*_interval` pairs where KDL
  offers hierarchy: a section per beacon, each with `text` and
  `interval` (usrv-3jg).  Connect text is not a beacon and wants
  its own home.
* `security.sysop_password` puts a secret in the configuration
  file.  Both it and `sysop_password_file` were deleted with the
  station sysop password (usrv-sjp): a sysop is a user who proves
  themselves and holds the role, and the identity database is seeded
  by adding a row, not by naming a secret in the configuration.
* Whether TNC emulation is in scope at all (usrv-6ta): scope.md
  rules out legacy hardware TNCs but is silent on presenting a
  TNC2/WA8DED interface over a PTY.
