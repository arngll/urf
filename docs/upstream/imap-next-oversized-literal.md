# Server: an oversized synchronizing literal on a line with no tag gives the application nothing to act on

**Version:** imap-next 0.3.4 (the latest release on crates.io as of
2026-12-26), `src/server.rs`, `Server::progress_receive`.

## What happens

When a client announces a synchronizing literal longer than
`Options::max_literal_size`, the server has two cases.

If the line's tag can be read, the server enqueues a tagged `BAD`,
discards the message and returns `Error::LiteralTooLong`.  That case
works well.

If the tag cannot be read, the server calls
`self.receive_state.poison_message()` and returns `Ok(None)`.  The
comment in that branch explains the choice: discarding the message at
once would be unsafe, because the literal's bytes might look like
commands, and doing nothing risks a deadlock, which was judged the safer
of the two.

The trouble is that the application is told nothing.  `next()` returns
neither an event nor an error, so the program that uses the library
cannot tell that a client is now waiting for a continuation request that
will never come.  The connection sits until the application's own idle
timer ends it, which for IMAP is commonly 30 minutes.

## How to reproduce

With `Options::max_literal_size` set to 65536 (any limit will do, with a
length above it), send either of these lines to a server built on
`Server`, then wait:

```
{65537}
```

```
+ LOGIN user {65537}
```

Neither line has a tag that the codec accepts.  The server sends
nothing, and `Server::next()` reports nothing to the application.  A
client that follows the protocol waits for `+` and gets silence.  (If
the client sends the literal anyway, the library discards the whole
message once it has arrived and returns `Error::MalformedMessage`, which
an application can answer.)

## Why it matters

The library is right that it cannot safely answer this on its own.  The
application can, though, because it may do what the library may not: end
the connection.  A server that sees this can send `* BYE` and close,
which is safe whatever the literal would have contained, since nothing
after the announcement is read.  Today the application cannot make that
choice, because it never learns that the case arose.

## Proposal

Keep the poisoning, and tell the application.  The smallest change is a
new error returned from that branch in place of `Ok(None)`:

```rust
pub enum Error {
    // ...
    /// The client announced a synchronizing literal longer than
    /// `max_literal_size` on a line whose tag could not be read.  The
    /// literal can be neither accepted nor rejected.  The message is
    /// poisoned and will be discarded if it arrives in full.  The
    /// client may be waiting for a continuation request, so the
    /// application will usually want to end the connection.
    LiteralTooLongWithoutTag { length: u32 },
}
```

and, in `progress_receive`:

```rust
} else {
    self.receive_state.poison_message();

    Err(Interrupt::Error(Error::LiteralTooLongWithoutTag { length }))
}
```

The receive state is unchanged by this, so an application that ignores
the error and calls `next()` again behaves exactly as it does today.  An
application that wants to close can do so at once.

`Error` is not `#[non_exhaustive]`, so a new variant breaks a caller that
matches on it exhaustively, and the same is true of `Event`.  If that
has to wait for a breaking release, I would still like to know that the
shape is acceptable.

I am happy to send a pull request with a test.
