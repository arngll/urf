# BBS MVC Architecture

## Three System Categories

1. **Network protocols** — framing, routing, transport (L2/L3/L4)
2. **Bulk data exchange** — forwarding, SMTP relay, etc. (category 2 tasks)
3. **User-facing services** — interactive sessions + web interfaces

## BBS Is a Session Mode, Not a Service

- No `BbsEngine`, no central BBS task, no `BbsSessionId` registry.
- A session is "in BBS mode" because it holds a `bbs::Bbs` instance.
- The mode is a function of the session (what it holds), not of the BBS.
- Typestate pattern: other modes = chat, node commands, external subprocess.

## MVC Separation

- **Model**: stores (`message_store::Handle`, `profile::Handle`, etc.)
- **Controller**: `bbs::Bbs` in apps crate — orchestrates operations on stores.
  - Methods take parsed, validated arguments; return structured data.
  - Unaware of UI medium (text vs HTML).
  - No `handle_line()`, no `EngineCommand` enum.
- **View**: medium-specific parse + render.
  - `bbs::TextUi`: interactive REPL: the FBB set as definitions on a
    command stack (`docs/design/command-definitions.md`), each an
    operation over the controller; SEND and HELP are the UI's own
    list, read first; text rendering.
  - `apps::webmail`: HTTP request parsing, HTML rendering.
  - All BBS operations go through Bbs controller — no direct store bypass.

## Parse, Don't Validate — Applied to Arguments

- No intermediate command enum for dispatch; an operation per
  definition calls the controller's method.
- The Ui recognizes the command and calls the corresponding Bbs method directly.
- Arguments must be fully parsed/validated before the call (e.g., `message::Id`).
- Parse errors handled by the Ui implementation in context.
- The controller never sees invalid data.

## The sysop's commands

A sysop's BBS stack has `definitions/sysop.kdl`, bound to
`BbsSysopCommands` in `apps::bbs::sysop`, pushed on top of the FBB set
when the controller says the caller is the sysop, as the node pushes its
sysop table after PASSWORD: the privilege is the stack's composition.
Where LinBPQ's BBS has the command its name and replies are LinBPQ's
(`BBSUtilities.c` 13012-13035, `MailCommands.c` 504-640).

- `HOLD <msglist>` holds messages; LinBPQ has no command for it.
- `UH <msglist>` (`UNHOLD`) releases them, `UH ALL` every held one, and
  says `Message #N Unheld`, `was not held` or `not found` for each, as
  LinBPQ's `UH` does.  Both take up to sixteen lists, so `UH 1 2 3`
  reads as LinBPQ reads it (usrv-6so.218.1).
- `FWD <partner> NOW` calls the partner at once, and says `Forwarding
  Started`, `Already Connected`, `BBS X not found` or `Start Forwarding
  failed`, as LinBPQ's `FWD BBSCALL NOW` does (usrv-6so.218.2).  The
  interval and flag forms of LinBPQ's `FWD` are not taken: they would
  change configuration from the prompt.
- `FWD <partner> SEND <msglist>` queues the messages for the partner,
  whatever routing decided, and says `Message #N queued for P` or
  `not found` for each; LinBPQ does this by setting a message's
  forward bits in its web editor (usrv-6so.218.3).
- `REROUTEMSGS` (`REROUTE`) takes back the routing of every message
  routed but not yet sent, and neither killed nor delivered, empties its
  queue, and routes it again by the routes as they are now, then says
  `Ok`, as LinBPQ's `REROUTEMSGS` does (usrv-6so.218.4).  A bulletin
  some partners already had is offered to them again and refused by its
  BID.

## Code Locations

- Controller: `src/apps/bbs/controller.rs` for `bbs::Bbs`
- Views: `bbs::TextUi` (`src/apps/bbs/mod.rs`), `apps::webmail`
- `mail` crate retains only domain logic: forwarding, routing, filters, WP parsing
