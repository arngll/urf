# KZ2X: a full station

KZ2X is a node with a radio on 2 m, a radio on the APRS channel, links
to other stations over the Internet, a conference and a dial-through
program.  stationd starts everything it consists of, so starting the
station is starting stationd.

| File | Read by | Holds |
|---|---|---|
| `station.kdl` | stationd, ubbnode | Who the station is: its callsigns, its routes and its services, and the programs stationd starts. |
| `timberwolf.kdl` | timberwolf | The two radios. |
| `axinetd.kdl` | axinetd | The stations reached over the Internet, and where each is. |
| `packetd.kdl` | packetd | The modems, the ports and the protocols' timers. |
| `aprsd.kdl` | aprsd | The APRS beacon and gateway. |

The files go in `/etc/urf`, where the `programs` section of `station.kdl`
says they are.  The addresses from `192.0.2.1` to `192.0.2.5` in
`axinetd.kdl` stand for the stations' own and have to be replaced, by an
address or by a DNS name, which `axinetd` looks up.

The station runs without writing in `/etc/urf`, which can therefore belong
to root.  The web interface shows `station.kdl` to the sysop, and the
operator changes it by editing the file as root and restarting the station.
What stationd and its services write is in the two directories that
`station.kdl` names.  The databases, the SSH host key and the log of the
sessions, `ubbnode.log`, are in `/var/lib/stationd`, and the sockets are in
`/run/stationd/sockets`.  systemd makes `/var/lib/stationd` and
`/run/stationd` for the station's user, as the unit below asks.

The programs are in two directories.  stationd and the daemons it starts
are in `/usr/local/sbin`.  The programs that are started for a
connection, a session or a call are in `/usr/local/libexec/urf`, which
`station.kdl` names as `libexec`, and `axpad`, the station's own
dial-through program, is installed there with them.  That directory is
not in `PATH`, since `ssh`, `telnet` and `ftp` there are the station's
servers ([install-layout](../../design/install-layout.md)).

Each channel in `timberwolf.kdl` has a `device`, which names the sound
card of its radio.  ALSA knows a card by an id and by a number, and
timberwolf accepts either: `hw:CARD=Device,DEV=0` and `hw:CARD=1,DEV=0`
are the same device if the card with the id `Device` has the number 1.
The kernel numbers the cards in the order it finds them, so the number
of a USB card can change from one boot to the next.  The id is made from
the card's name, and it survives a reboot as long as no other card has
the same name, which is why the file uses it.
`timberwolf --list-devices` prints the names to use.

The two DigiRigs do have the same name.  The kernel gives the id
`Device` to the one it finds first and `Device_1` to the other, so the
two ids can change places when the machine starts.  A udev rule that sets
the `id` attribute of each card according to the USB port it is plugged
into gives each an id that stays its own.

The five stations reached over the Internet share one channel of
`axinetd`, `inet`, and so one port in `packetd.kdl`, as stations on one
frequency share a radio's.  KA5D-7, HB1BBS, KY2D and N3HYM are reached by
AXUDP and KW1U over TCP.  Each has a `route` in `axinetd.kdl` named for
it, by which `axinetd` sends it the frames that are for it and sends them
to no other host.  The channel's `broadcast` line names the two
destinations whose UI frames go to all five: `NODES`, which NET/ROM's
routing broadcasts are sent to, and `QST`, which ARP requests are sent
to.  A sixth station takes a `route` there and, if it is a NET/ROM
neighbor, one in `station.kdl`, and nothing in `packetd.kdl`.  The channel
`loopback` is apart from them because a frame sent on it comes back.  Its
one route is named `KZ2X`, so a frame has to be for KZ2X, with any SSID,
to be sent there.

`stationd --check /etc/urf/station.kdl` says what would run, with the
arguments of each program.  It also gives the path of every program the
station would start, and fails if one of them is missing or cannot be
executed.

One systemd unit runs the station:

```ini
[Unit]
Description=KZ2X packet radio station
Wants=network-online.target
After=network-online.target

[Service]
ExecStart=/usr/local/sbin/stationd /etc/urf/station.kdl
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

With `KillMode=mixed` systemd sends SIGTERM to stationd alone, and
stationd stops the programs it started in the reverse of the order it
started them in ([supervision](../../design/supervision.md)).  If
stationd dies, systemd kills whatever is left before it starts stationd
again, so that there are never two packetds.  A station that is stopped
waits a minute for its callers to finish, packetd may take half a minute
to disconnect its links, and stopping a program can take five seconds,
or 25 for the modem, before stationd kills it.  The limit of three
minutes leaves time for all of it.
