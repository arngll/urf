# Deterministic simulation

## Problem

The model tests (ukza-831.4) check the protocol crate's machines in
pairs over a faulty channel, and the integration tests run whole
daemons end to end.  Neither checks the daemon's own layer — the link
thread's session attachment, held queue, flow control and reaping, the
switch's routing and link table, the NET/ROM router and ROSE — under
channel faults, reproducibly.  The integration tests' channel (the
`ether` modem) draws its faults from a seed, but the daemons run on OS
threads and the wall clock: the same seed does not give the same run,
and a run takes seconds, so hundreds of seeds are out of reach.

The simulation gate (ukza-831.11) asks for 500 seeds, each run the same
way every time, over loss, corruption, delay, reordering and link
resets, with AX.25, NET/ROM and ROSE circuits served to sessions: every
byte a session writes arrives in order exactly once, or the circuit is
reset and both sessions are told; and nothing is left running at
quiescence.

## Options

1. **A deterministic runtime** (madsim, turmoil).  These replace tokio's
   scheduler and clock.  packetd's protocol state lives on OS threads that
   block in `crossbeam_channel::select!`, which no such runtime
   controls; adopting one means moving every thread onto tokio first.
   Rejected: a rewrite of the concurrency model to test it.
2. **Seeded ether and real daemons, many times.**  What the integration
   tests do.  Real time and scheduling make a seed's run vary, and 500
   runs take hours.  Kept for what it is, interop, not as this gate.
3. **Step-driven components.**  Each thread that owns protocol state
   does its work in a step that is told the time and never blocks; its
   run loop is a wait, the wall clock read once, and the step.  The
   simulation drives two stations' components on one thread, with a
   virtual clock and a seeded channel between their ports.  Chosen.

## Decision

Time is an argument.  A component's step takes `now: Instant`; nothing
inside it reads the clock.  The run loop is the imperative shell: it
waits (blocking `select!` with the step's next deadline as timeout),
reads `Instant::now()` once, and steps.  The simulation is another
shell: it hands each step the virtual time, and advances the clock to
the earliest deadline when nothing is ready.  A component keeps its
step's time for the handlers the step calls, which reckon every
deadline and timestamp from it.  This is how the protocol
crate already works: its machines take `now`.

Where a component starts a thread for another — the switch spawning a
link thread per link — the spawn is injected: the daemon passes a
function that starts an OS thread running the component's run loop;
the simulation passes one that keeps the component to step itself.

The one source of randomness in the daemon, the ARNGLL nonce, is
drawn through the same injection the simulation seeds.

## Target architecture

- `LinkThread::step(woke, now)`: what one wake does, from `on_woke`
  through `disconnect_if_sent`, at `now`; `LinkThread::poll()` is the
  non-blocking form of `wait`, and `LinkThread::deadline()` the next
  time the link has something to do unwoken.  `run` is `wait` +
  `Instant::now()` + `step`.  `LinkThread::build` builds what management
  was told to build (`switch::Born`), attached and called as a spawned
  thread's is.
- Management acts on each command through `Management::manage`, and
  starts links through `switch::Links`: `LinkThreads` spawns a thread
  running each link in the daemon, and the simulation keeps each link
  to step.  The switch's own clock reads move into the steps that call
  them.
- The router has the same shape: `router::build(setup, now)` builds
  it unstarted, `begin` places its configured INP3 links,
  `Router::step(picked, now)` is what one wake does, `poll` the
  non-blocking wait and `deadline` its next timer or probe; `run` is
  `begin`, then the wait, `Instant::now()` and `step`.  ROSE has the
  same shape: `rose::build(setup, now)`, `Rose::step(picked, now)`,
  `poll` and `deadline`, its next timer; every out-of-order mark and
  timer is reckoned from the step's time.
- `src/sim_tests.rs` (test only): a station is a switch, its ports as
  channels, and the components the switch started; the channel between
  two stations' ports takes a seed and draws each frame's fate from it
  (lost, corrupted, duplicated, delayed by up to a bound, which
  reorders), and at seeded moments resets a port as a modem coming back
  does.  Sessions attach through `session::attach`, as the link-thread
  tests do.
- `tools/sim.sh`: runs the seeds, 500 by default, and blocks naming the
  first failing seed; a seed run twice gives the same trace, which the
  gate checks on a sample: every seed a multiple of 50 runs each call
  twice.

## Properties per seed

- Every piece a session writes reaches the far session in order,
  exactly once; or the circuit was reset or closed, and both sessions
  were told.
- At quiescence, every component the switch started has finished and
  the link table is empty: nothing is left running.

## The channel

The air between the stations is `packetd::fault::Impairments`, the
`ether` modem's: each frame lost, repeated, and delayed by a seeded
share of the jitter, so frames overtake one another.  Corruption is
not passed on: a modem checks the FCS and drops a frame that fails it,
so a corrupted frame is a lost one, and handing a link the bits a
modem would have dropped would test a fault the station cannot have.
Each station's port has the longest a copy is held (delay and jitter)
as its frame lifetime, as an operator sets one on a medium that holds
copies.  A station's modem goes away and comes back at a seeded time
in some runs.  Every station hears every frame another sends, each
copy arriving at them all at once, as on one channel.

## Running it

`tools/sim.sh` runs 500 seeds from `SIM_FIRST`.  Each seed runs
four times: N7LEM calling NJ7P as a station, over an AX.25 link;
N7LEM's node calling NJ7P's over a NET/ROM circuit, each node's one
neighbor locked in its table; N7LEM's ROSE switch calling NJ7P's
X.121 address over a ROSE call, each switch's one route the other's
address through the other; and the same call switched through a third
switch, VK3XX, N7LEM's only route to NJ7P, whose own route to NJ7P
names first N0GON, a station that is not there, so its link never
comes up and the call goes to NJ7P as its next alternative.  A
NET/ROM or ROSE run ends by waiting for the call to be over, each end
told and nothing left switched through a station or held for a
clear's confirmation, stopping the routers or the ROSE threads, which
lets their links go, and waiting for quiet.  Every seed a multiple of
50 runs each call again, and fails unless it runs the same way.  A
failure names its seed and the protocol,
`SIM_FIRST=<seed> SIM_SEEDS=1` runs that seed alone, and
`SIM_TRACE=1` shows every frame each station sends and hears, with
the time.  Each frame is read at the modulus of its link, found by its
port and address pair in the stations' link tables: 128 when the link
came up with SABME, and 8 when it came up with SABM or when neither
station has a link for that pair.  Sixteen seeds of each run in every
build.

## Phases

1. AX.25: link threads and the switch, sessions on both ends.
2. NET/ROM: the router's circuits over those links.
3. ROSE: calls over those links.
4. ROSE transit: a call switched through a third station, its first
   route to the called station a neighbor that never answers.

Each phase lands with its seeds in `tools/sim.sh`.
