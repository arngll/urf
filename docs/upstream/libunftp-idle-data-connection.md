# A data connection that is given no command outlives its control connection by up to five minutes

**Version:** libunftp 0.27.2, `src/server/datachan/mod.rs`,
`DataCommandExecutor::execute`, and
`src/server/controlchan/commands/passive_common.rs`.

## What happens

After `PASV` or `EPSV` the server waits up to 15 seconds
(`PASSIVE_ACCEPT_TIMEOUT`) for the client to connect to the passive
port.  Once the client has connected, a task is spawned for the data
connection.  It waits for one of three things: a command from the
control channel, an abort, or a sleep of five minutes that is written
into the code:

```rust
let mut timeout_delay = Box::pin(tokio::time::sleep(std::time::Duration::from_secs(5 * 60)));
// TODO: Use configured timeout
```

If the client then ends the control connection without giving a
command that uses the data connection, the task is still waiting.  The
senders for the command and the abort are in the session, and the task
holds the session, so neither channel closes when the control loop
ends.  `Server::service` has returned by then, but the task goes on
for the rest of the five minutes, and it keeps the data socket, the
session and its `Arc` of the storage backend for that long.

## How to reproduce

1. Connect and log in.
2. Send `PASV` and connect to the port the reply names.
3. Send `QUIT`, or just close the control connection.

`service()` returns at once.  The data connection stays open, and the
storage backend is not dropped, until five minutes after step 2.

## Why it matters

A program that calls `service()` for one connection and then exits, or
that waits for transfers in progress before it exits, cannot tell an
idle data task from a transfer.  libunftp does not say from outside
whether a data task has been given a command, and there is no handle to
the task.  We wait for the storage backend's last clone to be dropped,
since that is the only sign we have, so a client that opens a passive
connection and uses none of it holds a process for five minutes.  A
server that serves every connection in one process keeps the socket and
the session instead.  Either way a client can hold these resources at
no cost to itself, a few at a time for each control connection it
makes.

The five minutes are also not the idle timeout the server was built
with (`ServerBuilder::idle_session_timeout`), as the `TODO` says.

## Proposal

Either of these would be enough for us; the first is the smaller.

1. When the control loop ends, end a data task that has not been given
   a command.  The control loop already has the session: on its way
   out it can take `data_abort_tx` and send on it, as `ABOR` does, or
   take and drop `data_cmd_tx` and `data_abort_tx` and have `execute`
   treat a closed channel as the end (today a closed channel only
   disables that branch of the `select!`, because the patterns are
   `Some(..)`).  A task that has already taken a command is not
   affected and finishes its transfer.

2. Use the configured idle timeout in place of the five minutes, which
   is what the `TODO` asks for.  This bounds the wait but does not end
   it when the control connection goes.

It would also help to be able to wait for the data tasks of a
connection, for example by having `service()` return only when they
have finished, or by returning something that can be awaited.  That is
a larger change and a separate question.

I am happy to send a pull request with a test for the first.
