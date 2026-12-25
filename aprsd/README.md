# aprsd

aprsd provides APRS for a station that runs [packetd](../packetd), the
daemon that implements the packet protocols.  It hears the UI frames
that packetd reports over its session interface, keeps the station
database, gates to and from APRS-IS, beacons, and sends and acknowledges
messages.

aprsd serves what it has heard over a small gRPC service of its own,
`api/aprs`.  [ubbnode](../ubbnode), the node and BBS program, uses it
for the node's APRS pages and commands, through
`aprsd_client::Client`.

aprsd speaks packetd's gRPC interface, `packet.v1`, directly, and needs
nothing from stationd, the station daemon.  The igate (`src/igate.rs`
and the modules around it) is sans-IO.

## Running

```sh
aprsd aprsd.kdl
```

The configuration is a KDL document:

```kdl
daemon {
    address unix "/run/packetd/sessions.sock"
}
serve {
    address unix "/run/aprsd/aprs.sock"
}
aprs {
    id "N7LEM-9"
    dest "APBPQR"
    ports "vhf" "uhf"
    position 47.6 -122.3
    beacon {
        interval "30m"
        path "WIDE1-1" "WIDE2-1"
        symbol "/" "#"
        phg "5130"
        status "N7LEM packet node"
    }
    igate {
        address tcp "noam.aprs2.net" 14580
        passcode 15504
        filter "m/50"
        path "WIDE2-1"
    }
    gps {
        address tcp "127.0.0.1" 10110
    }
    weather {
        address unix "/run/weather/weather.sock"
        interval "10m"
    }
    object "LEMFEST" {
        position 47.6 -122.3
        symbol "/" "E"
        comment "Hamfest, Saturday"
        interval "10m"
    }
}
```

`daemon.address` is the address that packetd's own configuration gives
as `sessions.address`.  When aprsd starts, it waits for packetd by
asking for its ports until packetd answers.  If packetd later ends the
stream of frames that aprsd hears, or goes away, as it does when it is
restarted, aprsd subscribes again.  It retries after 100 ms, doubling
the wait to at most 30 s, and starts over from 100 ms once packetd
answers.

`serve.address` is where ubbnode reaches aprsd: a Unix socket when both
run on one host, or `tcp "host" port` when ubbnode runs on another.

These keys of the `aprs` block describe the station:

* `id` is the station that aprsd transmits as.
* `dest` is the tocall (default `APBPQR`).
* `ports` lists the packetd ports that aprsd hears and sends on.  If it
  names none, aprsd uses every port.
* `rx_only #true` makes aprsd transmit nothing and originate nothing.  It
  still gates the packets that it hears to APRS-IS, but it refuses to
  send a message for an operator.
* `max_stations` (default 5000) limits the size of the database.
* `position` is required if there is a `beacon` block, unless there is
  also a `gps` block.
* `beacon.path` lists up to eight digipeaters for the packets of this
  station's own: beacons, objects, weather, messages, acknowledgments
  and answers to queries.  The default is `WIDE1-1` and `WIDE2-1`, and
  a `path` with nothing after it sends them direct, as leaving out the
  `beacon` block does.  The copies that aprsd sends to APRS-IS have
  `TCPIP*` as their path instead.
* `igate.path` lists the digipeaters for packets that aprsd gates from
  APRS-IS to a port.  Without it they go out direct.
* `igate.passcode` must be the passcode for `id`.  Without one, the
  uplink is receive-only.

An APRS-IS server sends a comment line about every twenty seconds when it
has nothing else to send.  aprsd takes a connection on which no line has
arrived for two minutes for dead, whatever it has sent itself in that
time.  It gives a server the same two minutes to accept a connection and
answer the login.  In either case it logs the silence and connects again,
as it does when the server closes the connection.  It waits from 5 to 10
seconds before the first attempt, and longer after each one that fails,
up to at most 10 minutes.

aprsd does not digipeat, and refuses a `digipeat` block, because
packetd's ports do that.  packetd's configuration sets it with
`digipeat-trace` and `digipeat-flood`, and the station identity that
packetd is given names further aliases with `digipeat`.

Each `object "NAME"` block is an APRS object that the station beacons,
both to APRS-IS and on its ports, when aprsd starts and then every
`interval` (default `"30m"`).  The name is 1 to 9 printable characters.
A `position` and a `symbol` are required, and `comment` is optional.  A
`symbol` is a table, which is `/`, `\` or an overlay `0`-`9` or `A`-`Z`,
and a printable code.

When a sysop gives the command `APRS OBJECT KILL NAME` at the node,
aprsd sends the object once more, marked as killed, and then stops
beaconing it.  The name must match exactly, including its case.
`killed_objects` names a file in which aprsd records each kill, one name
to a line.  An object named in that file stays killed when aprsd starts
again; without the file, a kill lasts only until aprsd restarts.

`weather.address` is a weather server that speaks `api/weather`,
either `unix "/path"` or `url "http://host:port"`.  aprsd asks it for
the conditions every `interval` (default `"30m"`) and beacons them, with
`position` if there is one and as a positionless report if not.  It also
asks the server when it has to answer `?WX?`.  Without a `weather` block
there is no APRS weather, and a `weather` block without an `address` is
refused.

`gps.address` is a TCP source of NMEA sentences, such as BlueNMEA or
gpsd's NMEA output relayed to a port.  aprsd reads the RMC and GGA
sentences and beacons the position of the fix with its course and speed.
With `gps`, `beacon` needs no `position`, and sends nothing until the
first fix.

The feed must send a sentence at least once every `fast_rate` (below),
because that is how often aprsd may need a new position.  Any sentence
counts, so a receiver that has no fix yet is not taken for a dead one.
When nothing has arrived for that long, aprsd logs it and connects again,
as it does when the feed closes the connection.

With `gps`, aprsd also uses smart beaconing in place of
`beacon.interval`.  At `fast_speed` (60 knots) and above it beacons
every `fast_rate` (default `"1m"`), and at `slow_speed` (2 knots) and
below, every `slow_rate` (`"30m"`).  Between the two speeds the interval
is in proportion.  aprsd also beacons once `turn_time` (`"15s"`) has
passed after a turn of more than a threshold, which in degrees is
`turn_min` (20) plus `turn_slope` (240) divided by the speed.

## Building and testing

The tools are in the workspace's `tools/` directory, and are run from
the top of the workspace.  They emit JSON and exit 0 when clean, 2 when
blocked.

```sh
tools/check.sh          # compile
tools/test.sh           # build and test
tools/verify-build.sh   # format, clippy, doc, test: run before every commit
tools/interop.sh        # build packetd and run the live test against it
```

## License

ISC.  See `LICENSE`.
