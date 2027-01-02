# Configuration Schema

How a configuration file is checked.  This design follows
[config-isomorphism](config-isomorphism.md) ("the config file *is* the
type, serialized").

## How a file is checked

**The schema is data.**  `config/src/schema.rs` declares every
section and, for each key, what it takes: a value, a value that may
repeat, a value with an optional block, a value or a block in its place,
a block, repeated blocks, dash items with values, dash items with
blocks, or an address of one of the kinds the section allows.
`parse_kdl_station_config` calls `schema::validate`, which walks the
parsed document against that declaration before the parser builds
anything.

The parser could instead record each key as it looks it up, but the
accepted key set would then depend on the parser's control flow.  When
an early return, a `?`, an `&&` guard or a fallback skipped a lookup, a
valid key would be left undeclared, and the audit would reject a correct
config.  With the schema as data, this cannot happen, because no branch
the parser takes can change what a file may contain.

The audit reports the following, each with the offending line number:

* a key no section accepts, with the key most plausibly intended.  If
  the operator truncated or extended a real key, that is the key
  suggested.  Otherwise it is the nearest spelling by
  optimal-string-alignment distance, which counts a transposition as one
  error;
* a service written at the top level or in another section, with the
  note that services belong under `services`;
* an `alias` in a section that takes none, such as `netrom`, with the
  note that the node's alias is written in the node's block;
* a block after a key that takes a value, and a key that takes a
  block written without one;
* a section configured twice where one is allowed, without reporting the
  keys inside it;
* a dash list given named keys, with the item form it takes.

Every problem in the file is reported together, in document order.

**Drift.**  If the parser reads a key that the schema omits, the key is
rejected.  The parser's own tests catch this, because they set real keys
and assert the values that come back.  If the schema accepts a key that
no code reads, the key is dead config.  `docs/stationd/config.md` is
hand-written and checked against the schema, below.

**Repeats, names and counts.**  A key that may appear once and appears
twice is reported: `"id" is already set in station`.  The keys that
repeat by design are the `address` lines, a few keys whose values may be
given on several lines, such as `broadcast_to`, and repeated blocks.
They are declared as such (`Type::Addresses`, `Type::Values`,
`Type::Blocks`), so the audit accepts them.  Two kinds of `address` may
appear only once, `netrom` in the node's block and `hierarchical` in the
BBS's or a partner's, and the parser refuses a second.  The parser
matches a node name by its value, so a quoted `"id"` is the key `id`.

Every key declares how many values it takes and which properties it
accepts.  This is one value and no properties unless said otherwise:
`tcp` takes two, `netrom` one with `quality=`, a partner's `ax25` and
`abtp` none with their properties, `spawn` its name, `command` at least
the program, and `passive_ports` two.  The pass that finds unknown keys
therefore also reports `netrom "HUB" qualiti=200` with the property
intended, and `id "A" "B"` with the number of values it takes.

**Values.**  Every typed reader in `kdl_parse` returns
`Result<Option<T>>`.  If the key is absent, the default stays.  If it is
present and unusable, the error is `ConfigError::InvalidValue { key,
value, reason }`, where the reason is for example `expected a string`,
`expected #true or #false`, `expected an integer from 0 to 65535`, `not
a callsign: …`, `not a duration such as "24h" or "90m"`, `expected an IP
address or *`, `expected a port number from 1 to 128` or `the first port
is above the last`.  If a required part is missing, it is
`ConfigError::Missing` (`link.remote`, `tls.cert`).  The parser never substitutes something else for a bad
value.  A bad host, a bad partner port or a chat link without a remote
is an error; it does not drop the service, select NET/ROM or drop the
link.  The parse functions return `Result`, and the setter macros
propagate with `?`.

**`--check`.**  `stationd --check station.kdl` reads the file and runs
the schema audit and the value parsing.  If both pass, it prints one
line per thing that would run (the identity, each static NET/ROM and
ROSE route, each named ROSE node, each ROSE prefix with its options,
each port's addresses and neighbors, packetd, each program that stationd
would start with its arguments, each listener with its bindings, each service
with the addresses it answers at and the ports that limit them, each `spawn`
program with how it is attached, each beacon with its destination, ports
and interval, each forwarding partner with its protocol and route, APRS,
ISP, and the idle limit if it is not five minutes) and exits 0.
Otherwise it prints the errors and exits 1.  Nothing is bound, spawned or
attached.  The flag and the path may come in either order, and the path
defaults as it does when booting.
`summary::summary`, in stationd, renders the lines from the finalized
`urf_config::Config` and the `Destinations` built from it, so what
`--check` prints is what stationd would read, not a second reading of
the file.

**The reference.**  `docs/stationd/config.md` is hand-written.  It gives
every section and key with its type, default and meaning, the binary
that uses each section, the presence-means-enabled rule stated once, and
one complete example station config.  A section that is used in
several places is described once, where it first appears, and every key
is named as `section.key`.

Three tests check the reference against the schema.  `schema::inventory`
walks the schema as data and yields every accepted key as such a path,
and the reference must name each one (accepted ⊆ documented).  Every
path the reference names must be in that inventory (documented ⊆
accepted).  Every fenced `kdl` example must pass the schema audit and
the value parsing.  The example tagged `kdl station` is also given to
`stationd --check`, and the test compares what it says would run.  The
document is not generated, because these tests already keep it from
drifting, and descriptions would have to be written into the parser.

**The station stanza.**  The `station` section holds what describes the
station itself: its identifier, connect text, information text, locator,
position and storage.  The connect text is there and not in `beacons`,
because it is not a beacon.  What the station offers is under
`services`.  `isp` is at the top level because it is a gateway between
the BBS and Internet mail providers, not something the station offers.

The section also has the limits that hold for every session, whatever
service it is at.  One of them is `idle_limit`, which `ubbnode` and
`term` both use, so it is not a key of `services.node`.  Its value is a
duration, or `#null` for a station that never ends a session for being
idle, and it is parsed to `urf::circuit::IdleLimit`, which is either
`After` a duration or `Never`.  Zero could be read as either no wait or
no limit, so the parser refuses it and says to write `#null`.

## What this does not do

There is no machine-readable schema artifact (KDL Schema document, JSON
Schema).  Rust tooling to validate against one does not exist, so it
would be a second, unverified statement of the facts that the audit
already enforces.  If an ecosystem validator appears, the reference
document is the source to transcribe.

## The APRS service

aprsd's `aprs` block groups its keys by what the service does, where
LinBPQ has flat keys.  `beacon { interval; path; symbol; phg; status }`
sends the position beacon, and `igate { address tcp "host" port;
passcode; filter; path }` gates to APRS-IS.  A block that is present is
on: without `beacon` nothing is beaconed, and without `igate` there is
no uplink.  A beacon requires the station's position.  `ports 1 2` names
the ports APRS uses, in place of a bit mask.  The APRS-IS server is an
address like every other: `address tcp "host" port`.

packetd does the digipeating.  A port's `digipeat_trace` and
`digipeat_flood` name the n-N aliases it repeats, and aprsd refuses a
`digipeat` block.

## The other daemons' schemas

packetd, aprsd, kissemud, timberwolf and ipgated each declare their
sections in a `config/schema.rs` of their own and run the same audit
before the parser.  The audit reports every error it finds, so `--check`
names every key the schema refuses at once, as stationd does.  The
parser stops at its first error, so only the first value it refuses is
named.

The audit and the types a schema is written in are in
`urf::kdl::schema`, in the `kdl` feature, which these daemons build
with.  `urf_config::schema` holds the station's sections.  There is one station configuration, which stationd
and ubbnode both read, and talk is its `ttylink` block.  Two parts of
the audit serve the other daemons:

* `Type::Table` is a block whose keys the operator names.  The schema
  sets only how many values each takes: packetd's
  `peers { "NJ7P" "v22" }`.
* `audit_noting` reports a key written where it does not belong and says
  where it does belong, as for the station's services.  aprsd's
  `digipeat` block is refused that way, pointing at packetd's
  `digipeat_trace` and `digipeat_flood`.
