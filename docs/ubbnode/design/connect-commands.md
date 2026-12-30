# Connect commands and each network's listings

All of this is built.  The commands are in
`ubbnode/src/node/network_commands.rs` and `connect.rs`, and what the
listings print is in `network_listings.rs`.

## The problem

The node has one command that places a call, `CONNECT`.  It takes what
the user typed as one piece of text, and `Target::parse` in
`ubbnode/src/node/connect.rs` decides from the shape of the text which
protocol is meant.  Ten digits are a ROSE address, with the station to
call after them when the far node needs one.  A shorter number is a
port, and so is any other word with an address after it, so what follows
is an AX.25 call on that port, with digipeaters after `VIA`.  Anything
else is an address or an alias and becomes a NET/ROM circuit.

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

NET/ROM's tables alone do not show what there is to call.  packetd reports
ROSE's routes and FlexNet's destinations to its clients beside NET/ROM's
nodes, and a user needs to see all three.

## The decision

The owner decided the shape on 29 December 2026.  `CONNECT` stays the
generic command: "keep the existing behavior for connect, and add some
sort of signal for a flex address; a * or something."  Beside it there
is a command for each protocol: "FC for flex connect, NC for netrom
connect, AC for AX.25, RC for rose connect."  And the listings: "We also
need to be able to see rose routes and flex net routes.  And nodes."

## CONNECT

`CONNECT` reads its text as above, and one shape more.  A `*` before an
address says the address is FlexNet's:

```
C KZNODE                  a NET/ROM circuit to the node KZNODE
C 2 W1AW VIA RELAY        an AX.25 call on port 2 through RELAY
C vhf0 BROCK              an AX.25 call to BROCK on the port named vhf0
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

## A port by number or by name

The owner asked on 30 December 2026 "to be able to use a port **name**
when issuing an AX25 connect command. E.g., `c vhf0 brock`."  `PORTS`
lists each port's number and name, and `CONNECT` and `AC` take either.

`Syntax::port` in `connect.rs` reads the port for both commands, from the
shape of the text alone.  A first word that is all digits is a port's
number.  Any other first word is a port's name when a second word follows
it and that word is not `VIA`.  In `AC f6bvp F6BVP-11` the port is `f6bvp`,
although that is a callsign too, and in `AC W1AW VIA RELAY` there is no
port.  A word in the port's place that no port could have as its name, such
as `vhf.1`, is refused with the reason.

The parser does not know which ports there are.  `Target` keeps the number
or the name as the user typed it, and `Target::call` looks it up among the
ports that packetd offers.  Names are compared without regard to ASCII case,
because users type in either case.  Two ports may have names that differ
only in case, so a port whose name is exactly what was typed is taken first.
If neither name is exactly what was typed, the port with the lower number is
taken.  When no port matches, the answer is `there is no port` and the word
that the user typed.  This is also the answer to `C W1AW RELAY`, where
`W1AW` is read as a port.

A port whose name is all digits cannot be given by its name, because the
digits are read as a number.  It is called by its number.  `VIA` is never
a port's name, so `AC VIA RELAY` is answered with the usage.  `CONNECT` also
reads a word with the form of an X.121 address, such as `2080-175526`, as a
ROSE address and never as a port's name.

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

`RC` places a ROSE call to a node, given by its X.121 address or by the
AX.25 address of a node that the station names ("ROSE nodes by name",
below).  The station to call there may follow.  A node given by its AX.25
address is itself the station called when no other follows.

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

The call is placed as `AC address` places one, and its source is the
caller's own callsign with a free SSID (`Calls::place` in
`ubbnode/src/calls.rs`).  packetd puts the FlexNet node's address in the
path as a digipeater already passed, and by that the network knows the way
back ("Calls placed from here" in
[flexnet.md](../../packetd/design/flexnet.md)).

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
        param "node" type="word" help="The node's X.121 address, ten digits, or its AX.25 address in RNODES"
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
port and the digipeaters with the code that `Target::parse` uses.

All five commands end in the same operation, `Target::call`, which has a
case for each kind of `Target`.  `CONNECT` chooses the kind by the shape
of its text, and the other four are told it by their names.

`PACLEN n` sets the largest frame of the calls that any of the five places
from then on.  The number belongs to the session (`State::paclen`) and is
read once, when a call is placed.  `Calls::place` gives it to packetd as the
paclen option of the call, whichever protocol the call uses.  The call is a
stream, so packetd cuts the frames, and the gateway writes each typed line
whole ([stream-circuits.md](../../packetd/design/stream-circuits.md)).  A
call that is already up keeps the paclen it was placed with.  Until the user
gives a `PACLEN`, a call names none and has packetd's own.

The node does not compare the number with the port's paclen, because the
limit is packetd's to apply, and packetd does not report that it applied one.
On an AX.25 call packetd uses the smaller of the number and the link's
paclen, and on a NET/ROM or ROSE call the smaller of the number and its own
paclen for that protocol.  The number never limits what the far end may send.

A number that the protocol's option cannot hold, such as one over 32,639 for
ROSE, fails the call, and the user is told why.

Each protocol's commands are in a definitions file of their own, which is
put on the stack only when the station does that protocol, as the sysop's
commands are put there only for a sysop.  Every station does AX.25, so
`AC` is always there.  A station does NET/ROM, ROSE or FlexNet when its
configuration has the `netrom`, `rose` or `flexnet` block.  A station
with no FlexNet node has no `FC`, `?` does not list it, and `C *address`
answers that the station does not do FlexNet.

## Seeing each network

On a station that does only NET/ROM, `NODES` prints its destinations,
`NODES name` the routes to one, and `ROUTES` the neighbors.  The owner
decided the names for the rest on 29 December 2026: "froutes fnodes,
nroutes, nnodes, rroutes, rnodes, etc.  unadorned routes and nodes should
give a combined listing."

So each network has two listings, named by its letter.  For NET/ROM and
FlexNet the two words mean what they always have for NET/ROM: `nodes` are
what can be reached, and `routes` are the neighbors that calls go
through.  ROSE keeps its own words, as the owner decided the same day:
"stick with what rose says.  The prefix is a route."  ROSE's routes are
its table of address prefixes.  Its nodes are those that the station's
configuration names, and its neighbors, listed after them, are the
neighbors its routes name, together with any other neighbor that has a
ROSE link to this node.

| Command | What it prints |
|---|---|
| `NNODES` | NET/ROM's destinations; `NNODES name` the routes to one |
| `NROUTES` | NET/ROM's neighbors, each with its port, its quality and how many destinations go through it |
| `FNODES` | FlexNet's destinations: each one's callsign and range of SSIDs, its cost and its neighbor; `FNODES address` the route to one, with its port and whether it is held down |
| `FROUTES` | FlexNet's neighbors: each one's port and address, whether its link is up, and its cost when FlexNet has a route to it |
| `RROUTES` | ROSE's routes: each prefix, how many of its digits must match, the neighbor and the port |
| `RNODES` | The ROSE nodes the station names: each one's X.121 address and AX.25 address, and the port and neighbor it is routed through.  Then ROSE's neighbors: each one's port and address, how many calls its link carries, and whether the link is out of order or not restarted |
| `NODES` | Every network's `nodes` listing, one section for each network the station does and two for ROSE |
| `ROUTES` | Every network's `routes` listing, in the same way |

`NODES name` looks the name up in every network and prints what each
has, so a user sees at once whether a station is NET/ROM's, FlexNet's or
both, and which connect command reaches it.  On a station that does more
than NET/ROM, what each network has is under that network's heading.
A ROSE node is looked up by its X.121 address or its AX.25 address, and a
ROSE neighbor by its AX.25 address.  A name that no network has is
answered `Not found`.

Each may be shortened as far as it stays unlike the others: `FN`, `FR`,
`NN`, `NR`, `RN`, `RR`, and `N` and `R` for the combined two.

`FNODES` and `RROUTES` print what packetd's `RouteStat` gives a client.
`RNODES` prints the named nodes from `RouteStat` and the neighbors from
`NeighborStat`.  The six are in their
protocols' definitions files, so a station has only those of the networks
it does, and `NODES` and `ROUTES` print a section for each network in the
station's configuration.  A section with nothing in it says `(none)`.  On a
station that does neither FlexNet nor ROSE there are no sections, and the
two print NET/ROM's tables under the headings `Nodes:` and `Routes:`.  The
routes of every network come from one reply of packetd, which
`Protocol::networks` reads.

```
KZ2X > NODES
NET/ROM nodes:
BKWNDE:W1BKW-15     CCEMA:WS1EC-15      NODEXP:N1XP-15
FlexNet nodes:
DB0FHN 0-15     12 DB0FHN
DB0RGB 0-9      47 DB0FHN
ROSE nodes:
2080175526 F6BVP-10  f6bvp F6BVP-11
2080175520 F6BVP-8   f6bvp F6BVP-11
ROSE neighbors:
f6bvp F6BVP-11  2 calls
KZ2X > RROUTES
ROSE routes:
2080        4 f6bvp F6BVP-11
3020        4 vhf   VE7APU-9
KZ2X > FNODES DB0RGB-3
Route to DB0RGB 0-9
> 47 inet DB0FHN
KZ2X > NODES DB0RGB-3
FlexNet nodes:
Route to DB0RGB 0-9
> 47 inet DB0FHN
KZ2X > FROUTES
FlexNet routes:
inet DB0FHN    up 12
vhf  DB0ODW    down
```

`FROUTES` takes its neighbors from two places, because `NeighborStat` says
nothing of FlexNet.  It does not say that a neighbor is FlexNet's, whether
the link is up, or what time FlexNet measured for it.  The neighbors
themselves, with their ports, are in the `flexnet` block of the station's
configuration.  Whether a link is up is in the `neighbor_links` of
`ObjectsStat`, which lists FlexNet's links with the node's lowest address
as their local one.  The cost that a neighbor adds is the cost of the
destination in `RouteStat` whose range holds the neighbor's address.

## ROSE nodes by name

A neighbor is not what a user needs to place a ROSE call.  The call goes to
the ten-digit address of the node called, and ROSE has no broadcast by
which a node announces its address, as NET/ROM has NODES.  The station can
know only the addresses that its operator writes down.  When `RNODES`
printed only the neighbors, the owner said of it: "It doesn't tell me which
number to use to talk to Bernard."

The `rose` block of the station's configuration therefore names the nodes
that the operator knows, each with its X.121 address and its AX.25 address:

```kdl
rose {
    ax25 "KZ2X-10"
    address "3100617401"
    route "2080" via="F6BVP-11" port="f6bvp"
    node "2080175526" "F6BVP-10"
    node "2080175520" "F6BVP-8"
}
```

An AX.25 address may be given only once, because it has to lead to one
X.121 address.  Two AX.25 addresses may name the same one.

The owner decided on 30 December 2026 where the list is kept: "I think the
list belongs to packetd, like routes do."  It reaches packetd as the ROSE
routes do, when the station's configuration is applied, and every client of
packetd reads it in `RouteStat`.  The list changes no routing, so a node
whose address no `route` line matches cannot be reached by naming it.

`RNODES` prints the named nodes first, in the order that packetd lists
them, and then the neighbors.  Beside each node is the port and the
neighbor that its address is routed through.  The listing works that out
from the ROSE routes as packetd does: the longest prefix that matches the
address is used, and the first route when several have that prefix.
packetd tries the others when that neighbor cannot be reached, which the
listing does not show.  A node whose address no route matches says
`no route`.  `RROUTES` prints only the routes, because the prefix is a
route.

```
KZ2X > RNODES
ROSE nodes:
2080175526 F6BVP-10  f6bvp F6BVP-11
2080175520 F6BVP-8   f6bvp F6BVP-11
ROSE neighbors:
f6bvp F6BVP-11  0 calls
```

`NODES F6BVP-10` prints the row of that node, so it answers with the
address, and `NODES 2080175526` prints the rows of the nodes at that
address.

`RC` takes a named node in place of an address.  The owner decided this on
the same day: "I think that rc f6bvp-10 _should_ look up the address, yes."
`RC F6BVP-10` calls 2080175526, and the station called there is F6BVP-10.
`RC F6BVP-10 F6BVP-8` calls the station F6BVP-8 at the same address.  The
node reads the list from packetd and places the call to the address it
finds, so packetd looks up no name.  When the first argument is neither an
X.121 address nor a named node, `RC` says so and places nothing.
`CONNECT` does not look in the list, because an address alone already means
NET/ROM there.

## What changes for a user

`CONNECT` gains the `*`, and takes a port by its name as well as by its
number.  `NC` is NET/ROM's command, and
`NC port address` does not place an AX.25 call.  `AC`, `RC`, `FC` and
the six listings named for a network are new.  `NODES` and `ROUTES`
print FlexNet's and ROSE's sections after NET/ROM's on a station that
does those networks, each under a heading that names the network.
