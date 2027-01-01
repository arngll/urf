# packetd's control interface

**Approved to build on 24 December 2026, to be revised later.**  The
owner had not read the document in detail, and said: "the basic shape a
separate control channel and a client channel for user programs is
correct, and we can revise later."  The last section lists the places
where the text is Claude's reading of what was asked, none of which the
owner has confirmed one by one, so that each can still be struck or
changed.

This document says how packetd is configured and brought up: which
socket carries the requests that change the station, which carries the
clients' requests, and in what order packetd starts serving each.
[packet-api.md](packet-api.md) describes the interface; this document
gives the arrangement of the programs around it and the reasons.

## The problem

packetd serves every service of `packet.v1` on one socket.  A program
that can place a call can also replace the station's identity, add a
neighbor or remove a route, because nothing distinguishes the two kinds
of request but the name of the RPC.

packetd also starts its ports as soon as that socket is listening.  A
client that connects a moment later has missed whatever arrived in
between, and a neighbor that called in that moment was refused by a
station that would have answered a second later.

The third problem is what led here.  A NET/ROM node must know which
addresses are its own: a frame for one of them is delivered here and not
relayed, and a NODES broadcast that offers a route to one of them is
ignored.  packetd knew one such address, the node's, from the station's
identity.  lsockemud needs another, for the address of its `nr0`
interface, and the only request it could make was `Bind`.  Making every
bound NET/ROM address the station's own is wrong, because the programs
that place calls bind the callsign of the user they call for: a user
W1ABC who called the node W1ABC had the call delivered back to the
station they called from.

## What other systems do

None of the systems we looked at lets an application's bind create one
of the node's addresses.

* In Linux a NET/ROM address is the hardware address of a NET/ROM
  device, which `nrattach` sets.  `bind` fails with `EADDRNOTAVAIL` for
  an address no device has.  The route table refuses a route to a
  device's address, and a frame for a device's address is delivered
  locally.  The user's callsign is a second field of the socket address
  and has nothing to do with any device.
* JNOS has one node address, copied from the station's callsign when
  NET/ROM is attached.  A transport address is a pair of user and node.
  An outgoing connection takes its user from the session and its node
  from the interface.
* LinBPQ takes its node callsign and each application's callsign from
  its configuration, and ignores NODES entries for any of them.  A
  circuit records the user and the origin node separately.
* In XTI, and in sockets generally, `bind` selects one of the addresses
  the system was configured with, and a selector within it.  Binding an
  address the system does not have is an error.

In each of them, configuration gives the system its addresses, and
configuration is a privileged operation made through a different door
from the one applications use: `ifconfig` and `nrattach` in Linux, the
configuration file in LinBPQ and JNOS.

## Overview

packetd has two sockets.

The **control socket** carries the requests that change the station: its
identity, its neighbors and its routes, the two requests that bring
packetd up, and the one that takes its circuits and links down before it
is stopped.  It is a Unix-domain socket and cannot be anything else.
Whoever may connect to it may reconfigure the station, and the
permissions of the socket's file say who that is.

The **client socket** carries everything a client does: registering,
binding, listening, placing and answering calls, sending unconnected
packets and monitoring.  It also carries the requests that read the
station's configuration and statistics, since a node program shows them
to its users.  It carries none of the requests that change the station.

packetd comes up in three steps, and it takes the second and third only
when it is told to on the control socket:

1. When it starts, packetd listens on the control socket and nowhere
   else.  It sends no frame and receives none, and the client socket
   does not exist.
2. Told to serve its clients, packetd creates the client socket and
   serves it.
3. Told to start its ports, packetd begins to receive and send frames.

The program that configures the station decides when each step happens.
For a full station that program is stationd:

```
stationd                               packetd
                                       starts; listens on the control socket
connects to the control socket
Configure, NeighborAdd, RouteAdd  -->  holds the identity, neighbors, routes
ServeClients                      -->  creates and serves the client socket
connects to the client socket
Register, Bind, Listen            -->  holds stationd's endpoints
StartPorts                        -->  starts the ports
                                       the first frame arrives
```

The first frame arrives at a station that is configured and whose
services are already listening.

## The control socket

### Where it is

packetd's own configuration file names both sockets, one in its
`control` stanza and the other in its `clients` stanza:

```kdl
control {
    address unix "/run/packetd-control/control.sock"
}

clients {
    address unix "/run/packetd/client.sock"
}
```

The `control` stanza is required, and its address is a `unix` address;
any other kind is an error when the file is read.  The `clients` stanza
may be left out by a station that has no clients, and `ServeClients` is
then refused.

The `clients` stanza may name a second socket, on which packetd passes
file descriptors to its clients:

```kdl
clients {
    address unix "/run/packetd/client.sock"
    descriptors unix "/run/packetd/descriptors.sock"
}
```

A client that hands a ringing call to another program receives the new
program's connection there, as [packet-api.md](packet-api.md) describes
under "Handing a Call to Another Program".  Its address is a `unix`
address, because only a Unix-domain socket can carry a descriptor.
Without the `descriptors` line packetd serves its clients as before and
refuses `Hand` with `NO_DESCRIPTOR_SOCKET`.

packetd removes a socket file left by an earlier run before it binds,
as it does for the client socket now.

### Permissions

packetd creates its sockets with the permissions its umask gives, and
does not change their owner or mode.  The operator arranges who may
reach each one by the directory each is in, which is why the example
puts them in different directories.  The control socket's directory
admits the account that runs stationd and the operator's; the client
socket's directory admits the accounts that run clients.  The descriptor
socket belongs beside the client socket, since the same accounts use it.

### What it serves

Two services are served on the control socket.

`Control` is new.  It holds the requests that change the station, which
move out of `Station`, the two requests that bring packetd up, and the
one that disconnects everything before packetd is stopped:

| RPC | Kind | What it does |
|---|---|---|
| `Configure` | unary | Replaces the station's identity.  Unchanged from `Station.Configure`: the whole identity at once, a generation number in the reply, an expected generation in the request. |
| `NeighborAdd`, `NeighborRemove` | unary | Adds, replaces or removes a configured neighbor.  Unchanged. |
| `RouteAdd`, `RouteRemove` | unary | Adds or removes a ROSE route or a named ROSE node, or forgets a learned NET/ROM destination. |
| `ServeClients` | unary | Creates the client socket and serves it. |
| `StartPorts` | unary | Starts the ports. |
| `Quiesce` | unary | Disconnects every circuit and link, takes no more, and answers when they are down. |

`Station` keeps the requests that only read: `Configuration`,
`NeighborStat`, `RouteStat`, `Info`, `Ports` and `Objects`.  It is
served on both sockets, so a program that only administers the station
needs the control socket alone.

No service of the client socket (`Packet`, `Ax25`, `Netrom`, `Rose`,
`Arngll`) is served on the control socket, and `Control` is not served
on the client socket.  A request for a service on the socket that does
not serve it fails as any request for an unknown service does, with the
gRPC status `UNIMPLEMENTED`.

The requests of `Control`, and those of `Station`, act for no client and
hold nothing, so they need no client descriptor and a program does not
call `Register` to make them.  `Objects` gives the descriptors of the
asking client's own objects when the request carries a client
descriptor, and gives none when it does not.

### `ServeClients`

`ServeClients` takes nothing.  packetd binds the address its `clients`
stanza names and serves the client services and `Station` there.  If the
stanza names a descriptor socket, packetd binds that first, so that a
client which can register can also connect to it.  The reply says
whether the socket was already being served.

It can be sent before or after `Configure`, and before or after
`StartPorts`.  Sending it again has no effect.  It fails if the socket
cannot be bound, with the system's reason in the message, and it is
refused with `NOT_CONFIGURED` if packetd's file has no `clients`
stanza.

There is no request that stops serving clients.  Stopping packetd does.

### `StartPorts`

`StartPorts` takes nothing.  packetd starts every port in its
configuration file, and the reply says whether they were already
started.  Sending it again has no effect.

Before `StartPorts`, packetd transmits nothing, and discards any frame a
modem gives it; it does not queue them for later.  packetd connects to
its modems when it starts, as it does now, so that `Ports` can describe
the ports before they run, and so that a modem that cannot be reached is
reported early.  `StartPorts` does not wait for the modems: a port whose
modem is unreachable starts when the modem appears, as it does now.

It can be sent before `ServeClients`, or without it: a station that only
relays, and has no clients, starts its ports and never serves the client
socket.  It can be sent before `Configure`, which leaves a station with
no addresses on the air; it then answers nothing and relays nothing.

There is no request that stops the ports.  Stopping packetd does.

### `Quiesce`

A station that is going off the air should say so to the stations it is
connected to.  A far end that hears a DISC knows that the connection is
over.  One that hears nothing goes on sending until its retries run out,
and occupies the channel while it does.

`Quiesce` takes nothing.  From the moment packetd reads it, packetd
takes no more circuits and no more links.  A call that arrives is
refused as a call to an address with no endpoint bound is refused,
except on ROSE, where the call is cleared as out of order, so that a switch before
this one may try another route.  A call that is ringing is refused in
the same way, and its client is told that it was abandoned.  A client
that places a call is told that it failed because packetd is stopping.

packetd then disconnects what it has, from the top down.  The NET/ROM
circuits and the ROSE calls go first, because they need the links
beneath them, and the calls that this station only switches for others
are cleared on both sides.  The links follow.  Each circuit, call and
link is disconnected as it would be if its own client had asked: what
the client had written is sent and acknowledged first, and the far end's
answer is waited for.  The client is told that the circuit ended because
packetd was stopping.

The reply comes when the last link is down.  A far end that no longer
answers would hold it up for as long as the retries last, so packetd
gives the whole of it a limited time, the `disconnect_within` of the
`node` stanza in its own configuration file.  When that time is up,
packetd answers all the same, and the reply says how many links were
still up.  `Info` says what the limit is, so that the program that asks
knows how long to wait for the reply.  Sending the request again waits
for the same disconnects and does not begin the time again.

The ports keep running throughout, and the client socket is still
served.  Nothing makes packetd take calls again after `Quiesce` except
restarting it, so the request is sent only by a program that is about to
stop packetd.

packetd does the same when it is told to stop by SIGTERM or an
interrupt: it disconnects everything within the same time, and then
exits.  If `Quiesce` was sent first there is nothing left to disconnect,
or no time left to do it in, and it exits at once.  A second signal ends
the wait.

### What packetd reports

`Info` says whether the client socket is being served, whether the ports
have been started, and how long `Quiesce` takes at most.  A program that connects to the control socket
of a packetd that is already running reads these to learn what remains
to be done, though it does not need to, since both requests may be
repeated.

### Connections and restarts

Nothing that `Control` sets belongs to a connection.  The identity,
neighbors and routes outlive every connection, as packet-api.md says
now, and so do the two steps: if the program that sent them disconnects
or exits, packetd goes on serving its clients and its ports.

If packetd restarts, it is back at the first step with nothing
configured, and its control socket is the only one there.

Two programs may hold the control socket at once, such as stationd and
an operator's `packetctl`.  The generation number in `Configure` already
keeps one from replacing the other's identity without noticing.

## The station's addresses

### Where they come from

The station's addresses come from its identity and from nowhere else.

For NET/ROM they are the node's address and any further addresses the
identity lists.  The node's address is the one used on the node's links,
in its NODES broadcasts and as the origin of its own traffic, as now.
The further addresses are a list added to the NET/ROM part of the
identity; each is an address and nothing more.

For ROSE they are the X.121 addresses the identity gives its node, as
now.

packetd has the mechanism here and none of the policy.  It treats every
address on the list alike, does not know which program an address is for,
and never adds one because a program binds it.  Which addresses go on the
list is decided by whoever configures the node.  A station run by stationd
is configured by stationd, which works the list out from its own
configuration.  A node that runs packetd without stationd is configured by
its operator with `packetctl`, and the operator has to reserve each
address a program will use.

An address is reserved in the `reserve` stanza, which `station.kdl` and
`packetctl.kdl` share:

```kdl
reserve {
    address netrom "KZ2X-6"
    address rose "3100617002"
}
```

Each line makes one address the station's and says nothing else about it.
The stanza is for a program that the configuration does not describe: any
client of the packet API with an address of its own.  It is separate from
the `netrom` and `rose` stanzas so that those describe the node alone.  A
ROSE address may also be written as an `address` line of the `rose`
stanza, and the two add to the same list.  AX.25 has no line here.
Neither NET/ROM nor ROSE routes to an AX.25 address, so nothing has to be
known about one before a program binds it.  FlexNet routes to a range of
the SSIDs of one callsign, and the `flexnet` stanza gives that range.

The list has to hold an address whether or not a program is listening
there at the moment.  If it did not, an address would stop being the
station's whenever its program restarted, and packetd would take a
neighbor's route to it and relay its calls away.

Two programs cannot both answer at one address, so a configuration that
names an address in two places is refused when it is read, with both
places named.

Whether a frame is for this station, and whether a route offered by a
neighbor leads back here, are questions about the identity alone.
packetd delivers a NET/ROM frame here when its destination is one of the
station's addresses, and relays it otherwise.  It takes no route to one
of them, and drops any it holds when an identity makes the address the
station's.

### What `Bind` does

`Bind` selects among the station's addresses.

A NET/ROM endpoint that names an address must name one of the station's
NET/ROM addresses.  An endpoint that leaves the SSID open is accepted
when at least one of the station's addresses has its callsign.  A ROSE
endpoint must name one of the station's X.121 addresses.  A `Bind` that
names any other address is refused with a new reason,
`ADDRESS_NOT_AVAILABLE`, as `bind` is refused with `EADDRNOTAVAIL`.  A
`Bind` for a protocol that the identity does not configure is refused
with `NOT_CONFIGURED`, as now.

Which endpoints are bound, and whether anyone listens on them, decides
only who gets a call that is already known to be for this station.  A
call to one of the station's addresses at which no endpoint is bound is
refused: a NET/ROM call with a CONNECT ACK that has the choke flag, and
a ROSE call with a clear.  A call for an endpoint that is bound and not
yet listened on is not answered
([packet-api](packet-api.md), "Endpoints"), so that a
program that is starting does not turn a caller away, and the caller's
next attempt finds it listening.

If a later identity no longer gives the station an address, the
endpoints that name it are closed, and each one's `Listen` stream ends
with `ADDRESS_NOT_AVAILABLE`.  The circuits and calls of that protocol
end with `STOPPING`, as they do now whenever the NET/ROM or ROSE part of
the identity changes.

### Aliases

A NET/ROM endpoint still names the aliases that are advertised for its
address while its client listens, each with its quality.  The address is
the station's, and is configured.  An alias is a name for a service at
that address; it belongs to the program that provides the service and
lasts as long as that program listens.  In this respect an alias
resembles a port number more than an interface address.  The rules for
aliases in packet-api.md do not change.

### Users

The user of a NET/ROM call is not one of the station's addresses, and no
endpoint is bound to it.  A client that places a call gives the user
with the call, in the request that dials.

A client that only places NET/ROM calls binds an endpoint that names no
address.  Such an endpoint holds no name, so any number of clients may
have one, and it cannot listen.  A call placed from it originates at the
node's address.  A call placed from an endpoint that names one of the
station's addresses originates at that address.

A ROSE call names its user already, as the callsign beside the X.121
address, and does not change.

### AX.25 and ARNGLL

An AX.25 endpoint is not affected.  AX.25 has no node, and a station may
use any callsign it is entitled to on a channel, so an AX.25 name still
comes from `Bind`.  The identity's addresses for each port, and the
addresses a port repeats frames for, stay as they are.  ARNGLL endpoints
do not change either.

## What stays in packetd's own file

The ports, their modems, their timers, the broadcast intervals and the
limits stay in packetd's configuration file and are not sent over the
control socket.  They name no address.  packet-api.md already draws this
line, and compares them to a kernel's device drivers, which are
configured apart from `ifconfig` and `route`.

## The programs

### stationd

stationd configures the station, whether it started packetd itself
([supervision](../../stationd/design/supervision.md)) or something else
did.  Its `tnc` stanza names both sockets,
and the one on which packetd passes file descriptors:

```kdl
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
    descriptors unix "/run/packetd/descriptors.sock"
}
```

It connects to the control socket and sends the identity, neighbors and
routes from the station's configuration.  It sends `ServeClients`,
connects to the client socket, registers and opens its listeners, and
then sends `StartPorts`.

The NET/ROM addresses at which stationd's services listen are part of
the identity it sends.  stationd adds each service's NET/ROM address to
the identity's further addresses itself, and with them the address of each
NET/ROM interface in its `lsockemud` stanza.  The X.121 address of each
ROSE interface there joins those of the `rose` stanza.  The operator
therefore writes each address once.  A `reserve` line is needed only for
an address of a program that the configuration does not describe.
stationd's services do not listen at a reserved address or at one of
lsockemud's.

If packetd restarts, stationd loses both connections.  It connects to
the control socket again when it can and goes through the same steps.
If stationd restarts, it finds packetd already up.  It sends the same
identity, which changes nothing, and the two requests, which have no
effect, and binds its endpoints again as a new client.

If stationd cannot reach the control socket, it has no packet radio and
says so, as it does now when it cannot reach packetd.

### packetctl

packetctl is the control program for a station that runs packetd without
stationd, and for an operator's changes by hand.  Its `packetd` stanza
names the control socket in its `control` line, and it has no default
address on TCP.

`packetctl apply` sends the identity, neighbors and routes from its
file, as now.  A new command, `packetctl up`, sends `ServeClients` and
`StartPorts`.  If packetd's file has no `clients` stanza, as a
digipeater's need not, `up` says that no clients are served and starts
the ports all the same.  A station without stationd runs `packetctl apply` and
then `packetctl up` after packetd starts.  The commands that read
(`identity`, `neighbors`, `routes`, `ports`) use `Station` on the control
socket.
`packetctl monitor`, which prints the frames packetd sends and receives,
`packetctl test`, which tests whether a station answers, and `packetctl
query`, which asks a station what it can do, are clients like any other
and use the client socket.

### lsockemud

lsockemud is a client.  Its sockets, and the files it serves under
`/proc/net`, need only the client socket.  Its configuration is the
`lsockemud` stanza of the station's ([config](../../stationd/config.md)):

```kdl
lsockemud {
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

stationd starts lsockemud if the stanza is there, once packetd has the
identity, and gives it the stanza and both of packetd's sockets, which
stationd knows from `tnc` ([supervision](../../stationd/design/supervision.md)).

A program that changes a route or a neighbor through one of lsockemud's
sockets, with `SIOCADDRT`, `SIOCDELRT` and the like, is asking for a
change to the station.  lsockemud makes it on the control socket.  FPAC's
`fpad` sets ROSE routes this way.

The address of each of lsockemud's NET/ROM interfaces, and the X.121
address of each ROSE interface, has to be one of the station's.  stationd
adds them to the identity it sends, and lsockemud never sends
`Configure`.  A station whose configuration gives no identity leaves it to
`packetctl`, and the operator then reserves those addresses in
packetctl's file.  When lsockemud starts, it reads the identity with
`Configuration` and refuses to run if an interface's address is not the
station's, with an error that names the interface, the address and the
line to add.

### The other clients

ubbnode, aprsd, ipgated and kissemud use the client socket and do not
change.  Until packetd is told to serve its clients, the socket is not
there, and a client waits and tries again, as it does today when packetd
has not started.

### The test harness

The harness takes the place of stationd.  It starts packetd, configures
it on the control socket, sends `ServeClients`, lets the test open its
listeners, and then sends `StartPorts`.  Both sockets are files in the
test's temporary directory, and no test of packetd needs a TCP port.

## In packet-api.md

packet-api.md describes an interface and names no program or socket
file.  It has the following.

* "Technology Overview" says that the provider offers `Control` to
  whoever administers the station, apart from the services it offers its
  clients, and that a provider may not offer its client services until
  it is told to.
* The table of RPCs has `Configure`, `NeighborAdd`, `NeighborRemove`,
  `RouteAdd` and `RouteRemove` in `packet.v1.Control`, with
  `ServeClients` and `StartPorts`.
* "The Station" has a section on bringing the provider up, which gives
  the two requests and what the provider does before each.
* "Identity" says that the identity is the only source of the station's
  NET/ROM and ROSE addresses, and describes the NET/ROM part's further
  addresses.  Its first paragraph says that only an AX.25 or ARNGLL name
  may come from a client's `Bind`.
* "Endpoints" says what `Bind` requires of a NET/ROM and a ROSE name,
  and describes the NET/ROM endpoint that names no address.
* "Placing Calls" says that a NET/ROM call names its user, and where a
  call originates.
* "Clients" says that the requests of `Control` and `Station` need no
  client descriptor.
* "Errors" has `ADDRESS_NOT_AVAILABLE`.
* "Information and Statistics" has the two facts `Info` reports.

## What was considered

*Every bound NET/ROM address is the station's own.*  This was built
first and has not landed.  It makes a user's callsign one of the
station's addresses for as long as the user's call lasts, and it needed
an exception for endpoints that place calls.

*An address is the station's own while a client listens on it.*  This is
what packetd does now for delivery.  The station's addresses then change
as programs start and stop.  A program that binds an address and places
calls from it without listening gets no replies, and routes to the
address are accepted in the moments when nobody listens.

*One socket, with the changing requests refused to some clients.*  The
interface has no notion of who a client is, by design: a connection does
not identify a client.  Giving it one would put credentials in every
request.  A second socket uses the file system's permissions, which
already exist.

*packetd reads the identity from its own file and starts by itself.*
This removes the race at startup only if packetd also waits for its
clients, and it cannot know which clients to wait for.  The program that
starts the services knows when they are ready.

*Requests to add and remove one address at a time.*  `Configure`
replaces the identity as a whole, and one program sends it.  Requests
for single addresses would let lsockemud add its own, but would also
give the station two programs that each own part of its identity, and a
question of what happens to an address when the program that added it
exits.

## Points to confirm

Each of these is my reading or my choice.  Strike or change any of them.

1. **What goes over the control socket.**  The identity, neighbors and
   routes, as stationd sends today.  Ports, modems and timers stay in
   packetd's own file.  The other reading of "configures packetd over
   the control socket" is that everything goes over it and packetd's
   file holds only the control socket's path.
2. **`StartPorts` is a request on the control socket.**  "Tells packetd
   to start serving connections on the network" could instead mean that
   opening `Listen` on the client socket is what starts them, with no
   request of its own.
3. **The client socket may still be TCP.**  The `clients` stanza
   accepts a `tcp` address, for a client on another machine.  Every
   example and default uses `unix`.  The alternative is to make it
   Unix-domain only, like the control socket.
4. **The names**: the service `Control`; the requests `ServeClients` and
   `StartPorts`; the reason `ADDRESS_NOT_AVAILABLE`; the stanza
   `control`; the stanza `reserve`; the command `packetctl up`.
5. **No way back.**  Nothing stops the ports or the client socket except
   stopping packetd, and nothing makes it take calls again after
   `Quiesce`.
6. **Aliases stay with the listener** and are not configured through the
   control socket.
7. **lsockemud changes routes through the control socket**, which
   stationd gives it.  It never adds an address.
8. **An endpoint is closed when its address is taken away** by a later
   identity, and its `Listen` ends with `ADDRESS_NOT_AVAILABLE`.
9. **Socket permissions are the operator's**, set by directory.  packetd
   sets no mode or owner.
10. **Not in this design**: moving the other programs' gRPC (timberwolf's
    modem interface, aprsd, kissemud, the weather and GPS feeds) from
    TCP on localhost to Unix-domain sockets.  That is its own work
    (urf-knn.66) and needs no design beyond the rule.
