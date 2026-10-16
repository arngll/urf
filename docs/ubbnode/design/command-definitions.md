# Command definitions

The node and BBS command language: how a command is declared, how a
line is read, evaluated and printed, and how a macro is defined.
Settled with Dan on 2026-09-16 and 2026-09-17 (usrv-6dh); the
declaration language is cross-referenced against the three the
survey (`/home/cross/bbs-command-language.md`) took the semantics
from: VMS DCL command tables (CDU, the `.CLD` language), AS/400 CL
command definition (`CMD`/`PARM`/`DEP`), and PRIMOS CPL `&ARGS`.

## Rulings

- The command stack stays: `apps::node::command::CommandStack`
  composes parsers per configuration and authentication, and help is
  assembled from what each contributes.  Each parser is built from a
  list of command definitions, and a definition drives everything the
  parser knows about a command: its reading, its usage line, its help
  entry and its short form.
- The reader parses a line into a tree.  "Verb" is fine; a list of
  definitions is "definitions"; one entry is a "command".
- Nothing happens at read time, and the prompt does nothing.  It is a
  classic REPL: Read, Eval, Print.
- Definitions are a stack.  Eval starts at the top and works down;
  what is pushed later shadows what is beneath.  Access is defined by
  the composition of the stack, never by a check per command.
- The first piece of a command may itself be something that evaluates
  to a command: `[[random list scan] from [me] to [blah]]`.
- `BYE` is a command whose evaluation exits the REPL, with whatever
  that entails: closing the connection, or returning to the node.
- Macro bodies end with `end`.  A few keywords are special forms,
  reserved, and never command names: `if`, `for`, `until`, `while`,
  `def`, `end`, `else`, and their kin.
- A macro parameter is referenced as `[name]`, a call in the macro's
  own scope; a macro is a function call expanded at read time.
- The `&` directives are not needed; the signature goes with the name.
- Abbreviations are a form of their own, PRIMOS `ABBREV`, not aliases
  inside a command.
- Flags are booleans.  `/mine` is `/mine=yes`; `/nomine` is
  `/mine=no`.
- A command with no value omits `returns`, or writes `returns=#null`.
- KDL 2.0.

## The three sources, side by side

The same command, `list`: a message range, a since-date, a sender,
a flag, and a page size with a default.

**DCL, CDU `.CLD`** (`DEFINE VERB`, `PARAMETER`, `QUALIFIER`,
`VALUE(...)`, `DISALLOW`; abbreviation in DCL is by unique prefix,
which the survey rejects in favor of a declared `*`):

```
DEFINE VERB LIST
    ROUTINE LIST_MESSAGES
    PARAMETER P1, LABEL=RANGE, VALUE(TYPE=$REST_OF_LINE, DEFAULT="[new]")
    QUALIFIER SINCE, VALUE(TYPE=$DATETIME)
    QUALIFIER FROM,  VALUE(TYPE=$FILE)
    QUALIFIER MINE
    QUALIFIER PAGE,  VALUE(TYPE=$NUMBER, DEFAULT=1500)
    DISALLOW SINCE AND FROM
```

What CDU has that the others lack: qualifier *placement* (global,
positional, local), negatable qualifiers (`/NOMINE`), `DISALLOW`
boolean expressions over which qualifiers were given, value types as
named tables (`TYPE=$DATETIME`, or a user `DEFINE TYPE` with keyword
lists), and `DEFINE SYNTAX` for a verb whose grammar changes with a
qualifier.

**AS/400 CL** (`CMD`, `PARM KWD TYPE DFT MIN MAX RSTD VALUES SPCVAL
RANGE REL`, `DEP`, `ELEM`, `QUAL`, `PROMPT`):

```
CMD        PROMPT('List messages')
PARM       KWD(RANGE) TYPE(*CHAR) LEN(32) DFT(*NEW) +
             SPCVAL((*NEW '[new]') (*ALL '1-')) PROMPT('Message range')
PARM       KWD(SINCE) TYPE(*DATE) PROMPT('Since')
PARM       KWD(FROM)  TYPE(*NAME) LEN(9) PROMPT('From callsign')
PARM       KWD(MINE)  TYPE(*LGL)  DFT(*NO) RSTD(*YES) VALUES(*YES *NO)
PARM       KWD(PAGE)  TYPE(*INT4) DFT(1500) RANGE(0 65535)
DEP        CTL(SINCE) PARM(FROM) NBRTRUE(*EQ 0) MSGID(CPD0001)
```

What CL has that the others lack: `MIN`/`MAX` occurrence counts
that unify optional and list-valued parameters, `SPCVAL` symbolic
values mapped to real ones, `RSTD`/`VALUES` enumerations, `RANGE`
and `REL` value checks, `DEP` requirement and exclusion rules with a
message, and a prompt text per parameter.  Every parameter is a
keyword; positional use is allowed in declaration order.

**PRIMOS CPL `&ARGS`** (the macro side only; no declarative table for
builtins):

```
&ARGS range:tree=[new]; -since:date; -from:char; -mine; -page:dec=1500
```

What CPL has: one line, positionals then `-options`, `name:type
=default`, an untyped option is a flag, and the same grammar for a
procedure's arguments as the command processor uses for builtins.
That last property is the one worth keeping.

## The KDL

One command per node, in KDL 2.0 (the `kdl` crate at version 6, so
booleans are `#true` and `#false`).  The name declares its least
truncation with `*`: `l*ist` is `L`, `LI`, `LIS` and `LIST`, and
nothing shorter or other; a name with no `*`, `ddu`, is required
whole.  Abbreviations are never derived from
unique prefixes, so adding a command never changes what a short form
means.  Help renders the name as `L[IST]`.

Its arguments are declared inside `args`, in order: `param` nodes are
positional, `qual` nodes are qualifiers, and a constraint over
several of them is a node that nests them, so the grouping is visible
in the text.  A fact that is one value is a property; one that is
long, or that has structure, is a child.  Help text may be written
either way.  The schema is `docs/schema/command-definitions.kdl`.

```kdl
command "li*st" returns="msglist" help="List messages" {
    args {
        param "range" type="msglist" default="[new]" help="Which messages"
        qual "si*nce" type="date" help="Only since this date"
        qual "fr*om" type="station" help="Only from this station"
        qual "mi*ne" type="bool" default=#false help="Only mine"
        qual "pa*ge" type="int" default=1500 range="0..65535" help="Bytes per page"
    }
}

command "s*end" {
    help "Send a message to a station, or a bulletin to a category"
    args {
        param "to" type="station" help="The station, or the bulletin category"
        param "subject" type="text"
        exclusive {
            qual "pe*rsonal" type="bool" default=#true
            qual "bu*lletin" type="bool" default=#false
            qual "tr*affic" type="bool" default=#false
        }
    }
}

command "k*ill" help="Kill messages" {
    args {
        param "range" type="msglist" min=1 max=16
    }
}

command "w*hat" help="What kind" {
    args {
        param "kind" type="word" {
            values "personal" "bulletin"
        }
    }
}

command "b*ye" help="Leave" exits=#true

abbrev "SP" "send /personal"
abbrev "SB" "send /bulletin"
abbrev "ST" "send /traffic"
abbrev "LM" "list /mine"
abbrev "LN" "list [new]"
```

A command with no value omits `returns`, or writes `returns=#null`;
the two are the same declaration.

Row by row, what each source contributed:

| KDL | CDU | CL | CPL |
| --- | --- | --- | --- |
| `command "li*st"` | `DEFINE VERB LIST` | `CMD` | the procedure's name |
| `returns="msglist"` | (none: DCL verbs return a status) | (none) | a procedure's `&RETURN` value |
| `help=` | (none) | `PROMPT('...')` | (none) |
| `param "range" type=`, in order | `PARAMETER P1, LABEL=RANGE, VALUE(TYPE=)` | `PARM KWD(RANGE) TYPE()`, positional in order | `range:tree` |
| `default=` | `VALUE(DEFAULT=)` | `DFT()` | `=default` |
| `qual "si*nce" type=` | `QUALIFIER SINCE, VALUE(TYPE=)` | `PARM KWD(SINCE)` by keyword | `-since:date` |
| `type="bool"`: `/mine`, `/mine=no`, `/nomine` | `QUALIFIER MINE` negatable, `/NOMINE` | `TYPE(*LGL)` | `-mine` flag |
| `min=` `max=` | `VALUE(LIST)` | `MIN()` `MAX()` | (none) |
| `range=` | (none) | `RANGE()` | (none) |
| `values "a" "b"`, a child | `DEFINE TYPE` keyword list | `RSTD(*YES) VALUES()` | (none) |
| `spcval "all" "[status H]"`, a child | (none) | `SPCVAL((*ALL ...))` | (none) |
| `exclusive { qual … }` | `DISALLOW A AND B` | `DEP ... NBRTRUE(*EQ 1)` | (none) |
| `abbrev "SP" "send /personal"` | `SYNONYM` (name only) | (none) | PRIMOS `ABBREV` |
| `*` for the least truncation | (survey) | (none: 3-letter conventions) | (none) |
| `exits=#true` | (none) | (none) | (none) |

The types are a closed set the reader knows.  A value is parsed when
the line is read, so an operation never re-checks it:

| type | value |
| --- | --- |
| `int` | a signed integer |
| `word` | one word as typed |
| `text` | the rest of the call, verbatim; never evaluated |
| `station` | a `station::Id` |
| `date` | `MMDD` or `YYYYMMDD`: a month and day, and a year when given |
| `msglist` | a message selection, kept as its text until the query it stands for exists |
| `bool` | `yes` or `no`; a flag |

`SINCE` resolves an omitted year when it executes, using the BBS
controller's current UTC date. Command binding does not read the clock.
Node and station commands receive a clock through their contexts; local
heard-list times use the timezone supplied by the application wiring.

- **Flags are `bool`.**  `/mine` is `/mine=yes`; `/mine=no` has a
  second spelling, `/nomine`, CDU's negated qualifier: a word
  beginning with `/no` that names no qualifier, whose remainder names
  a boolean qualifier by its truncation rule, is that qualifier with
  the value false.  A boolean qualifier that is not given is false.
  There is no untyped flag and no "nothing" value: a value is always
  of a type.
- **A constraint nests what it constrains.**  `exclusive { qual …
  qual … }` declares that at most one of the qualifiers inside it may
  be given, a "one of" over its children, where CDU writes `DISALLOW
  A AND B` and CL `DEP ... NBRTRUE`.  When one of the group is given,
  the others take no default.  The nesting is where sub-qualifiers
  would go: a qualifier that has qualifiers of its own declares them
  inside its node.
- **Occurrence counts** are `min`/`max` on a `param`, as CL has them.
  A parameter with `default` or `min=0` is optional; `max` above one
  takes that many words.
- **`spcval`** is a child of a parameter, CL's `SPCVAL`: a word and
  the text it stands for.  See [SPCVAL](#spcval).
- **`values`** is a child of the parameter it restricts, one word
  per argument; **`range="lo..hi"`** bounds an `int`.
- **`exits=#true`** marks a command whose evaluation leaves the REPL;
  what that means, closing the connection or returning to the node,
  is the operation's.  It is a declaration so help can say it and so
  a macro body can be checked for it at definition time.
- **Help** is a property when it is short and a child when it is
  long; the loader accepts either.  `returns` is a property in every
  case: a type name, or `#null` for a command with no value.
- **Special forms** (`def`, `end`, `if`, `else`, `for`, `while`,
  `until`) are reserved by the reader: no definitions file and no
  macro may name one, and each is evaluated by its own rules.

## SPCVAL

CL maps a symbolic value typed in a parameter's place to a real one,
`SPCVAL((*ALL '1-'))`.  A `param` may say the same with a `spcval`
child, `spcval "all" "[status H]"`: a whole word typed in that
parameter's place, in any case, is read as the text it stands for, as
if that text had been typed there, a literal or a call.  Any other word
is read as the type reads it, and the word stands for nothing in any
other parameter's place, so a message list's literal stays numbers and
ranges.  The sysop's `UH ALL` is `UH [status H]` this way, as LinBPQ's
`UH ALL` releases every held message, while `K ALL` is still refused
(usrv-6so.218.1).

## Abbreviations

`abbrev "SP" "send /personal"` declares a word that stands for the
start of a line, PRIMOS `ABBREV`.  An abbreviation is matched whole,
never by truncation, and is expanded in command position when the
line is read, at the prompt or inside brackets, with the rest of the
call following it: `SP K1ABC hello` reads as `send /personal K1ABC
hello`, and `kill [LN]` as `kill [list [new]]`.  A word is looked up
once, as a command or an abbreviation, on one list or down the stack,
so what is above shadows what is beneath whichever kind it is; within
one list an abbreviation that answers to a command, or is defined
twice, or is a special form, is refused when the list is loaded.
What an abbreviation stands for must begin with a command: an
abbreviation of an abbreviation is refused as `*** SS: an
abbreviation of an abbreviation`.  Each is a help entry under
Abbreviations, the word and what it stands for.  The FBB set is then
a system-owned definitions list of commands plus its abbreviations at
the bottom of the stack, and a user's own sit above.  Defining an
abbreviation at the prompt is not yet possible; a definitions file is
the only source.

## Message lists

A `msglist` is a `Selection`, a query the message store answers when
a command needs the messages, so `[and [mine] [older 30]]` composes
and stays true as the store changes between commands.  The store
compiles it, with who is asking and whether the killed or the live
messages are meant, into one SQL statement whose values are all
bound parameters: `and`, `or` and `not` are the WHERE clause's own,
`reverse` turns the order, and `last n` is a subquery with a LIMIT.
Its literal
is numbers and ranges, `1`, `1-5`, `1,3,7-9`, and an `int` in a
`msglist` place is the one-message list.  The selection commands are
worth one: `all`, `new` (since the last listing), `mine`, `last n
[of]`, `older days`, `since date`, `from call`, `to call`, `at bbs`,
`bulletins [category]`, `personal`, `traffic`, `status N|Y|F|H|K|D`
(LinBPQ's letters: unread, read, forwarded, held, killed,
delivered), and `and`, `or` and `not` over selections.
`date [days]` is worth a date, today or the day so many days from it,
so `[since [date -7]]` is the last week's messages.
`LIST` takes one, and `READ`, `KILL`, `UNKILL` and `DELIVERED` take up
to sixteen, as LinBPQ's `R`, `K` and `D` take space-separated numbers,
so `k 1 3 7-9`, `r [list [mine]]` and `k [older 30]` mean what they
say; `LIST` is worth the messages it showed, a `Listed` selection whose
rendering is the listing.  TheLinBPQ spellings are abbreviations and bound commands over it: `LM`,
`LN` … `LK` by status, `L>`, `L<`, `L@`, `LL n`, `LP`, `LT`, `LB`,
`RM` and `KM` (`docs/design/onair-audit.md`).  Numbers given
outright are answered for by number, so `R 42` says the message is
not there rather than listing nothing.

## Binding

A definition says what a call to it is bound to, CLD's `ROUTINE`,
and a definitions file says which set of operations it binds:

```kdl
binds "BbsCommands"
command "r*ead" category="Mail" help="Read a message" returns="text" {
    args { param "n" type="int" range="1..4294967295" }
}
command "lb*" category="Mail" help="List bulletins" bind="list-bulletins" returns="text" {
    args { param "category" type="word" min=0 }
}
```

`bind=` names the operation; a command that does not say binds the
operation named for it in lower case.  The set is a Rust enum with
typed fields, one variant per operation, `BbsCommands`,
`NodeCommands`, `StationCommands`, `SysopCommands` and one per
service, implementing `Bound`: its `NAME`, which the file's `binds`
must match; `signatures`, what each operation reads of its call by
declared name, type and optionality; and `bind`, from the bound
call through typed accessors by declared name, so an operation that
reads what its definition does not declare is a diagnostic rather
than an index.  A set whose operations run on the stack implements
`Commands` too: a `Context`, the controller or the handles it runs
against, and `run`, for the call's `Value` and what it asks of the
session.

`Definitions::aligned_with` holds a file to its set both ways: every
command binds an operation the set has, every parameter and
qualifier an operation reads is declared with that type and
optionality, everything declared is read, and every operation is
bound by some command.  `DefinitionsParser::<C>::new` refuses a file
that binds another set or is misaligned, and each set's test asserts
the alignment, so the vocabulary and the primitives cannot drift
apart without a failing build.  The text UIs' own lists (HELP, `?`,
PASSWORD) bind sets that are `Bound` only; the UI runs those itself.

## Read, eval, print

A line is handled as a classic REPL handles it, and nothing happens
anywhere else.

- **Read** parses the whole line, brackets included, into a tree, and
  does nothing else.  The pieces of a line are separated by
  whitespace: `[` and `]` nest a call; `/name` and `/name=` are a
  qualifier, the value of the second the next piece; a string literal
  is double-quoted, with `\"` and `\\` inside it; anything else is a
  word, in which `[[` after the first character is a literal `[`.  At
  the start of a piece `[[` opens two calls, as in the computed first
  piece above.  The first word names a command; its definition says
  what each following piece is.  A nested `[call]` is read the same
  way and must give what its place takes, which its definition's
  `returns` says; an `int` fits a `msglist` place as the one-message
  list, and a `word` fits a `text` place.  A `text` parameter takes
  the rest of its call raw, to the end of the line or to the `]` that
  closes the call, brackets inside it balanced; that is the one thing
  never evaluated, so qualifiers precede a text parameter.  A default
  is read as anything typed is, and may be a call: `default="[new]"`.
  A first piece that is itself a call, `[[pick list] /from=[me]]`, is
  read as a computed form: the operator, which must be declared to
  give a `command`, and its other pieces kept as read, since they
  cannot be bound until the operator has a value.  A call in a place
  that takes more than the call's own type, an `int` where a
  `msglist` is or a `word` where `text` is, is a widened node in the
  tree, so the widening is read, not done in Eval.
  A line that does not fit its definition is answered with the usage
  derived from it, `*** Usage: L[IST] [range] [/SI[NCE]=date]
  [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]`; a word that names no
  command with `*** Unknown command: <word>`.  The `***` prefix is the
  FBB convention clients and forwarding peers expect.
- **Eval** eagerly evaluates a call's arguments, left to right and
  recursively, then performs the operation the definition names on
  the values.  The definition for any word, at the prompt or inside
  brackets, is found by walking the stack from the top down; the
  first parser that has it evaluates it.  An operation is given the
  bound call and the session, may have effects, and is worth
  `Result<Option<Value>, Diagnostic>` together with what it asks of
  the session: nothing, to exit, or to change mode.  A nested call
  that asks to exit ends the line.
  A computed form is evaluated by evaluating its operator, which
  must be worth a command, then reading its pieces against that
  command on the stack, in the scope of the moment, and evaluating
  the call so bound; `*** [version]: gives a word, not a command`
  is the diagnostic when the operator is not.
- **Print** renders the value, or the innermost diagnostic, then the
  prompt.  A command with no value prints nothing.

Each definition is a help entry, `L[IST]` under its category with its
`help` text, in the format the stack already assembles.

## Macros

`def sw*eep range:msglist who:station=n7lem /da*ys:int=30 /mi*ne:bool`
starts a macro.  The signature is the one-line spelling of a command
definition, CPL's habit: the name with its least truncation marked,
then `name:type[=default]` per positional parameter and
`/name[:type][=default]` per qualifier, a `bool` when it has no type.
A special form's name is refused.  Every line until `end` is the
body, and each is read when it is typed, against the definitions on
the stack beneath the macro's own parameters, so a line that does not
fit is refused then, with its diagnostic, and the definition
continues.  A parameter is a command in the body's scope that takes
nothing and is worth a value of its type, so `[range]` and `[days]`
are calls; the macro itself is in that scope too, so a body may call
it.  The macro is worth what its last line is, so `[sweep]` fits
wherever that type does.

The macros are a parser at the front of the stack, above the system's
definitions, so a macro shadows a builtin of the same name and a
later definition replaces an earlier one; two macros may not answer
to one truncation.  A call to a macro is resolved by its signature
like a builtin's, and is worth its body evaluated in the scope where
each parameter is bound to the value the call gave it.  At the prompt
each line of the body is evaluated and printed as if typed, with one
prompt at the end, stopping where a line exits or fails; in argument
position the macro is worth its last line.  Sixty-four lines behind
one typed line is the limit, and hitting it says so: `*** LOOP
stopped after 64 lines`.  `end` outside a definition is refused.

## In code

- `apps::command::definitions`: `Definitions::parse(kdl)`, the
  commands and abbreviations checked once (one `*` in a name, no two
  answering to one word, no special form); `Command`, `Param`,
  `Qual`, `Check`, `Abbrev`; `Value` and `ValueType`; `Invocation`, a
  bound call; `Diagnostic`.
- `apps::command::read`: `read(line, &dyn Defined) -> Form`, the tree:
  a `Call` bound to its command, or a `Computed` form; an `Arg` is a
  value, a call, or a widened call;
  by a `logos` lexer of the pieces; `Defined` is what looks a word
  up, one definitions list or the stack, and answers `Named`: a
  command or an abbreviation.
- `apps::command::eval`: `Evaluated { value, control }`, `Control`
  (`Stay`, `Exit`, `Transition`), `Outcome` (a value, or the
  `Expansion` a call stands for), and `Signature`, what a command
  set declares per command.
- `apps::command::macros`: `Definition` (a `def` in progress),
  `Macro`, `Macros`, and `Expansion`'s scope.
- `apps::node::command::CommandStack`: `dispatch` reads, evaluates
  and prints a line.  The stack owns the session's macros, looked up
  after the scopes and before the parsers; a body runs with its
  scope pushed and popped after, and a step that fails, leaves, or
  reaches the limit ends the body and every body around it.
- `apps::node::definitions_parser::DefinitionsParser`: a
  `CommandParser` over a definitions list and the command set bound
  to it.
- The node's commands, each a definitions file under
  `src/apps/node/definitions/` bound to a command set beside it:
  `node.kdl` (`NodeCommands`, `node_commands.rs`), `station.kdl`
  (`StationCommands`, `station_commands.rs`), `wp.kdl`, `cms.kdl`,
  `mail.kdl`, `chat.kdl` and `aprs.kdl` (`service_commands.rs`),
  `sysop.kdl` (`SysopCommands`, `sysop_commands.rs`), and `ui.kdl`
  for HELP, `?` and PASSWORD, which the text UI reads before the
  stack.  `?` is the names of the commands the stack has, each
  parser saying its own (`CommandParser::names`).  `HELP` or `?`
  with a word says that command's usage and help line, or what an
  abbreviation stands for, looked up as a call would be
  (usrv-6so.220).  `def` and `end` are the stack's: while a
  definition is open, every line the UI is given goes to it.
- The BBS's commands: `src/apps/bbs/definitions/bbs.kdl`, bound to
  `BbsCommands` over the shared controller, with the LinBPQ
  spellings as abbreviations; `ui.kdl` is the BBS text UI's own list,
  SEND with SP, SB and ST, and HELP with `?`, read before the stack;
  the BBS has its own macros on its stack.  The BBS's `HELP` with a
  word says the same as the node's.

## Not yet

- `if`, `else`, `for`, `while`, `until`: reserved, not evaluated.
