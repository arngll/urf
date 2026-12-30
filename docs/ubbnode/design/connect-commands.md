# Connect commands and each network's listings

`AC`, `NC`, `RC`, `NNODES` and `NROUTES` are built, each in its
protocol's definitions.  `FC`, the `*` of `CONNECT` and the listings of
FlexNet and ROSE are not, so `NODES` and `ROUTES` print only NET/ROM's
tables.  FlexNet's destinations and ROSE's routes and neighbors reach the
packet interface, but `urf::packetd::Protocol`, the client ubbnode has,
gives only NET/ROM's tables ("Its packetd client" in
[rf-calls.md](rf-calls.md)); that is urf-fxq.21.

## The problem

The node has one command that places a call, `CONNECT`.  It takes what
the user typed as one piece of text, and `Target::parse` in
`ubbnode/src/node/connect.rs` decides from the shape of the text which
protocol is meant.  Ten digits are a ROSE address, with the station to
call after them when the far node needs one.  A shorter number is a
port, so what follows is an AX.25 call on that port, with digipeaters
after `VIA`.  Anything else is an address or an alias and becomes a
NET/ROM circuit.

That serves the three networks the node knew, and people's habits from
other node programs.  By itself it leaves three gaps.

A FlexNet destination has no shape.  It is an address, and an address
alone already means NET/ROM.  packetd sends an AX.25 call through the
FlexNet network when the call gives no route ("Calls placed from here" in
[flexnet.md](../../packetd/design/flexnet.md)), but `CONNECT` can only
place an AX.25 call that names a port, which is a route.  A user
therefore cannot reach a FlexNet destination with it (urf-fxq.11).

With `CONNECT` alone a user cannot say which network is meant.  When the
guess is wrong there is nothing else to type.

The node shows only NET/ROM.  `NODES` and `ROUTES` print NET/ROM's
destinations and neighbors.  packetd already reports ROSE's routes and
FlexNet's destinations to its clients, and the node prints neither, so a
user cannot see what there is to call.

## The decision

The owner decided the shape on 29 December 2026.  `CONNECT` stays the
generic command: "keep the existing behavior for connect, and add some
sort of signal for a flex address; a * or something."  Beside it there
is a command for each protocol: "FC for flex connect, NC for netrom
connect, AC for AX.25, RC for rose connect."  And the listings: "We also
need to be able to see rose routes and flex net routes.  And nodes."

## CONNECT

`CONNECT` does what it does today, and one thing more.  A `*` before an
address says the address is FlexNet's:

```
C KZNODE                  a NET/ROM circuit to the node KZNODE
C 2 W1AW VIA RELAY        an AX.25 call on port 2 through RELAY
C 3100617401 KZ2X-1       a ROSE call to KZ2X-1 at 3100617401
C *DB0FHN-3               a call to DB0FHN-3 through FlexNet
```

The mark is a `*`, one of the owner's own examples.  It goes before the
address and not after it, because a `*` after an address already means
something in packet radio: a monitor prints it on a digipeater that has
repeated the frame.

`CONNECT` stays one command with one parser.  `Target` gains a fourth
kind beside `Netrom`, `Ax25` and `Rose`, and `Target::parse` gains the
one shape.

## AC, NC, RC and FC

Each of the four names its protocol, so nothing is guessed, and each
takes only what its protocol has.

`AC` places an AX.25 call.  `AC 2 W1AW VIA RELAY` is the call that
`C 2 W1AW VIA RELAY` places.  The port may be left out: `AC W1AW` gives
no route, and packetd finds one in its own order.  It looks for an
address bound at this station, then for a configured neighbor, and then in
the FlexNet table.  Its last resort is the port that has the call's source
as its address.  A user's call never has one of the station's addresses as
its source, so when the first three find nothing packetd refuses the call
for want of a route.  With digipeaters and no port, as in
`AC W1AW VIA RELAY`, the port is the first digipeater's, when that is a
configured neighbor.  This is the AX.25 call that `CONNECT` cannot
express.

`NC` opens a NET/ROM circuit to a node, named by its alias or its
address.  It takes no port, so `NC 2 W1AW` is answered with its usage.
As with `CONNECT`, a call to an address that this station answers goes
over packetd's loopback.

`RC` places a ROSE call to an X.121 address, with the station to call
after it when the far node needs one.

`FC` places a call through FlexNet, and is what `C *address` means.  The
node places an AX.25 call for the user and gives no route, so packetd
sends it to the neighbor its FlexNet table names.  `FC` first reads the
table, and when FlexNet has no route to the address it says so and
places nothing.  Without that, `FC` to a configured neighbor that is not
FlexNet's would quietly become a direct call, which is not what the user
asked for.  The node reads the destinations and refuses, so the packet
interface needs no way to say that a call goes by FlexNet or not at all.
An address is matched against a destination's range of SSIDs by
`urf::flexnet::Addresses::contains`.

A call by `FC` goes out to the neighbor, but as ubbnode places calls
today the network does not in general bring the answer back.  The source
is the caller's own callsign with a free SSID (`Calls::place` in
`ubbnode/src/calls.rs`), and the path has no address of ours: ubbnode
calls from an endpoint that is bound to the source, and only a call from
a digipeater endpoint puts our address before the neighbor's.  The network
knows the way back to the addresses in the node's range, so the answer
comes only when the caller's callsign is the node's and the SSID chosen is
in its range.  For any other caller the call must carry an address of
ours that is in the range ("Calls placed from here" in
[flexnet.md](../../packetd/design/flexnet.md)), which neither
`urf::transport::Called` nor `Protocol::connect` can ask for
(urf-fxq.22).

`NC`, `RC` and `FC` declare their arguments in the definitions, so the
command language checks them and writes their usage and help:

```kdl
command "nc" category="Session" returns="text" {
    help "Open a NET/ROM circuit to a node"
    args {
        param "node" type="station" help="The node's alias or address"
    }
}

command "rc" category="Session" returns="text" {
    help "Call a station through the ROSE network"
    args {
        param "address" type="word" help="The X.121 address, ten digits"
        param "station" type="station" min=0 help="The station to call there"
    }
}

command "fc" category="Session" returns="text" {
    help "Call a station through the FlexNet network"
    args {
        param "address" type="station" help="The station to call"
    }
}
```

`AC` takes its text as `CONNECT` does, because the command language has
no way to declare a port that may be left out before an address, nor the
word `VIA`.  Qualifiers would declare both, but `AC 2 W1AW VIA RELAY` is
the order people know.  `Target::parse_ax25` reads the text, and reads the
digipeaters with the code that `Target::parse` uses.  A first word that is
all digits is a port.

All five commands end in the same operation, `Target::call`, which has a
case for each kind of `Target`.  `CONNECT` chooses the kind by the shape
of its text, and the other four are told it by their names.

Each protocol's commands are in a definitions file of their own, which is
put on the stack only when the station does that protocol, as the sysop's
commands are put there only for a sysop.  Every station does AX.25, so
`AC` is always there.  A station does NET/ROM, ROSE or FlexNet when its
configuration has the `netrom`, `rose` or `flexnet` block.  A station
with no FlexNet node has no `FC`, `?` does not list it, and `C *address`
answers that the station does not do FlexNet.

## Seeing each network

The node's listings today are NET/ROM's: `NODES` prints the
destinations, `NODES name` the routes to one, and `ROUTES` the
neighbors.  The owner decided the names for the rest on 29 December
2026: "froutes fnodes, nroutes, nnodes, rroutes, rnodes, etc.  unadorned
routes and nodes should give a combined listing."

So each network has two listings, named by its letter.  For NET/ROM and
FlexNet the two words mean what they mean for NET/ROM today: `nodes` are
what can be reached, and `routes` are the neighbors that calls go
through.  ROSE keeps its own words, as the owner decided the same day:
"stick with what rose says.  The prefix is a route."  ROSE's routes are
its table of address prefixes, and its nodes are the neighbors those
routes name.

| Command | What it prints |
|---|---|
| `NNODES` | NET/ROM's destinations, as `NODES` prints today; `NNODES name` the routes to one |
| `NROUTES` | NET/ROM's neighbors, as `ROUTES` prints today |
| `FNODES` | FlexNet's destinations: each one's lowest address and highest SSID, its cost and its neighbor; `FNODES address` the route to one, with its port and whether it is held down |
| `FROUTES` | FlexNet's neighbors: each one's address and port, and whether its link is up |
| `RROUTES` | ROSE's routes: each prefix, how many of its digits must match, the neighbor and the port |
| `RNODES` | ROSE's neighbor nodes: each one's address and port, whether its link is restarted or out of order, and how many calls it carries |
| `NODES` | Every network's `nodes` listing, one section for each network the station does |
| `ROUTES` | Every network's `routes` listing, in the same way |

`NODES name` looks the name up in every network and prints what each
has, so a user sees at once whether a station is NET/ROM's, FlexNet's or
both, and which connect command reaches it.

Each may be shortened as far as it stays unlike the others: `FN`, `FR`,
`NN`, `NR`, `RN`, `RR`, and `N` and `R` for the combined two, as today.

`FNODES` and `RROUTES` print what packetd's `RouteStat` gives a client,
and `RNODES` the neighbors from `NeighborStat`.  The six are in their
protocols' definitions files, so a station has only those of the networks
it does, and `NODES` and `ROUTES` print a section for each that is there.
On a station that does only NET/ROM they print what they print today.

```
KZ2X > NODES
NET/ROM nodes:
BKWNDE:W1BKW-15     CCEMA:WS1EC-15      NODEXP:N1XP-15
FlexNet nodes:
DB0FHN 0-15     12 DB0FHN
DB0RGB 0-9      47 DB0FHN
ROSE nodes:
f6bvp F6BVP-11  2 calls
KZ2X > RROUTES
ROSE routes:
2080    4 f6bvp F6BVP-11
3020    4 vhf   VE7APU-9
KZ2X > FNODES DB0RGB-3
Route to DB0RGB 0-9
> 47 inet DB0FHN
```

`FROUTES` takes its neighbors from two places, because `NeighborStat` says
nothing of FlexNet.  It does not say that a neighbor is FlexNet's, whether
the link is up, or what time FlexNet measured for it.  The neighbors
themselves, with their ports, are in the `flexnet` block of the station's
configuration.  Whether a link is up is in the `neighbor_links` of
`ObjectsStat`, which lists FlexNet's links with the node's lowest address
as their local one.  The cost that a neighbor adds is the cost of the
destination in `RouteStat` whose range holds the neighbor's address.

## What changes for a user

`CONNECT` gains the `*`.  `NC` is NET/ROM's command, and
`NC port address` does not place an AX.25 call.  `AC`, `RC`, `FC` and
the six listings named for a network are new.  `NODES` and `ROUTES`
print FlexNet's and ROSE's sections after NET/ROM's on a station that
does those networks, each under a heading that names the network.
