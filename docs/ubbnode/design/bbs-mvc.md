# BBS MVC Architecture

## Three System Categories

The system does three kinds of work, and the BBS is in the third:

1. **Network protocols** — framing, routing, transport (L2/L3/L4)
2. **Bulk data exchange** — forwarding, SMTP relay, etc.
3. **User-facing services** — interactive sessions + web interfaces

## BBS Is a Session Mode, Not a Service

There is no central BBS task and no registry of BBS sessions.  A session
is in BBS mode when it holds a `bbs::Bbs` instance, and the BBS keeps no
record of who is using it.  The other modes work the same way: chat and
node commands, for example, are each a mode that a session can be in.

## MVC Separation

The BBS is divided into a model, a view and a controller (MVC):

- **Model**: the message store, which `messagesd` keeps and
  `messagesd_client::message::Handle` reaches, and the profiles, which
  `userd` keeps and `userd_client::profile::Handle` reaches.
- **Controller**: `messagesd_client::bbs::Bbs`, which carries out operations on
  the stores.  Its methods take arguments that are already parsed and
  validated, and return structured data.  It does not know whether the
  UI is text or HTML, and it has no method that takes a line of input.
- **View**: the code that parses requests and renders replies for one
  medium.
  - `bbs::TextUi` is the interactive text interface.  It renders text,
    and reads commands in a loop.  The FBB command set is a list of
    definitions on a command stack
    ([command-definitions](command-definitions.md)), and each definition
    names an operation on the controller.  HELP is defined in a separate
    list that belongs to the UI, and the UI looks a command up in that
    list before it tries the stack.
  - `webd::webmail` parses HTTP requests and renders HTML.
  - Both go through the `Bbs` controller for every BBS operation, and
    neither bypasses it by using the stores directly.
  - The sysop's mail pages, `webd::mail_admin`, do not use the
    controller.  They administer the stores themselves, and show, hold,
    release and kill messages and edit user profiles through the store
    handles.  They answer only to a sysop, who may do any of this to any
    message.

## Parse, Don't Validate — Applied to Arguments

The UI recognizes a command by its definition, and binds the operation
that the definition names to a variant of `BbsCommands`
(`ubbnode/src/bbs/commands.rs`), or of `BbsSysopCommands` for the
sysop's commands.  The variant holds the parsed arguments, and running
it calls the corresponding method of `Bbs`.

Arguments must be fully parsed and validated before that call (the number
of a message is a `message::Number`, for example, which is never 0), so the
controller never sees invalid data.  The UI handles parse errors, because it has the context
to report them.

## The sysop's commands

When the controller reports that the caller is the sysop, the BBS pushes
a second list of commands, `definitions/sysop.kdl`, onto the command
stack above the FBB set.  The list is bound to `BbsSysopCommands` in
`ubbnode/src/bbs/sysop.rs`.  The node does the same with its own sysop
table after PASSWORD.  Because a caller who is not the sysop does not
have these commands on the stack at all, no command has to check for the
privilege itself.

Where LinBPQ's BBS has the same command, the name and the replies are
LinBPQ's (`BBSUtilities.c` 13012-13035, `MailCommands.c` 504-640).

- `HOLD <msglist>` holds messages.  LinBPQ has no command for this.
- `UH <msglist>` (`UNHOLD`) releases them, and `UH ALL` releases every
  held message.  For each one it says `Message AREA/N Unheld`,
  `was not held` or `not found`, as LinBPQ's `UH` does.  Both `HOLD` and
  `UH` accept up to sixteen lists, so `UH 1 2 3` works as it does in
  LinBPQ.
- `FWD <partner> NOW` calls the partner at once, and says `Forwarding
  Started`, `Already Connected`, `BBS X not found` or `Start Forwarding
  failed`, as LinBPQ's `FWD BBSCALL NOW` does.  The interval and flag
  forms of LinBPQ's `FWD` are not supported, because they would change
  the configuration from the prompt.
- `FWD <partner> SEND <msglist>` queues the messages for the partner
  regardless of what routing decided, and says `Message AREA/N queued for P`
  or `not found` for each.  In LinBPQ, the sysop does this by setting a
  message's forward bits in the web editor.
- `REROUTEMSGS` (`REROUTE`) reroutes every message that has been routed
  but not yet sent, unless it has been killed or delivered.  It discards
  the earlier routing, empties the message's queue, and applies the
  routes as they are now.  It then says `Ok`, as LinBPQ's `REROUTEMSGS`
  does.  A partner that already has a bulletin is offered it again, and
  refuses it by its BID.

## Code Locations

- Controller: `messagesd/client/src/bbs.rs` for `Bbs`
- Views: `bbs::TextUi` (`ubbnode/src/bbs/mod.rs`), and webmail
  (`webd/src/webmail/`)
- `messagesd/src/` holds the rules about messages: routing, filters,
  the forwarding queue, expiry and the White Pages messages.
  `Bbs::store` submits a message to `messagesd`, which applies them.
