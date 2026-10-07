# uaprsd

APRS for a station that runs [ukza](../ukza): uaprsd hears the UI
frames the engine reports over its session interface, keeps the
station database, digipeats, gates to and from APRS-IS, beacons, and
sends and acknowledges messages.  It serves what it has heard to
[noded](../usrv) over a small gRPC service of its own, `aprs.proto`,
for the node's APRS pages and commands; `uaprsd::client::Client` is
noded's side of it.

It speaks the `usession` protocol directly; it needs nothing of usrv.
The engine (`src/engine.rs` and the modules around it) is sans-IO and
is the one that lived in usrv.

## Running

```sh
uaprsd uaprsd.kdl
```

```kdl
daemon {
    address unix "/run/ukza/sessions.sock"
}
serve {
    address tcp "127.0.0.1" 60053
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
        address url "http://127.0.0.1:50071"
        interval "10m"
    }
    object "LEMFEST" {
        position 47.6 -122.3
        symbol "/" "E"
        comment "Hamfest, Saturday"
        interval "10m"
    }
    digipeat {
        alias "RELAY" "N7LEM-1"
        cross "vhf" "vhf" "uhf"
        trace "WIDE" hops=7
        flood "TEMP" hops=2
    }
}
```

`daemon.address` is ukza's `sessions.address`.  `serve.address` is
where noded reaches this daemon.  Under `aprs`: `id` is the station
APRS transmits as; `dest` the tocall (default `APBPQR`); `ports` the
engine ports it hears and sends on, every port when none are named;
`rx_only #true` sends nothing; `max_stations` (default 5000) bounds
the database; `position` is needed by `beacon`, unless there is a `gps`; `igate.passcode` must
be the passcode for `id`, and without one the uplink is receive-only;
`digipeat.trace` and `digipeat.flood` name the aliases digipeated and
their hop limits; `digipeat.alias` names callsigns digipeated by exact
match; `digipeat.cross` names a port and the ports what is digipeated
from it goes out on, which leave that port out unless they name it.
A port with no `cross` entry digipeats onto itself.  Each `object "NAME"`
is an APRS object the station beacons, to APRS-IS and on its ports,
from when it starts and then every `interval` (default `"30m"`): its
name is 1 to 9 printable characters, and it needs a `position` and a
`symbol`; `comment` is optional.  A sysop's `APRS OBJECT KILL NAME` at
the node sends the object once as killed and beacons it no more; the
name is matched exactly, case and all.  `killed_objects` names a file
each kill is written to, one name a line, and an object it names stays
killed when aprsd starts again; without it a kill lasts until then.
`weather.address` is a weather server, `unix "/path"` or `url
"http://host:port"`, speaking `proto/weather`; aprsd asks it for the
conditions every `interval` (default `"30m"`) and beacons them, with
`position` when there is one and positionless when not, and asks it
again to answer `?WX?`.  With no `weather` block there is no APRS
weather, and a `weather` block without an `address` is refused.
`gps.address` is a TCP source of NMEA sentences, such as BlueNMEA or
gpsd's NMEA output relayed to a port; aprsd reads the RMC and GGA
sentences, beacons the fix's position with its course and speed, and
beacons by smart beaconing, in place of `beacon.interval`: every
`fast_rate` (default `"1m"`) at `fast_speed` knots (60) and above,
every `slow_rate` (`"30m"`) at `slow_speed` (2) and below, and between
the two in proportion, and once `turn_time` (`"15s"`) has passed after
a turn of more than `turn_min` (20) plus `turn_slope` (240) divided by
the speed, in degrees.  With `gps`, `beacon` needs no `position`, and
sends nothing until the first fix.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
tools/check.sh          # compile
tools/test.sh           # build and test
tools/verify-build.sh   # format, clippy, doc, test: run before every commit
tools/interop.sh        # build ukza and run the live test against it
```

## License

MIT.  See `LICENSE`.
