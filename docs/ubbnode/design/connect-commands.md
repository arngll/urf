# Connect commands

This is a design for the owner to edit and approve.  Nothing in it is
built.

## The problem

The node has one command that places a call, `CONNECT`.  Its definition
in `ubbnode/src/node/definitions/node.kdl` declares a single argument of
type `text`, and `Target::parse` in `ubbnode/src/node/connect.rs` decides
from the shape of that text which protocol the user meant.  Ten digits
are a ROSE address, with an optional address after them.  A shorter
number is a port, so what follows is an AX.25 call on that port, with
digipeaters after `VIA`.  Anything else is taken as an address or alias
and becomes a NET/ROM circuit.

Three things are wrong with that.

The command language knows nothing about the arguments.  Their types,
the usage line, the help and the diagnostics are written by hand in the
parser, where every other command gets them from its definition.

The protocol is guessed, and the guess leaves no room.  A user cannot
ask for an AX.25 call without naming a port, because an address alone
already means NET/ROM.  A call that names a port has given its route, so
packetd does not consult the FlexNet table for it, and a call through
FlexNet has no shape left to be recognized by.  A user at the node
therefore cannot reach a FlexNet destination at all (urf-fxq.11).

The guess is also wrong when two networks know a name.  Nothing lets the
user say which one is meant.

## The decision

The owner decided the direction on 29 December 2026: "We should have
separate connect commands for each protocol, and use aliases to default
them/switch between them with a built[-in] connect", and "Leverage the
command language to make this reasonable for the user."

So each protocol gets a command of its own, declared in the definitions
with typed arguments, and `CONNECT` stops being a command with a parser.
It becomes a word of the command language that stands for one of them.

## The four commands

Each command says in its name how the call is placed, and takes only the
arguments that protocol has.  The words below are proposals.

`AX25 address` places an AX.25 call from the user's address.  `/port`
names the port, and `/via` gives digipeaters in order; a call that names
neither leaves the route to packetd, which tries a configured neighbor
and then the port the user was heard on.

`NETROM name` opens a NET/ROM circuit to a node, named by its alias or
its address.

`ROSE address` places a ROSE call to an X.121 address, with the called
station after it when the far node needs one.

`FLEXNET address` places an AX.25 call for the user through the FlexNet
network.  The node places it as a digipeater does, with the user's
address as the source and the node's own address behind it, and gives no
route, so packetd sends it to the neighbor its FlexNet table names
("Calls placed from here" in
[flexnet.md](../../packetd/design/flexnet.md)).

```kdl
command "ax25" category="Session" returns="text" {
    help "Call a station over AX.25"
    args {
        param "address" type="station" help="The station to call"
        qual "po*rt" type="int" range="1..65535" help="The port to call on"
        qual "vi*a" type="station" min=1 max=8 help="Digipeaters, in order"
    }
}

command "netrom" category="Session" returns="text" {
    help "Open a NET/ROM circuit to a node"
    args {
        param "name" type="station" help="The node's alias or address"
    }
}

command "rose" category="Session" returns="text" {
    help "Call a station through the ROSE network"
    args {
        param "address" type="word" help="The X.121 address, ten digits"
        param "station" type="station" min=0 help="The station to call there"
    }
}

command "flexnet" category="Session" returns="text" {
    help "Call a station through the FlexNet network"
    args {
        param "address" type="station" help="The station to call"
    }
}
```

Each protocol's command is in a definitions file of its own, which is
put on the stack only when the station does that protocol, as the
sysop's commands are put there only for a sysop.  A station with no ROSE
node has no `ROSE` command, and `?` does not list it.

## CONNECT

`CONNECT` is an abbreviation, which is the command language's alias: a
word that stands for the start of a line and is expanded when the line
is read.  The node's definitions say what it stands for:

```kdl
abbrev "CONNECT" "netrom"
abbrev "C" "netrom"
abbrev "NC" "netrom"
```

`NC` stands for `connect` today, and an abbreviation of an abbreviation
is refused, so it names the command itself.

`C KZNODE` then reads as `netrom KZNODE`, which is what a name alone
means today.  A user who mostly works another network switches the word
for the session:

```
abbrev c flexnet
```

after which `C DB0FHN-3` reads as `flexnet DB0FHN-3`.  The other
commands are always there by their own names, so switching the default
takes nothing away.  `HELP C` prints what the word stands for, as it
does for any abbreviation, and `?` lists `C` and `CONNECT` under
Abbreviations.

Two things have to be added to the language for this.  An abbreviation
cannot yet be defined at the prompt, so `abbrev` becomes a command there,
kept with the session's macros and shadowing what is beneath it as a
macro does.  And an abbreviation is matched whole, where `c*onnect`
today accepts every truncation from `C` to `CONNECT`; the definitions
name the two spellings people type, and `CO` through `CONNEC` are no
longer accepted.

## What changes for a user

`CONNECT port address VIA digis` and `CONNECT digits address` stop
working under the name `CONNECT`, because the word now stands for one
command.  The same calls are `AX25 address /port=2 /via=RELAY` and
`ROSE 3100617401 KZ2X-1`.  A caller with the habits of another node
program, where `C 2 W1AW` is an AX.25 call on port 2, gets NETROM's
usage line in answer.  This is the cost of the decision, and the first
open point is about it.

## What this deletes

`Target::parse` and its tests, the hand-written usage text and
diagnostics in `connect.rs`, and the `text` argument of `CONNECT`.  Each
command binds its arguments from its definition, as the other commands
of the node do.  `Target` stays as the three ways the node places a
call, with a fourth for FlexNet.

## Open points

1. The words: `AX25`, `NETROM`, `ROSE` and `FLEXNET`, or others, and
   whether any has a short form.
2. Whether the AX.25 command keeps the familiar order, `AX25 port
   address VIA digis`, in place of the qualifiers.  The language has no
   keyword such as `VIA` inside a command today; qualifiers are how it
   names an optional argument.  The definitions in the tree give `max`
   only to a parameter, so a qualifier that takes several stations, as
   `/via` does above, may be an addition to the language too.
3. What `CONNECT` stands for by default: `netrom`, as a bare name means
   today, or something the station's file chooses.
4. Whether a user's choice lasts beyond the session.  Macros belong to
   the session today, and an abbreviation defined at the prompt would
   too unless it is kept with the user's profile.
5. Whether another mechanism fits better than an abbreviation.  A
   system macro `def c*onnect to:station` whose body is `netrom [to]`
   keeps every truncation and can be defined again at the prompt today,
   but the definitions files hold no macros yet, and a macro has one
   signature where the four commands have four.  A bound command,
   `command "c*onnect" bind="netrom"`, also keeps the truncations, as
   `q*uit` is bound to `bye`, but it is fixed in the file and repeats
   the arguments of the command it is bound to, so it gives the user no
   way to switch.
6. `FLEXNET` to a destination the table does not have.  As stage 3 is
   built, such a call is placed the way any AX.25 call with no route is.
   The command could instead ask packetd for its FlexNet destinations
   first and say that FlexNet has no route.
7. The port in `AX25 /port`: a number, as `CONNECT` takes today, or the
   port's name.
