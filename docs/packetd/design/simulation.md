# Deterministic simulation

## Problem

The model tests check the protocol crate's state machines in pairs over
a faulty channel, and the integration tests run whole daemons end to
end.  Neither checks packetd's own layer under channel faults in a way
that can be reproduced.  That layer is the link thread's session
attachment, held queue, flow control and reaping, the switch's routing
and link table, the NET/ROM router, and ROSE.  The integration tests'
channel (the `ether` modem) draws its faults from a seed, but the
daemons run on OS threads and the wall clock, so the same seed does not
give the same run.  A run also takes seconds, which puts hundreds of
seeds out of reach.

We want 500 seeds, each of which runs the same way every time, over a
channel with loss, corruption, delay, reordering and link resets, with
AX.25, NET/ROM and ROSE circuits served to sessions.  Every byte that a
session writes must arrive in order exactly once, or the circuit must be
reset and both sessions told.  Nothing may be left running once the
stations are quiet.

## Options

1. **A deterministic runtime** (madsim, turmoil).  These replace tokio's
   scheduler and clock.  packetd's protocol state lives on OS threads
   that block in `crossbeam_channel::select!`, which no such runtime
   controls, so every thread would first have to move onto tokio.
   Rejected, because it rewrites the concurrency model in order to test
   it.
2. **Seeded ether and real daemons, many times.**  This is what the
   integration tests do.  Real time and scheduling make a seed's run
   vary, and 500 runs take hours.  We keep these tests to show interop,
   but they cannot do this job.
3. **Step-driven components.**  Each thread that owns protocol state
   does its work in a step that is told the time and never blocks.  Its
   run loop waits, reads the wall clock once, and calls the step.  The
   simulation drives two stations' components on one thread, with a
   virtual clock and a seeded channel between their ports.  Chosen.

## Decision

Time is an argument.  A component's step takes `now: Instant`, and
nothing inside it reads the clock.  The run loop is the imperative
shell: it waits in a blocking `select!`, with the step's next deadline
as the timeout, reads `Instant::now()` once, and calls the step.  The
simulation is another shell.  It passes each step the virtual time, and
when nothing is ready it advances the clock to the earliest deadline.  A
component stores the time its step was given, and the handlers that the
step calls compute every deadline and timestamp from it.  The protocol
crate works the same way: its state machines take `now`.

Where one component starts a thread for another, as the switch does for
each link, the way it does so is injected.  The daemon passes a function
that starts an OS thread running the component's run loop.  The
simulation passes one that keeps the component, so that the simulation
can step it itself.

ROSE puts a random byte in the identifier of each call it places.  It
gets the byte from a function in its `Setup`.  The daemon passes one
that reads the operating system's generator, and the simulation passes
one that always gives zero.  packetd has two other uses for random
bytes, the nonces of ARNGLL's beacon requests and the instance and key
from which the session interface makes its descriptors.  Both are read
directly from the operating system's generator.  They cannot make a
seed's runs differ, because the simulation runs neither ARNGLL nor the
session interface.

## Target architecture

- `LinkThread::step(woke, now)` does everything that one wake calls for,
  from `on_woke` through `disconnect_if_sent`, at time `now`.
  `LinkThread::poll()` is the non-blocking form of `wait`, and
  `LinkThread::deadline()` is the next time at which the link has
  something to do even if nothing wakes it.  `run` is `wait`, then
  `Instant::now()`, then `step`.  `LinkThread::build` builds the link
  that management was asked for (`switch::Born`), attached and called in
  the same way as a link on a thread of its own.
- Management acts on each command through `Management::manage`, and
  starts links through `switch::Links`.  In the daemon, `LinkThreads`
  implements it by spawning a thread for each link.  The simulation's
  implementation keeps each link and steps it.  The switch does not read
  the clock itself; the steps that call it do.
- The router has the same shape.  `router::build(setup, now)` builds it
  without starting it, and `begin` places the links to its configured
  neighbors.
  `Router::step(picked, now)` does what one wake calls for, `poll` is
  the non-blocking wait, and `deadline` is its next timer or probe.
  `run` is `begin`, and then the wait, `Instant::now()` and `step`.
- ROSE has it too: `rose::build(setup, now)`, `begin`, which places the
  links to the neighbors its routes name, `Rose::step(picked, now)`,
  `poll`, and `deadline`, which is its next timer.  Every out-of-order
  mark and timer is computed from the step's time.
- `packetd/src/sim_tests.rs` (test only) is the simulation.  A station
  is a switch, its ports as channels, and the components that the switch
  started.  Its links count retries from the last progress
  (`n2-restarts-on-progress`), as the example configurations do, except
  in the two tests that give their plan the default count of the
  standard's figures.  The
  channel between two stations' ports takes a seed and
  uses it to decide what happens to each frame.  A frame may be lost,
  corrupted, duplicated, or delayed by up to a bound, which reorders
  frames.  At seeded moments the channel also resets a port, as a modem
  does when it goes away and comes back.  Sessions attach through
  `session::attach`, as they do in the link-thread tests.
- `tools/sim.sh -p packetd` runs the seeds, 500 by default, and fails
  with the name of the first seed that fails.  A seed that is run twice
  gives the same trace.  The script checks that on a sample: for every
  seed that is a multiple of 50, it runs each call twice.

## Properties per seed

- Every piece a session writes reaches the far session in order, exactly
  once, unless the circuit was reset or closed, in which case both
  sessions were told.
- Once the stations are quiet, every component that the switch started
  has finished and the link table is empty, so nothing is left running.

## The channel

The air between the stations is `packetd::fault::Impairments`, the same
as the `ether` modem's.  Each frame may be lost or repeated, and is
delayed by a seeded share of the jitter, so frames overtake one another.

A corrupted frame is treated as a lost one.  A modem checks the FCS and
drops a frame that fails it, so passing the bad bits on to a link would
test a fault that the station cannot have.

Each station's port has its frame lifetime set to the longest that a
copy can be held, which is the delay plus the jitter, as an operator
would set it on a medium that holds copies.  In some runs a station's
modem goes away and comes back at a seeded time.  Every station hears
every frame that another sends, and each copy arrives at all of them at
once, as on one channel.

## Running it

`tools/sim.sh` runs three simulations: this one, and stationd's and
ubbnode's, in each of which two stations forward mail to each other.
Those two are described under "Mail simulation" in
[quality-gates.md](../../design/quality-gates.md).
`tools/sim.sh -p packetd` runs this one alone, for `SIM_SEEDS` seeds
(500 by default) starting with `SIM_FIRST` (0 by default).  Each seed
runs four times:

- N7LEM calls NJ7P as a station, over an AX.25 link.
- N7LEM's node calls NJ7P's over a NET/ROM circuit.  Each node has one
  neighbor, which is locked in its table.
- N7LEM's ROSE switch calls NJ7P's X.121 address over a ROSE call.  Each
  switch has one route, which is to the other's address through the
  other.
- The same ROSE call is made through a third switch, VK3XX, which is
  N7LEM's only route to NJ7P.  VK3XX's own route to NJ7P names N0GON
  first, a station that is not there.  The link to N0GON never comes up,
  so the call goes to NJ7P as the next alternative.

At the end of a NET/ROM or ROSE run, the simulation waits for the call
to be over: each end has been told, and no station still has a call
switched through it or a channel held for a clear's confirmation.  It
then stops the routers or the ROSE threads, which releases their links,
and waits for the stations to go quiet.

For every seed that is a multiple of 50, each call is run again and must
run the same way.  A failure names its seed and the protocol.
`SIM_FIRST=<seed> SIM_SEEDS=1` runs one seed alone, and `SIM_TRACE=1`
shows every frame that each station sends and hears, with the time.  The
trace decodes each frame at the modulus of its link, which it finds in
the stations' link tables by port and address pair.  The modulus is 128
if the link came up with SABME, and 8 if it came up with SABM or if
neither station has a link for that pair.

Sixteen seeds of each kind of run are part of packetd's ordinary tests.
