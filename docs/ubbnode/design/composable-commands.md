# Composable Command Parser Architecture

## Problem

The commands a node offers depend on who the caller is and on what the
node is configured to do.  A single table of commands with a single
dispatch function handles neither well, for two reasons.

### 1. Monolithic parser with no access control

In a single table, a sysop's command is protected only if its own code
checks who is calling.  Help text can mark a command "(sysop)" while
dispatch performs no check, and then any unauthenticated user can invoke
it.  One forgotten check is a security defect.

### 2. Commands for unconfigured subsystems

In a single table, every node displays the same help text and accepts
the same commands regardless of its configuration.  A node with no chat
or APRS would still show CHAT and APRSSEND.  This confuses users, and it
wastes airtime over radio links, where every byte costs some.

## Design

### Composable parser stack

A command parser is a trait.  Each parser owns a category of commands
and the handles needed to execute them.  Parsers are composed into a
stack when the session is constructed, according to the node's
configuration and whether the session is the sysop's.

```rust
trait CommandParser: Send + Sync {
    /// Help entries contributed by this parser.
    fn help_entries(&self) -> Vec<HelpEntry>;

    fn names(&self) -> Vec<String>;

    /// The command this parser has for `word`.
    fn command(&self, word: &BStr) -> Option<Command>;

    /// What `word` abbreviates in this parser's definitions.
    fn abbrev(&self, word: &BStr) -> Option<Abbrev>;

    fn area(&self) -> Option<message::Area>;

    /// Evaluate a call bound to one of this parser's commands.
    async fn evaluate(
        &mut self,
        bound: &Invocation<'_>,
        state: &mut session::State,
    ) -> Option<Result<Evaluated, Diagnostic>>;
}
```

### Stack construction

The stack is built once per session, by `Wired::stack` in
`ubbnode/src/node/mode.rs`.  The first parser in the stack is at the
top:

```
Top:     AprsSysopCommands   — if the sysop's, and APRS is configured
         SysopCommands       — if the session is the sysop's
         ┆
         StationCommands     — always present
         Ax25Commands        — always present
         WpCommands          — always present
         CmsCommands         — always present
         NetromCommands      — if the station has a NET/ROM node
         RoseCommands        — if the station has a ROSE node
         FlexnetCommands     — if the station has a FlexNet node
         Enter (BBS)         — if mail is configured
         Enter (CHAT)        — if chat is configured
         Enter (CONVERS)     — if CONVERS is configured
         AprsCommands        — if APRS is configured
         ┆
Bottom:  NodeCommands        — always present
```

Each name is the command set that the parser binds.  Dispatch walks from
top to bottom, and the first parser that has the word wins.  The parsers
for subsystems are fixed at session start, because they depend only on
the configuration.

### Categories

These are the commands of each parser.  The definitions are in
`ubbnode/src/node/definitions/`.

**Node** (always present):
- Session management: BYE, QUIT, EXIT, LISTEN, PACLEN, IDLETIME
- Connection: CONNECT
- Information: VERSION, DATE, USERS, INFO, STATS, DUMP, LINKED
- Abbreviations: TIME, CAL, WHO

**Station** (always present):
- Ports: PORTS, MHEARD and its variants
- Networks: NODES, LINKS, ROUTES

**AX.25** (always present), **NET/ROM**, **ROSE** and **FlexNet** (each if
configured):
- AC, NC, RC and FC, which place a call by that protocol
  ([connect-commands](connect-commands.md))
- NNODES and NROUTES, FNODES and FROUTES, and RNODES and RROUTES, which list
  what one network knows

**White Pages and CMS** (always present):
- WP, CMS, FLMSG

**Mail, chat and CONVERS** (each if configured):
- BBS, CHAT, CONVERS (mode transitions)

**APRS** (if configured):
- APRS, APRSSEND

**Sysop** (only for a session that has proved it is the sysop's):
- GETPORTCTEXT, MAINT, FWDSTAT, SEND
- APRS with OBJECT KILL, if APRS is configured

HELP, `?` and PASSWORD are in none of these.  `TextUi` reads them before
the stack, because HELP and `?` need the entries of every parser and
PASSWORD changes the state of `TextUi` itself.

### Sysop × subsystem intersection

There are two ways in which a sysop's commands meet a subsystem's.

**Sysop commands extended from base queries.**  A command may be a query
for normal users and gain a mutating sub-command for the sysop.  APRS
shows the status of APRS to anyone, and for the sysop it also takes
OBJECT KILL.  The order of the stack handles this with no special
mechanism.  The sysop's definition of APRS is above the user's and
shadows it, so it defines both the query and the sub-command.

**Sysop commands specific to a subsystem.**  Some sysop commands only
make sense when a subsystem is configured, such as MAINT and FWDSTAT,
which need mail.  These stay in the sysop's parser unconditionally, and
if the subsystem is not configured the sysop gets an error message.
Leaving them out according to the configuration is not worth the
complexity, because the sysop knows what is configured.  Composable
parsers are of value to users, who should not see irrelevant commands in
help or be confused by commands that can never work.  The APRS commands
are the exception, because their parser cannot be built without the APRS
client.

### Definitions and operations

Each parser is built from a list of command definitions in KDL
([command-definitions](command-definitions.md)), the typed command set
that the list binds, and the handles that the set's operations run
against.  A definition drives the reading of a line, the usage line, the
help entry and the short form.  It binds a variant of the set, which
says what a call does, given the handles and the session.

```rust
let station_tables = DefinitionsParser::<StationCommands>::new(
    station_commands::definitions().clone(),
    StationHandles { clock, timezone, packet, mheard },
);
```

The sysop's set has only the commands that act on the state of the
station's sessions, mail and monitoring.  Administration of packetd is
not among them.

### Structured help

Help is assembled from the parsers in the stack, each of which
contributes typed entries:

```rust
struct HelpEntry {
    command: String,
    description: String,
    category: String,
}
```

The view collects the entries of all the parsers, groups them by
category, sorts them alphabetically within each category, and formats
them with category headers:

```
Networks:
  L[INKS]     Live links and circuits
  N[ODES]     Nodes of each network
  R[OUTES]    Routes of each network
Ports:
  MHL         Heard stations (local time)
  ...
```

Categories appear in a defined order, with the session's first and the
sysop's last.  A user therefore sees only the commands that this node
has and that this user may give.

### Reader

There is no lexer of keywords.  The reader
(`ubbnode/src/definitions/read.rs`) looks the first word up on the
stack, from the top down, and binds the rest of the line to the
definition it finds.  The definition's truncation rule says how short
the word may be.  Truncations are declared, as `l*inks` is for `L`, and
never derived from unique prefixes.  What is pushed later therefore
shadows what is beneath, and adding a command never changes a short
form.

### Parser stack type

```rust
/// A composed command parser built from a stack of sub-parsers.
struct CommandStack {
    /// Parsers in lookup order: the first that has the word wins.
    parsers: Vec<Box<dyn CommandParser>>,
    ..
}

impl CommandStack {
    /// Push a parser to the front of the stack (highest priority).
    fn push_front(&mut self, parser: Box<dyn CommandParser>) { .. }

    /// Read, eval, print: `line` through the stack.
    async fn dispatch(&mut self, line: impl AsRef<[u8]>, state: &mut State) -> Vec<Response> { .. }
}
```

The other fields hold the macros of the session, which
[command-definitions](command-definitions.md) describes.  A word that no
list has is answered with `*** Unknown command: <word>`, and there is no
fallback parser.

### Sysop authentication extends the stack

PASSWORD asks the caller for an SRP proof or a one-time password.  When
the caller gives it and is the sysop, `TextUi` pushes the sysop's
parsers to the front of the stack:

```rust
fn admit_sysop(&mut self) {
    self.stack.push_front(Box::new(sysop));
    if let Some(aprs) = &self.sysop.aprs {
        // the sysop's APRS commands
        self.stack.push_front(Box::new(aprs));
    }
}
```

If `userd` does not answer within five seconds, the caller is told that
the station cannot check who they are, and nothing else changes
([users](../../userd/design/users.md), "When userd does not answer").

A wrong proof or code is a failed login
([users](../../userd/design/users.md), "Failed logins").  The count is kept
in the session's `State`, beside what the caller has proved.  After the
tenth failure `TextUi` returns `Disconnect` with the refusal.

A session that has already proved it is the sysop's at login gets the
same parsers when it starts.  Dispatch makes no check of its own for the
sysop.  If the parser is in the stack, the command exists, and if it is
not, the command does not exist.

`IDLETIME NONE` is one argument of a command that everyone has, and the
stack holds whole commands.  A sysop's definition of IDLETIME above the
node's would repeat the command and list it twice in HELP.  IDLETIME
therefore has one definition, and the operation asks whether the session is
the sysop's before it takes the limit away.

### TextUi

Because the stack handles dispatch, the node's `TextUi` has little left
to do.  It passes a line to `CommandStack::dispatch` unless the line is
empty or is one of its own three commands.

## Relation to other work

- **Session modes** ([session-modes](session-modes.md)): `LineMode`
  drives a `TextUi`, which holds the `CommandStack`.
- **Authentication** ([users](../../userd/design/users.md)): the
  PASSWORD exchange and what makes a user the sysop.
- **BBS mode** (`ubbnode/src/bbs/`): the BBS's own `TextUi` holds a
  `CommandStack` too, built from the BBS's definitions.
