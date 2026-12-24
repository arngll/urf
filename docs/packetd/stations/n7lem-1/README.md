# N7LEM-1: a digipeater with no node

N7LEM-1 repeats on 2 m and does nothing else.  It runs no session
daemon and no application, only packetd and the modem.  It has no
NET/ROM, ROSE or ARNGLL identity, so packetd sends no NODES and
answers no calls.  It repeats frames addressed through `N7LEM-1`,
`RELAY` or `WIDE1-1`, and traces `WIDEn-N` for two hops.

| File | Read by | Holds |
|---|---|---|
| `packetd.kdl` | packetd | The modem and the port: what the stack is. |
| `packetctl.kdl` | packetctl | The port's callsign and the aliases it repeats for: who the station is. |

It starts in this order:

1. timberwolf, the modem.
2. `packetd packetd.kdl`.
3. `packetctl --config packetctl.kdl apply`, which sends packetd the
   identity and exits.
4. `packetctl --config packetctl.kdl up`, which tells packetd to serve
   its clients and start its port.  Until it runs, packetd hears and
   repeats nothing.

[packetctl.md](../../packetctl.md) describes a station with no node.
