# KZ2X: a full station

KZ2X is a node with a radio on 2 m, a radio on the APRS channel, links
to other stations over the Internet, a conference and a dial-through
program.  stationd starts everything it consists of, so starting the
station is starting stationd.

| File | Read by | Holds |
|---|---|---|
| `station.kdl` | stationd, ubbnode | Who the station is: its callsigns, its routes and its services, and the programs stationd starts. |
| `timberwolf.kdl` | timberwolf | The two radios. |
| `packetd.kdl` | packetd | The modems, the ports and the protocols' timers. |
| `aprsd.kdl` | aprsd | The APRS beacon and gateway. |

The files go in `/etc/urf`, where the `programs` section of `station.kdl`
says they are.  The addresses `192.0.2.1` and `192.0.2.2` in that section
stand for the peers' own and have to be replaced.  An `axinetd` has one
UDP address and one modem socket, so there are three of them, one for
each of the modems that `packetd.kdl` reaches over the Internet.

`stationd --check /etc/urf/station.kdl` says what would run, with the
arguments of each program.

One systemd unit runs the station:

```ini
[Unit]
Description=KZ2X packet radio station
Wants=network-online.target
After=network-online.target

[Service]
ExecStart=/usr/local/bin/stationd /etc/urf/station.kdl
User=urf
SupplementaryGroups=audio dialout
AmbientCapabilities=CAP_NET_BIND_SERVICE
RuntimeDirectory=stationd timberwolf axinetd packetd packetd-control aprsd
StateDirectory=stationd
KillMode=mixed
TimeoutStopSec=3min
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

The other programs are installed beside stationd.  With `KillMode=mixed`
systemd sends SIGTERM to stationd alone, and stationd stops the programs
it started in the reverse of the order it started them in
([supervision](../../design/supervision.md)).  If stationd dies, systemd
kills whatever is left before it starts stationd again, so that there are
never two packetds.  A station that is stopped waits a minute for its
callers to finish, packetd may take half a minute to disconnect its
links, and stopping a program can take five seconds before stationd
kills it.  The limit of three minutes leaves time for all of it.
