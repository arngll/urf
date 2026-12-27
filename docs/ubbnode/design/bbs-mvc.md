# The BBS: Model and Views

## Three System Categories

The system does three kinds of work, and the BBS is in the third:

1. **Network protocols** — framing, routing, transport (L2/L3/L4)
2. **Bulk data exchange** — forwarding, SMTP relay, etc.
3. **User-facing services** — interactive sessions + web interfaces

## BBS Is a Session Mode, Not a Service

There is no central BBS task and no registry of BBS sessions.  A session
is in BBS mode when it holds a `bbs::session::Bbs`, and the BBS keeps no
record of who is using it.  The other modes work the same way: chat and
node commands, for example, are each a mode that a session can be in.

## The model and its views

The BBS is divided into a model and the views of it.

- **Model**: the message store, which `messagesd` keeps and
  `messagesd_client::message::Handle` reaches, and the profiles, which
  `userd` keeps and `userd_client::profile::Handle` reaches.  `messagesd`
  decides what a user may do to a message, and what becomes of a message
  that is sent, held, killed or read
  ([messages](../../messagesd/design/messages.md)).
- **View**: the code that parses requests and renders replies for one
  medium.  A view asks the model through the handles, names the user in
  each request, and says what became of the request in its own words.
  - `bbs::TextUi` is the interactive text interface.  It renders text,
    and reads commands in a loop.  The FBB command set is a list of
    definitions on a command stack
    ([command-definitions](command-definitions.md)), and each definition
    names an operation.  HELP is defined in a separate list that belongs
    to the UI, and the UI looks a command up in that list before it tries
    the stack.
  - `webd::webmail` parses HTTP requests and renders HTML.
  - The sysop's mail pages, `webd::mail_admin`, show, hold, release and
    kill messages and edit user profiles.  They answer only to a sysop,
    and ask as that sysop.

A view keeps only what its own session needs.  For the interactive BBS
that is `bbs::session::Bbs`, which has the user and the handles, and the
message being composed between `SEND` and the end of its body.  `SEND`
and `REPLY` return the message they begin as their outcome
(`Control::Compose`), and `TextUi` takes it from the outcome of the line
it has just run and collects the subject and the body.  Whether the
user is the sysop is not kept in `Bbs` either.  It is read from the
session's `Proven` when a request is made, so a user who proves to be the
sysop while in the BBS is the sysop from the next command on.  Webmail
keeps nothing between requests: the session cookie says who is asking,
and each request names that user.

The text of a message is dropped once its body has ended, whether or not
`messagesd` stored it.  If it was not stored, the BBS tells the user so
and that the message must be written again.  If it was stored but
`messagesd` cannot then say where, the BBS says that the message was
saved, or held for review, and leaves out its name.

When a caller enters the BBS, it asks `messagesd` for the offer that the
station makes to the caller as a forwarding partner.  If `messagesd` does not
answer, the caller is told "BBS is not available" and goes back to the node.
A caller who called the BBS itself has no node to go back to and is
disconnected.  This holds for every caller, because without the answer the BBS
cannot tell a partner from anyone else.  A partner that was served as an
ordinary user would not get its mail, and one that is turned away calls again
later.

The welcome says how many messages the station has and how many are new for
the user.  If `messagesd` cannot give the counts once the caller is in the
BBS, the welcome says that there was a system error instead, as a command
does, and the session goes on.

## Parse, Don't Validate — Applied to Arguments

The UI recognizes a command by its definition, and binds the operation
that the definition names to a variant of `BbsCommands`
(`ubbnode/src/bbs/commands.rs`), or of `BbsSysopCommands` for the
sysop's commands.  The variant holds the parsed arguments, and running
it makes the requests that the operation needs.

Arguments must be fully parsed and validated before that (the number of a
message is a `message::Number`, for example, which is never 0), so no
request carries invalid data.  The UI handles parse errors, because it has
the context to report them.

## The sysop's commands

When the session has proved that the caller is the sysop, the BBS pushes
a second list of commands, `definitions/sysop.kdl`, onto the command
stack above the FBB set.  The list is bound to `BbsSysopCommands` in
`ubbnode/src/bbs/sysop.rs`.  The node does the same with its own sysop
table after PASSWORD.  A caller who is not the sysop does not
have these commands on the stack at all.  The commands do not check for
the privilege themselves: `messagesd` holds and releases a message only
for the sysop, whichever program asks.

Where LinBPQ's BBS has the same command, the name and the replies are
LinBPQ's (`BBSUtilities.c` 13012-13035, `MailCommands.c` 504-640).

- `HOLD <msglist>` holds messages.  LinBPQ has no command for this.
- `UH <msglist>` (`UNHOLD`) releases them, and `UH ALL` releases every
  held message.  For each one it says `Message /AREA/N Unheld`,
  `was not held` or `not found`, as LinBPQ's `UH` does.  Both `HOLD` and
  `UH` accept up to sixteen lists, so `UH 1 2 3` works as it does in
  LinBPQ.
- `FWD <partner> NOW` calls the partner at once, and says `Forwarding
  Started`, `Already Connected`, `BBS X not found` or `Start Forwarding
  failed`, as LinBPQ's `FWD BBSCALL NOW` does.  After `failed` it adds the
  reason, which LinBPQ does not say.  The interval and flag
  forms of LinBPQ's `FWD` are not supported, because they would change
  the configuration from the prompt.
- `FWD <partner> SEND <msglist>` queues the messages for the partner
  regardless of what routing decided, and says `Message /AREA/N queued for
  P` or `not found` for each.  A message that would not be sent to a partner
  is not queued, and the answer says why: it is killed or held, it is
  traffic that a handler has claimed or done, or it is addressed to the
  Internet and goes out through the gateway.  In LinBPQ, the sysop does this
  by setting a message's forward bits in the web editor.
- `REROUTEMSGS` (`REROUTE`) reroutes every message that has been routed
  but not yet sent, unless it has been killed, or is traffic that a
  handler has claimed or done.  It discards the earlier routing, empties the message's queue, and applies the
  routes as they are now.  It then says `Ok`, as LinBPQ's `REROUTEMSGS`
  does.  A partner that already has a bulletin is offered it again, and
  refuses it by its BID.

## Code Locations

- The session of the interactive BBS: `ubbnode/src/bbs/session.rs`
- Views: `bbs::TextUi` (`ubbnode/src/bbs/mod.rs`), and webmail
  (`webd/src/webmail/`)
- `messagesd/src/` holds the rules about messages: who may read a message
  and change its state, routing, filters, the forwarding queue, expiry
  and the White Pages messages.  Both views submit a message that a user
  has composed to `messagesd`, which applies them.
