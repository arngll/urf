# kissemud

A TNC where there is none.  kissemud presents a TNC2 command-mode
interface on a pseudo-terminal, for software that expects a hardware
TNC on a serial port, and places its calls through [packetd](../packetd)'s
session interface: `C W1AW` at the TNC is an AX.25 call from the
TNC's `MYCALL`.  It answers no call: a station calling `MYCALL` is
not connected to the TNC.

It speaks the `usession` protocol directly; it needs nothing of stationd.

## Running

```sh
kissemud kissemud.kdl
```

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

`daemon.address` is packetd's `sessions.address`: `unix "/path"`, or
`url "http://host:port"`.  One `tnc_emu_port` per TNC: `id` is the
station it identifies as, `pty_path` where the PTY is presented (a
symlink to the slave device), `port` packetd's port it is on,
`streams` how many channels it offers (1 to 26, default 1), and
`enabled #false` keeps a block without starting it.  `id`, `pty_path` and `port` are required.  The TNC places its
calls, sends UNPROTO frames and monitors on that one port.

`mode` chooses the TNC's front end: `tnc2` (the default), TNC2
command mode, or `wa8ded`, WA8DED host mode as LinBPQ's emulator and
the WA8DED host-mode documentation describe it.  A `wa8ded` TNC
starts in terminal mode and enters host mode on `ESC JHOST1`.  The
radio parameters (`@ E F K N O P Q R T U W X Z`) are packetd's,
not the TNC's: host mode answers them with `INVALID COMMAND`, and
`Y` too, since the TNC takes no calls.

A TNC2 gives packetd its `PACLEN` with each call it places, and what
the program sends on that stream goes out in packets of the paclen the
circuit was set up with, as UNPROTO frames go out cut to `PACLEN`.  A
call keeps the `PACLEN` it was placed with.  Host mode names none, and
its calls have packetd's own paclen.

Host mode's `L` reports, for a channel with a call on it, the frames
packetd has not sent, those the far end has not acknowledged,
and the link's tries, as packetd counts them.

A monitor or an UNPROTO frame packetd refuses is told to the
program: in TNC2 command mode as `*** MONITOR FAILED: ` or
`*** UNPROTO FAILED: ` and packetd's reason, in host mode as the
error reply to the `M` command or to the data on channel 0.
packetd refuses an UNPROTO frame from a `MYCALL` that another program
attached to it holds.  A
monitored frame is read under the modulus packetd says its link
numbers by, and as modulo 8 where it says none.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
tools/check.sh          # compile
tools/test.sh           # build and test
tools/verify-build.sh   # format, clippy, doc, test: run before every commit
tools/interop.sh        # build packetd and run the live test against it
```

## License

MIT.  See `LICENSE`.
