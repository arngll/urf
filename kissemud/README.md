# kissemud

kissemud emulates a hardware TNC, for software that expects to find one
on a serial port.  It presents a TNC2 command-mode interface on a
pseudo-terminal, and places its calls through the session interface of
[packetd](../packetd), the daemon that implements the packet protocols.
Typing `C W1AW` at the TNC, for example, makes an AX.25 call from the
TNC's `MYCALL`.  The emulated TNC does not answer calls: a station that
calls `MYCALL` is not connected to it.

kissemud speaks packetd's gRPC interface, `packet.v1`, directly, and
needs nothing from stationd, the station daemon.

## Running

```sh
kissemud kissemud.kdl
```

The configuration is a KDL document:

```kdl
daemon {
    address unix "/run/packetd/sessions.sock"
}
tnc_emu_port {
    id "N7LEM-7"
    pty_path "/run/kissemud/tnc0"
    port "vhf"
    streams 4
}
```

`daemon.address` is the address that packetd's own configuration gives
as `sessions.address`, either `unix "/path"` or
`url "http://host:port"`.

There is one `tnc_emu_port` block for each TNC.  `id`, `pty_path` and
`port` are required:

* `id` is the station the TNC identifies as.
* `pty_path` is where the PTY is presented.  It is a symlink to the
  slave device.
* `port` is the packetd port that the TNC is on.  The TNC places its
  calls, sends UNPROTO frames and monitors on that one port.
* `streams` is how many channels the TNC offers (1 to 26, default 1).
* `enabled #false` keeps a block in the file without starting its TNC.
* `mode` chooses the TNC's front end: `tnc2` (the default) is TNC2
  command mode, and `wa8ded` is WA8DED host mode, as LinBPQ's emulator
  and the WA8DED host-mode documentation describe it.

A `tnc2` TNC leaves converse mode on Ctrl-C or `|`.  In transparent mode
both are data, so the way out is the one a TNC2 has: send nothing for a
second, then three Ctrl-C, then nothing for another second.  The far
station receives the three characters too.  The TNC also returns to
command mode when the call on the selected stream ends.  A call that is
answered or ends on another stream leaves the mode alone.

With more than one stream, output that comes from another stream than the
output before it starts with `|` and the letter of its stream, as in
`|B*** CONNECTED to W1AW`.

A `wa8ded` TNC starts in terminal mode and enters host mode on
`ESC JHOST1`.  The radio parameters (`@ E F K N O P Q R T U W X Z`)
belong to packetd rather than to the TNC, so host mode answers them with
`INVALID COMMAND`.  It answers `Y` the same way, since the TNC takes no
calls.

A TNC2 gives packetd its `PACLEN` with each call it places.  packetd
then sends what the program writes on that stream in packets of that
length, and the call keeps the `PACLEN` it was placed with.  The data of
UNPROTO frames is also split at `PACLEN`.  Host mode gives packetd no
paclen, so its calls use packetd's own.

For a channel with a call on it, host mode's `L` command reports the
number of frames packetd has not sent, the number the far end has not
acknowledged, and the number packetd has sent again since the call
connected.  A WA8DED TNC gives the tries of the current frame in the
last place, which packetd does not report.

If packetd refuses to monitor or to send an UNPROTO frame, the program
is told.  In TNC2 command mode it sees `*** MONITOR FAILED: ` or
`*** UNPROTO FAILED: ` followed by packetd's reason.  In host mode it
gets an error reply to the `M` command or to the data on channel 0.
packetd refuses an UNPROTO frame whose `MYCALL` is held by another
program attached to packetd.

A monitored frame is decoded with the modulus that packetd reports for
its link, or as modulo 8 if packetd reports none.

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
