# Connect commands and each network's listings

This is a design for the owner to edit and approve.  Nothing in it is
built.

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
other node programs.  It leaves three gaps.

A FlexNet destination has no shape.  It is an address, and an address
alone already means NET/ROM.  packetd sends an AX.25 call through the
FlexNet network when the call gives no route
("Calls placed from here" in
[flexnet.md](../../packetd/design/flexnet.md)), but `CONNECT` can only
place an AX.25 call that names a port, which is a route.  A user at the
node therefore cannot reach a FlexNet destination (urf-fxq.11).

A user cannot say which network is meant.  When the guess is wrong
there is nothing else to type.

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

The mark goes before the address and not after it, because a `*` after
an address already means something in packet radio: a monitor prints it
on a digipeater that has repeated the frame.

`CONNECT` stays one command with one parser.  `Target` gains a fourth
kind beside `Netrom`, `Ax25` and `Rose`, and `Target::parse` gains the
one shape.

## AC, NC, RC and FC

Each of the four names its protocol, so nothing is guessed, and each
takes only what its protocol has.

`AC` places an AX.25 call.  `AC 2 W1AW VIA RELAY` is the call that
`C 2 W1AW VIA RELAY` places.  The port may be left out: `AC W1AW` gives
no route, and packetd finds one in its own order, which is an address
bound at this station, a configured neighbor, the FlexNet table, and the
port the caller was heard on.  This is the AX.25 call that `CONNECT`
cannot express.

`NC` opens a NET/ROM circuit to a node, named by its alias or its
address.  `NC` is an abbreviation for `connect` today, so `NC 2 W1AW`
places an AX.25 call; as the NET/ROM command it no longer does.

`RC` places a ROSE call to an X.121 address, with the station to call
after it when the far node needs one.

`FC` places a call through FlexNet, and is what `C *address` means.  The
node places an AX.25 call for the user and gives no route, so packetd
sends it to the neighbor its FlexNet table names.  `FC` first reads the
table, and when FlexNet has no route to the address it says so and
places nothing.  Without that, `FC` to a station FlexNet does not know
would quietly become a direct call on the port the user was heard on,
which is not what the user asked for.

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
word `VIA`.  It reads the text with the part of `Target::parse` that
reads an AX.25 call.

All five commands end in the same four operations, one for each kind of
`Target`.  `CONNECT` chooses the kind by the shape of its text, and the
other four are told it by their names.

Each protocol's commands are in a definitions file of their own, which
is put on the stack only when the station does that protocol, as the
sysop's commands are put there only for a sysop.  A station with no
FlexNet node has no `FC`, `?` does not list it, and `C *address` answers
that the station does not do FlexNet.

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

`FNODES` and `RROUTES` print what packetd's `RouteStat` already gives a
client, and `FROUTES` and `RNODES` the neighbors from `NeighborStat`.
The six are in their protocols' definitions files, so a station has only
those of the networks it does, and `NODES` and `ROUTES` print a section
for each that is there.  On a station that does only NET/ROM they print
what they print today.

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

The columns above are a proposal.

## What changes for a user

`CONNECT` gains the `*`.  `NC` becomes NET/ROM's command, so
`NC port address` no longer places an AX.25 call.  `AC`, `RC`, `FC` and
the six listings named for a network are new.  `NODES` and `ROUTES`
print FlexNet's and ROSE's sections after NET/ROM's on a station that
does those networks, each under a heading that names the network.

## Open points

1. The mark: `*`, or another character, and before the address or after
   it.
2. `FC` to a station FlexNet has no route to.  The proposal has the node
   read FlexNet's destinations and refuse.  That puts in the node the
   matching of an address against a range of SSIDs, which packetd's
   table already does.  The other way is for packetd to refuse, which
   needs the packet interface to let a call say that it is to go by
   FlexNet or not at all.
3. The address of ours in the path of a call for a user.  flexnet.md
   says the network brings the answer back only when that address is in
   the node's FlexNet range.  I have not traced which address ubbnode's
   AX.25 calls for a user carry today, so whether a call by `FC` comes
   back with the station's present configuration is not yet known.
4. Whether `AC` should declare its arguments as the other three do,
   with the port and the digipeaters as qualifiers
   (`AC W1AW /port=2 /via=RELAY`), in place of the familiar order.
5. What `FROUTES` says of a neighbor.  `NeighborStat` reports a neighbor's
   address and port and the state of its link; whether it also reports
   the time FlexNet measured for the link, which is the cost the
   neighbor adds, I have not checked.
