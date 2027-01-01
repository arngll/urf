# An ABOR sent with the Telnet signals that RFC 959 recommends ends the session

**Version:** libunftp 0.27.2,
`src/server/controlchan/line_parser/parser.rs`, `normalize`, and
`src/server/controlchan/control_loop.rs`, `handle_control_channel_error`.

## What happens

RFC 959 recommends that a client which wants the server's attention during
a transfer sends the Telnet "Interrupt Process" signal, then the Telnet
"Synch" signal, and then the command, such as `ABOR` or `STAT` (section 4.1.3,
just before section 4.2).  On the wire that is

```
FF F4 FF F2 'A' 'B' 'O' 'R' CR LF
```

with the `F2` sent as TCP urgent data.  libunftp takes the four octets for
the beginning of the command's name.  They are not UTF-8, so the line is a
`Utf8Error`, and the server answers

```
500 Invalid UTF8 in command
```

and closes the control connection.

If the server's socket does not keep urgent data in line, which is the
default, the `F2` is missing from what libunftp reads and the rest has the
same effect.

## How to reproduce

Connect to a server and send the ten octets above, with or without the
urgent flag.  The greeting is followed by the 500 reply and the end of the
connection.  A login is not needed.

## Why it matters

RFC 959 says of `ABOR` that the control connection is not to be closed by
the server.  A client that follows the recommendation and cancels one
transfer loses its session instead.  The RFC also says that a server to
which the signals mean nothing should not be affected by them: "the actions
listed above should have no unusual effect."

## Proposal

Remove Telnet commands from a line in `FtpCodec::decode`, before the line is
parsed: `FF` followed by `FB`, `FC`, `FD` or `FE` and an option (three octets),
and `FF` followed by any other octet but `FF` (two octets).  A doubled `FF` is
the Telnet escape for one `FF` and becomes one.

Where the socket does not keep urgent data in line, the `FF` ahead of the
mark is left without its second octet and would take the `A` of `ABOR` with
it.  Setting `SO_OOBINLINE` on the control connection avoids that.  We set
it on the connection that we give to `Server::service`, so the change to the
codec alone would be enough for us.

Apart from that, a line with octets that are not UTF-8 need not end the
session: a 500 reply and the next line would do, as for an unknown command.

I am happy to send a pull request with a test.
