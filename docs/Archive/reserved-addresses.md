# Addresses the station holds for other programs

**Status: approved by the owner on 24 December 2026, and built.**  What it
settles is now described in `control-socket.md` ("The station's
addresses"), `docs/stationd/config.md`, `docs/packetd/packetctl.md` and
`docs/lsockemud/design/linux-sockets.md`.  This file is the record of the
decision.

## The problem

packetd decides two things from the station's identity alone: whether a
NET/ROM or ROSE call is for this station or is to be relayed, and
whether a route a neighbor offers leads back here.  So the identity has
to name every address that is the station's, whether or not a program is
listening there at the moment.  If it did not, an address would stop
being the station's whenever its program restarted, and packetd would
take a neighbor's route to it and relay its calls away.

stationd already added the addresses of its own services to the identity,
those that have an `address netrom` line.  For a program stationd knew
nothing about, the operator wrote an `own_address` line in the `netrom`
block.  That line had three faults.  Its name said nothing about what it
was for.  It sat in the block that describes the node, though it described
some other program.  And for lsockemud, the one program that needed it,
the same address was written a second time in lsockemud's own file, and
lsockemud refused to start when the two disagreed.

## Mechanism and policy

packetd has the mechanism and none of the policy.  Its identity holds a
list of the station's addresses, and it treats every address on the list
alike: it does not know which program an address is for, and binding an
address never puts it on the list.

Which addresses go on the list is decided by whoever configures the
node.  A station run by stationd is configured by stationd, which works
the list out from the stanzas of `station.kdl`.  A node that runs
packetd without stationd is configured by its operator, who has to
reserve each address a program will use, in `packetctl.kdl`.  Nothing
does it for them.

## The decision

The `own_address` line went.  Two things replaced it.

### `lsockemud` is a stanza of the station's configuration

A station that runs lsockemud has stationd start it, and describes it in
`station.kdl`, as it describes its other services:

```kdl
lsockemud {
    socket "/run/urf/lsockemud/lsockemud.sock"
    interface "ax0" {
        ax25 {
            port "vhf0"
            id "KZ2X-1"
        }
    }
    interface "nr0" {
        netrom {
            id "KZ2X-5"
            alias "KZLNX"
        }
    }
    interface "rose0" {
        rose {
            address "3100617001"
        }
    }
    user 1000 "KZ2X"
}
```

The stanza is lsockemud's whole configuration, in the grammar its own
file had, without the `daemon` block: stationd knows where packetd is
from `tnc`.  stationd starts lsockemud because the stanza is there,
and gives it the stanza and packetd's sockets, as it does for the
services it starts.  The `programs.lsockemud` line went, and so did
lsockemud's own configuration file: lsockemud is a program that stationd
starts, and is not run without it.

Before it configures packetd, stationd adds the address of each
`netrom` interface and each `rose` interface to the identity it sends.
Each address is therefore written once, and lsockemud is started only
after packetd has it.

### `reserve` holds an address for a program the configuration does not describe

The identity part of a configuration (`station.kdl` and `packetctl.kdl`
share it) has a `reserve` stanza:

```kdl
reserve {
    address netrom "KZ2X-6"
    address rose "3100617002"
}
```

Each line makes one address the station's and says nothing else about
it.  packetd answers for a reserved address as for any of the station's:
a program may bind it, no route to it is taken from a neighbor, and a
call to it while nothing is bound is refused.

`reserve` is for a program the configuration has no stanza for: any
client of the packet API with an address of its own, whether the station
is run by stationd or is packetd alone, given its identity by
`packetctl`.

AX.25 has no line here.  Neither NET/ROM nor ROSE routes to an AX.25
address, so nothing has to be known about one before a program binds it.
The one exception is the FlexNet node, to which FlexNet routes a range of
the SSIDs of one callsign.  The `flexnet` block gives that range, so it
needs no line here either.  A program may bind an AX.25 endpoint at an
address in the range.

A ROSE address may also be written as an `address` line of the `rose`
block, which lists the X.121 addresses the node answers for.  The two
places add to the same list.  `reserve` is the one to use for an address
that belongs to another program, so that the `rose` block describes the
node alone.

## The names

The node's own address is `id` everywhere, and the station's further
addresses are `addresses` everywhere.  An address is a callsign with an
SSID, and is never called a callsign.

| | Configuration | API (`Node`) | Code |
|---|---|---|---|
| The node's own address | `netrom { id }` | `id` | `id` |
| The node's alias | `netrom { alias }` in `packetctl.kdl`; the `address netrom` line of `services.node` in `station.kdl` | `alias` | `alias` |
| The station's further NET/ROM addresses | not written as a list: they are the addresses of the services that have an `address netrom` line, lsockemud's `netrom` interfaces and the `address netrom` lines of `reserve` | `addresses` | `addresses` |
| The FlexNet node's own address, and the range that begins there | `flexnet { id; highest_ssid }` | `addresses`, with `lowest` and `highest_ssid` | `addresses` |

The `netrom` block is `id` and `route`, and in `packetctl.kdl` also
`alias`.

## What stationd sends packetd

The NET/ROM part of the identity has the node's `id` and `alias`, and as
its `addresses` the union of three sources: the address of every service
that has an `address netrom` line, every `netrom` interface of the
`lsockemud` stanza, and every `address netrom` line of `reserve`.  The
ROSE part has the `rose` block's addresses, the `rose` interfaces of the
`lsockemud` stanza and the `address rose` lines of `reserve`.  The
FlexNet part has the range and the neighbors of the `flexnet` block.  An
address named in two of the sources is refused when the configuration is
read, with both places named, because two programs cannot both answer at
it.

`packetctl` sends the same from `packetctl.kdl`, where the only sources
are the `netrom`, `rose` and `flexnet` blocks and `reserve`.

## Settled by the owner, 24 December 2026

The `lsockemud` stanza is lsockemud's whole configuration, as written
above.  A `reserve` line has `address` first, the order a service block
uses.  The live tests of lsockemud and librax25 start lsockemud as
stationd does, with its stanza and packetd's sockets, and none is
removed or weakened.  The alias of a `netrom` interface is advertised
while a program listens there, as now.
