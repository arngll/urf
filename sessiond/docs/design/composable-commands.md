# Composable Command Parser Architecture

## Problem

The node command system has three interrelated design defects:

### 1. Monolithic parser with no access control

All ~74 commands live in a single `Token` enum and a single
`dispatch()` match.  Help text marks 30+ commands as "(sysop)"
but dispatch performs **zero sysop checks** — any unauthenticated
user can invoke RESTART, STOPPORT, KISS, or any other
administrative command.  This is a security defect.

### 2. Commands for unconfigured subsystems

Every node displays the same help text and accepts the same
commands regardless of configuration.  A node with no AGW
interface still shows AGWSTATUS and UZ7HO.  A node that is not
an IP gateway still shows IPROUTE, ARP, and NAT.  This is
confusing for users and wasteful over radio links where every
byte costs airtime.

### 3. StationHandle god-object

`StationHandle` (91 async methods) exists as an intermediary
between the command parser and the actual implementations in
`commands.rs`.  The node controller (`Node`) wraps it again with
29 one-liner delegation methods.  This creates a three-layer
delegation chain:

```
TextUi → Node::method() → commands::cmd_*(&shared, &stores...)
```

where the middle two layers add zero logic — they exist only to
forward arguments.  Meanwhile, HTTP routes, web UI, metrics, and
other non-command consumers bypass `StationHandle` entirely via
`.shared()` (49 call sites).  The handle is an architectural
fossil.

## Design

### Composable parser stack

A command parser is a trait.  Each parser owns a category of
commands and the handles needed to execute them.  Parsers are
composed into a stack at session construction time, based on
node configuration and session authentication state.

```rust
/// A command parser that can attempt to handle a line of input.
trait CommandParser {
    /// Try to parse and execute a command line.
    ///
    /// Returns `Some(responses)` if this parser handled the
    /// command, or `None` to delegate to the next parser.
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        line: &str,
        state: &mut session::State,
    ) -> Option<Vec<Response>>;

    /// Help entries contributed by this parser.
    fn help_entries(&self) -> Vec<HelpEntry>;
}
```

### Stack construction

The stack is built once per session (or rebuilt on sysop
authentication) from configuration and session state:

```
Bottom:  BaseParser          — always present
         ┆
         NetromParser         — if NETROM configured
         MailParser           — if mail configured
         ChatParser           — if chat configured
         AgwParser            — if AGW configured
         AxipParser           — if AXIP configured
         IpParser             — if IP gateway configured
         RadioParser          — if radio/TNC ports configured
         ┆
Top:     SysopParser          — if session is sysop-authenticated
```

Dispatch walks top-to-bottom: the first parser that returns
`Some(responses)` wins.  If no parser handles the input, the
base parser generates an error.

The sysop parser is pushed on sysop authentication and (in
principle) could be popped on de-authentication.  The
subsystem parsers are fixed at session start based on which
services are configured.

### Categories

Based on analysis of the current 74+ commands:

**Base** (always present, no auth required):
- Session management: BYE, QUIT, LISTEN, PACLEN, IDLETIME
- Information: HELP, ?, VERSION, INFO, CAL, USERS, STATS
- Diagnostics: DUMP, FINDBUFFS, TELSTATUS, LINKED
- Connection: CONNECT, NC
- Navigation: PASSWORD (the auth flow itself)

**NETROM** (if NETROM routing configured):
- NODES, ROUTES, NRR, PING

**Mail** (if mail/BBS configured):
- BBS, MAIL (mode transitions)
- MAINT, FWDSTAT

**Chat** (if chat configured):
- CHAT (mode transition)

**Port/monitoring** (if any ports configured):
- PORTS, MHEARD (and variants), EXCLUDE, CQ, ATTACH, UNPROTO

**AGW** (if AGW interface configured):
- AGWSTATUS, UZ7HO

**AXIP** (if AXIP configured):
- AXMHEARD, AXRESOLVER

**IP** (if IP gateway configured):
- IPROUTE, ARP, NAT

**WP/APRS** (if respective service configured):
- WP, APRS

**Sysop** (only after PASSWORD authentication):
- System lifecycle: RESTART, REBOOT
- Port management: STARTPORT, STOPPORT, RESTARTTNC, EXTRESTART
- Service management: STARTCMS, STOPCMS, TELRECONFIG
- Radio/modem: RADIO, RIGRECONFIG, KISS
- NETROM backbone: SENDNODES, POLLNODES, SENDRIF, SAVENODES,
  SAVEMH
- Configuration: PORTVAL, SWITCHVAL, VALIDCALLS, GETPORTCTEXT,
  CTEXT, WL2KSYSOP
- Port shortcuts: TXDELAY, MAXFRAME, FRACK, RESPTIME, RETRIES
- Route/link admin: ROUTES SET/LOCK/CLEAR, LINKS RESET
- Monitoring: MONTOFILE

### Sysop × subsystem intersection

Two cases where sysop and subsystem commands intersect:

**Sysop commands extended from base queries.**  Some commands
are queries for normal users but gain mutating sub-commands
for sysops.  Examples: ROUTES (query) vs ROUTES SET/LOCK/CLEAR
(sysop); LINKS (query) vs LINKS RESET (sysop); STATS (view)
vs a hypothetical STATS RESET (sysop).

The stack ordering handles this naturally.  The sysop parser
sits at the top, so it sees every token first.  For ROUTES,
the sysop parser checks for a SET/LOCK/CLEAR sub-token: if
present, it handles the mutation; if absent, it returns `None`
and the NETROM parser handles the base query.  No special
mechanism needed — this is just the chain-of-responsibility
pattern.

**Sysop commands specific to a subsystem.**  Some sysop
commands only make sense when a subsystem is configured:
SENDNODES (NETROM), KISS (ports), STARTCMS (CMS), etc.

These stay in the sysop parser unconditionally.  If the
subsystem isn't configured, the sysop gets an error message
("AGW not configured", "no NETROM routing", etc.) — same as
today.  Config-gating sysop commands per-subsystem is not
worth the complexity: the sysop is a single operator who
knows what they configured.  The value of composable parsers
is for *users*, who shouldn't see irrelevant commands in
help or be confused by commands that can never work.

### Direct dispatch

Each parser holds the handles it needs and dispatches directly
— no `cmd_*` intermediary, no `StationHandle`, no controller
pass-through.  This is the BBS pattern generalized.

```rust
struct NetromParser {
    shared: SharedState,
    sessions: SessionsView,
}

impl CommandParser for NetromParser {
    async fn dispatch(&mut self, tokens: &[Token], ..) -> Option<Vec<Response>> {
        match tokens.first()? {
            Token::Nodes => {
                let data = commands::cmd_nodes(&self.shared, ..);
                Some(vec![Response::Output(format_nodes(&data)), Response::Prompt])
            }
            Token::Routes => { /* query or delegate sub-commands */ }
            Token::Nrr => { .. }
            Token::Ping => { .. }
            _ => None, // not ours — delegate down
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry::new("NODES", "NET/ROM routing table", "NET/ROM"),
            HelpEntry::new("ROUTES", "Neighbor routes", "NET/ROM"),
            // ...
        ]
    }
}
```

The sysop parser has sub-dispatch for ROUTES SET/LOCK/CLEAR and
LINKS RESET — the base ROUTES and LINKS queries live in the
NETROM parser; the mutating sub-commands live in the sysop
parser, because they require sysop privileges.

### Structured help

Help is no longer a static string.  Each parser contributes
typed entries:

```rust
struct HelpEntry {
    command: &'static str,
    description: &'static str,
    category: &'static str,
}
```

The view collects entries from all parsers in the stack, groups
by category, sorts alphabetically within each category, and
formats with category headers:

```
NET/ROM:
  NODES       NET/ROM routing table
  NRR         NET/ROM record route
  PING        Ping a station
  ROUTES      Neighbor routes

Sysop:
  POLLNODES   Send NODES poll on a port
  RESTART     Restart node
  ...
```

Categories appear in a defined order (base first, sysop last).
Over a radio link, a non-sysop user with only NETROM and mail
configured sees ~20 commands instead of 74.

### Lexer

The `logos`-based lexer (`node/lex.rs`) remains — it handles
case-insensitive abbreviation resolution.  The `Token` enum can
stay monolithic (it's just a vocabulary of keywords) or be split
per-parser.  Keeping it monolithic is simpler and avoids the
problem of overlapping prefix abbreviations across parsers.

What changes: the `cmd_help()` static string in `commands.rs`
is deleted.  Help is assembled dynamically from the stack.

### Parser stack type

```rust
/// A composed command parser built from a stack of sub-parsers.
struct CommandStack {
    /// Parsers in dispatch order (first match wins).
    /// Last element is always BaseParser.
    parsers: Vec<Box<dyn CommandParser>>,
}

impl CommandStack {
    /// Dispatch a command line through the stack.
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        line: &str,
        state: &mut session::State,
    ) -> Vec<Response> {
        for parser in &mut self.parsers {
            if let Some(responses) = parser.dispatch(tokens, line, state).await {
                return responses;
            }
        }
        // BaseParser is always last and always handles HELP,
        // unknown commands, etc.
        unreachable!("BaseParser handles all fallthrough")
    }

    /// Collect help entries from all parsers.
    fn help_entries(&self) -> Vec<HelpEntry> {
        self.parsers.iter().flat_map(|p| p.help_entries()).collect()
    }
}
```

### Stack construction

The `ModeMaker` (or its successor) builds the stack from
configuration.  The factory knows which subsystems are configured
and which handles to inject:

```rust
fn build_command_stack(
    config: &NodeCapabilities,
    handles: &SubsystemHandles,
    sysop: bool,
) -> CommandStack {
    let mut parsers: Vec<Box<dyn CommandParser>> = Vec::new();

    // Top of stack (highest priority)
    if sysop {
        parsers.push(Box::new(SysopParser::new(..)));
    }

    // Subsystem parsers (order doesn't matter for
    // correctness — each handles disjoint tokens)
    if config.has_netrom {
        parsers.push(Box::new(NetromParser::new(..)));
    }
    if config.has_mail {
        parsers.push(Box::new(MailParser::new(..)));
    }
    if config.has_agw {
        parsers.push(Box::new(AgwParser::new(..)));
    }
    // ... etc.

    // Bottom of stack (always present)
    parsers.push(Box::new(BaseParser::new(..)));

    CommandStack { parsers }
}
```

### Sysop authentication rebuilds the stack

When a user completes PASSWORD authentication:

```rust
Token::Password => {
    // ... challenge/response flow ...
    if verified {
        state.set_sysop(true);
        self.stack = build_command_stack(
            &self.config,
            &self.handles,
            true, // sysop = true
        );
        Ok(vec![Output("Sysop access granted.\n"), Prompt])
    } else { .. }
}
```

The stack is rebuilt with the sysop parser added.  No runtime
`is_sysop` checks anywhere in dispatch — if the parser is in
the stack, the command exists; if not, it doesn't.

### TextUi becomes thin

With the command stack handling dispatch, `TextUi` becomes:

```rust
struct TextUi {
    stack: CommandStack,
    config: NodeCapabilities,
    handles: SubsystemHandles,
    ui_state: UiState,  // Normal | AwaitingSysopPassword
}

impl TextUi {
    async fn process_line(
        &mut self,
        line: &str,
        state: &mut session::State,
    ) -> Vec<Response> {
        if line.trim().is_empty() {
            return vec![Response::Prompt];
        }
        let tokens = lex::lex(line);
        self.stack.dispatch(&tokens, line, state).await
    }
}
```

The 400-line `dispatch()` match evaporates into ~10 focused
parsers of 30–80 lines each.

## StationHandle elimination

`StationHandle` goes away entirely.  Its current consumers get
what they actually need:

| Consumer | Currently uses | Gets instead |
|----------|---------------|--------------|
| Node TextUi | `Node` (controller) | `CommandStack` holding handles directly |
| HTTP routes | `handle.shared()` | `SharedState` directly |
| Web UI | `handle.shared()` | `SharedState` + store handles |
| Metrics | `handle.shared()` | `SharedState` |
| Telnet server | `handle` (for session setup) | `SessionPolicy` + mux handle |
| SSH server | `handle` (for session setup) | `SessionPolicy` + mux handle |
| Terminal (WS) | `handle` (for session + tty) | `SessionPolicy` + mux handle |
| Finger | `handle.users()` | `SessionsView` |
| AGW server | `handle.shared()` + `handle.ax25()` | `SharedState` + `ax25::Handle` |
| ModeMaker | `from_handle()` | Constructed from decomposed handles directly |
| main.rs | constructs handle | constructs decomposed handles |

The `cmd_*` functions in `commands.rs` stay — they are the
actual implementations.  What goes away is the two layers of
pass-through wrapping them (`StationHandle::method()` and
`Node::method()`).

## What goes away

- **`core/src/handle.rs`** — entirely.  91 methods, all
  pass-throughs or field accessors.
- **`Node` controller** — as a monolithic type.  Its role is
  absorbed by the per-parser handle injection.  If a grouping
  type is still useful (e.g., for `ModeMaker` construction), it
  becomes a simple bundle of handles — not a 77-method class.
- **`cmd_help()` static string** — replaced by dynamic
  `help_entries()` composition.
- **`Token::to_help_text()`** or similar — help text is owned by
  parsers, not tokens.
- **Runtime sysop checks** — structural enforcement replaces
  them.
- **`sysop_password` plaintext** — replaced by SRP (see
  authentication epic ubpq-u03).

## Relation to other work

- **Node MVC** (`docs/design/node-mvc.md`): this design is the
  natural successor.  Node MVC separated the controller from
  the view; composable commands decompose the controller itself
  and make dispatch structural.
- **Session modes** (`docs/design/session-modes.md`): the
  `Mode` trait and `Session` loop are unchanged.  `NodeMode`
  still wraps a `TextUi` that now holds a `CommandStack`.
- **Authentication** (ubpq-u03): sysop authentication via
  PASSWORD currently uses a plaintext challenge.  The
  composable parser architecture pairs with proper SRP auth —
  verified authentication rebuilds the stack.
- **BBS mode** (`apps/src/bbs/`): already uses direct dispatch.
  If BBS wants composable sub-parsers (e.g., message commands
  only when mail store is present), the same trait applies.

## Migration approach

The migration is incremental.  Each parser can be extracted
from the existing `dispatch()` match one category at a time:

1. Define the `CommandParser` trait and `CommandStack` type.
2. Extract `BaseParser` with universal commands.
3. Extract subsystem parsers one at a time (NETROM, mail, etc.),
   removing arms from the monolithic `dispatch()` as each moves.
4. Extract `SysopParser` with all sysop commands.
5. Delete the monolithic `dispatch()` — it's now empty.
6. Wire stack construction into `ModeMaker` / session setup.
7. Delete `Node` controller (handles move to parsers).
8. Delete `StationHandle` (consumers get decomposed handles).
9. Delete `cmd_help()` static string.
