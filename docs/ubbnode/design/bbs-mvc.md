# BBS MVC Architecture

## Three System Categories

The system does three kinds of work, and the BBS is in the third:

1. **Network protocols** — framing, routing, transport (L2/L3/L4)
2. **Bulk data exchange** — forwarding, SMTP relay, etc.
3. **User-facing services** — interactive sessions + web interfaces

## BBS Is a Session Mode, Not a Service

There is no central BBS task and no registry of BBS sessions.  A session
is in BBS mode because it holds a `bbs::Bbs` instance, so the mode
follows from what the session holds, and the BBS keeps no record of who
is using it.  The other modes work the same way: chat, node commands and
external subprocesses are each a mode that a session can be in.

## MVC Separation

- **Model**: the stores (`urf::store::message::Handle`,
  `urf::store::profile::Handle`, etc.).
- **Controller**: `urf::mail::bbs::Bbs`, which carries out operations on
  the stores.  Its methods take arguments that are already parsed and
  validated, and return structured data.  It does not know whether the
  UI is text or HTML, and it has no method that takes a line of input.
- **View**: the code that parses requests and renders replies for one
  medium.
  - `bbs::TextUi` is the interactive text interface.  It renders text,
    and reads commands in a loop.  The FBB command set is a list of
    definitions on a command stack
    ([command-definitions](command-definitions.md)), and each definition
    names an operation on the controller.  HELP is in a list of the UI's
    own, which is read first.
  - `stationd::http::webmail` parses HTTP requests and renders HTML.
  - Both go through the `Bbs` controller for every BBS operation, and
    neither uses the stores directly to get around it.

## Parse, Don't Validate — Applied to Arguments

There is no intermediate command enum for dispatch.  The UI recognizes
the command, and the operation that its definition names calls the
corresponding method of `Bbs`.

Arguments must be fully parsed and validated before that call (a message
number is a `message::Id`, for example), so the controller never sees
invalid data.  The UI handles parse errors, because it has the context
to report them.

## The sysop's commands

When the controller says that the caller is the sysop, the BBS pushes a
second list of commands, `definitions/sysop.kdl`, on top of the FBB set.
The list is bound to `BbsSysopCommands` in `ubbnode/src/bbs/sysop.rs`.
The node does the same with its own sysop table after PASSWORD.  A
caller therefore has the sysop's commands only if they are on that
caller's stack, and no command has to check for the privilege itself.

Where LinBPQ's BBS has the same command, the name and the replies are
LinBPQ's (`BBSUtilities.c` 13012-13035, `MailCommands.c` 504-640).

- `HOLD <msglist>` holds messages.  LinBPQ has no command for this.
- `UH <msglist>` (`UNHOLD`) releases them, and `UH ALL` releases every
  held message.  For each one it says `Message #N Unheld`, `was not
  held` or `not found`, as LinBPQ's `UH` does.  Both `HOLD` and `UH`
  accept up to sixteen lists, so `UH 1 2 3` means what it means to
  LinBPQ.
- `FWD <partner> NOW` calls the partner at once, and says `Forwarding
  Started`, `Already Connected`, `BBS X not found` or `Start Forwarding
  failed`, as LinBPQ's `FWD BBSCALL NOW` does.  The interval and flag
  forms of LinBPQ's `FWD` are not supported, because they would change
  the configuration from the prompt.
- `FWD <partner> SEND <msglist>` queues the messages for the partner,
  whatever routing decided, and says `Message #N queued for P` or `not
  found` for each.  In LinBPQ, the sysop does this by setting a
  message's forward bits in the web editor.
- `REROUTEMSGS` (`REROUTE`) routes again every message that has been
  routed but not yet sent, and is neither killed nor delivered.  It
  discards the earlier routing, empties the message's queue, and applies
  the routes as they are now.  It then says `Ok`, as LinBPQ's
  `REROUTEMSGS` does.  If some partners already had a bulletin, it is
  offered to them again and they refuse it by its BID.

## Code Locations

- Controller: `urf/src/mail/bbs.rs` for `Bbs`
- Views: `bbs::TextUi` (`ubbnode/src/bbs/mod.rs`), and webmail
  (`stationd/src/http/webmail/`)
- `urf/src/mail/` and `stationd/src/mail/` hold only domain logic:
  forwarding, routing, filters, WP parsing
