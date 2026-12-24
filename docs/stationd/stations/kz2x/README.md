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
says they are.  The addresses from `192.0.2.1` to `192.0.2.5` in that
section stand for the peers' own and have to be replaced, by an address
or by a host name, which `axinetd` looks up.  An `axinetd`
has one UDP address and one modem socket, so there are three of them, one
for each of the modems that `packetd.kdl` reaches over the Internet.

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

Each channel of an `axinetd` has one peer.  The four stations reached by
AXUDP, KA5D-7, HB1BBS, KY2D and N3HYM, therefore each have a channel of
the first `axinetd` and a port of their own in `packetd.kdl`, both named
for the station.  The four channels share one UDP address, and `axinetd`
tells the stations apart by the address a datagram comes from.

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
