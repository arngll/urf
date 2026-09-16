# The command table

Rough-out, 2026-09-16 (usrv-6dh, usrv-6dh.1).  Records Dan's ruling
on the node and BBS command language and the shape it takes in code.
Dan's survey of the options is `/home/cross/bbs-command-language.md`;
this document is what was decided from it.

## Ruling

The command stack stays.  `apps::node::command::CommandStack` composes
parsers per configuration and authentication, the first parser to
answer a line wins, and help is assembled from what each parser
contributes.  That is a good design and it is kept.

What changes is how a parser is built.  Today each parser hand-parses
its tokens with `winnow` and hand-writes its help entries and usage
strings, and the BBS (`apps::bbs`) does not use the stack at all: a
`logos` lexer of FBB verbs with the abbreviations baked into its
regular expressions, one dispatch `match`, one help text.  Under the
ruling, each parser in the stack is built from a declarative command
table, and one row of that table drives everything the parser knows
about a verb: its lexing, its dispatch, its usage line, its help
entry and its short form.  The BBS becomes a stack of such parsers
too, which retires its lexer, its dispatch `match` and its help text.

## The table

The table is KDL, the format the configuration already uses.  Builtin
tables are Rust string constants; the same syntax will read sysop and
user definitions later.

```kdl
verb "l*ist" category="Mail" help="List messages" {
    param "range" type="msglist" default="[new]"
    qual "si*nce" type="date"
    qual "fr*om" type="callsign"
    qual "mi*ne"
    qual "pa*ge" type="int" default=1500
}
verb "r*ead" category="Mail" help="Read messages" {
    param "range" type="msglist"
}
verb "k*ill" category="Mail" help="Kill messages" {
    param "range" type="msglist" repeats=#true
}
```

A command is a `command` node.  Its name declares its least truncation with `*`,
CDU style: `l*ist` is `L`, `LI`, `LIS` and `LIST`, and nothing
shorter or other.  Abbreviations are never derived from unique
prefixes, so adding a verb never changes what a short form means; the
FBB single letters are simply where the `*` goes.  Help renders the
name as `L[IST]`.

`category` and `help` are the help entry.  A row says nothing about
who may use it: a table is one parser's commands, and who may use them
is settled by which tables are on the stack.  The common table is
there for everyone; the sysop table is pushed on authentication and
absent otherwise.  So neither resolving a line nor rendering help
checks anything per row: a verb the caller may not use is on no
table they have, and is unknown, not forbidden.

A `param` is positional, in order.  A `qual` is written `/name` or
`/name=value` anywhere after the verb, with its own least truncation;
a `qual` with no type is a flag.  Both carry a `type` and may carry a
`default`; a `param` with neither a default nor `repeats` is required.
`repeats=#true` on the last param takes every remaining word.

The types are the values a command can take from the line, parsed at
resolve time so a handler never re-checks them:

| type | value |
| --- | --- |
| `int` | a signed integer |
| `word` | one word as typed |
| `text` | the rest of the line, verbatim (subjects, bodies) |
| `callsign` | a `station::Id` |
| `date` | `MMDD` or `YYYYMMDD`: a month and day, and a year when given |
| `msglist` | a message selection, kept as its text until active functions exist |

## What a command derives

- **Lexing.**  The line is split on whitespace outside a `text`
  parameter; the first word names the verb by its truncation rule;
  words starting with `/` are qualifiers, matched by theirs; the rest
  fill the positional parameters in order.  A `text` parameter takes
  the remainder of the line unlexed, so `[` or `/` inside a subject
  is inert.
- **Dispatch.**  The parser resolves the line to an `Invocation`: the
  verb and its typed values, defaults filled in, and hands it to the
  handler registered for the verb's full name.
- **Usage.**  A line that does not fit its row is answered with the
  usage derived from the row, `*** Usage: L[IST] [range] [/SI[NCE]=date]
  [/FR[OM]=callsign] [/MI[NE]] [/PA[GE]=int]`, and a word that names
  no verb with `*** Unknown command: <word>`.  The `***` prefix is the
  FBB convention clients and forwarding peers expect, and the node's
  own unknown-command line already uses it.
- **Help.**  Each row is a help entry, `L[IST]` under its category
  with its `help` text, in the format the stack already assembles.

## Read, eval, print

A line is handled as a classic REPL handles it, and nothing happens
anywhere else.

- **Read** parses the whole line, brackets included, into a call and
  does nothing else.  The first word names a command; the row says what
  each word is.  A nested `[call]` is read the same way and must give
  what its place takes, which its row's `returns` says; a call to a
  verb that returns nothing is a statement and has no place in an
  argument.  A `text` parameter takes the rest of its call raw, to the
  end of the line or to the `]` that closes the call, brackets inside
  it balanced; that is the only thing that is inert.  A literal `[`
  anywhere else is written in double quotes.  A default is read as
  anything typed is, and may be a call: `default="[new]"`.  An int
  where a `msglist` is wanted is the one-message list.
- **Eval** evaluates a call's arguments before the call, so a nested
  call is worth its value by the time the outer row's handler runs.
  The row for any word, at the prompt or inside brackets, is found by
  walking the stack from the top down: the first parser whose table
  answers wins, so what is pushed later shadows what is beneath it.
  Each value is made the type its place takes, the parser that owns
  the row runs its handler, and the handler, which may have effects,
  returns a `Value` and may ask the session to end or change mode.  A
  nested call that asks to leave ends the line.
- **Print** renders the value, or the innermost diagnostic, then the
  prompt.  A statement prints nothing.

A verb no table has still goes to the hand-written parsers, so the
stack is migrated one parser at a time.

## Macros

A macro is a procedure: `def sw*eep` starts one, with the least
truncation marked as a command's is; `&args` declares its row, `name:type
[=default]` a positional parameter and `-name[:type][=default]` a
qualifier, a flag when it has no type; `&end` finishes it; every other
line is the body.  The macros are a parser at the front of the stack,
so a call to one is read by its row like a builtin's, brackets and
all, and each `%name%` in the body is replaced by the canonical
spelling of the value the row checked: a given flag becomes its own
`/QUAL`, an absent one nothing.  At the prompt a call runs its lines as
if typed, with one prompt at the end, stopping where a line leaves; in
argument position it is worth its last line.  Sixty-four lines behind
one typed line is the limit, and hitting it says so.  An `&` line
outside a definition is refused by name.

## In code

`apps::command::definitions`:

- `Definitions::parse(kdl) -> Result<Definitions, Error>`: the commands, checked once:
  a name has one `*`, no two verbs share a truncation, a repeating
  param is last.
- `Definitions::resolve(&self, line) -> Result<Invocation, Diagnostic>`:
  the verb and its literal values, for a table used on its own.
- `apps::command::read::read(line, commands)`: the call, nested calls
  and all, against the commands on a stack.
- `apps::command::eval`: `Evaluated { value, control }`, and the
  `Handler` a parser registers per verb.
- `CommandStack::run` and `dispatch`: eval and print.
- `Table::help(&self) -> Vec<HelpEntry>`: the commands as entries.
- `DefinitionsParser`: a `CommandParser` over a table and a handler per
  verb, so the stack composes it like any hand-written parser.

`HelpEntry`'s fields become `Cow<'static, str>`, so a table read at
run time contributes entries as a constant one does.

## Not in the rough-out

- Aliases with preset qualifiers: `SP` as `send /personal`, `LM` as
  `list /mine`.  A row will declare them; until then the FBB two-letter
  forms are commands of their own.
- The active-function vocabulary (`[new]`, `[mine]`, `[older 30]`,
  `[and …]`, `[date -7]`): the mechanism is there, the commands are not,
  and `msglist` keeps its text until the query it stands for exists.
- `record`/`stop`, and `&if`/`&do`.
- Per-callsign session state.
- The BBS migration itself, and the settling of the vocabulary against
  the LinBPQ audit (usrv-qss).

## Open

Whether the node's diagnostics move to the `***`
style everywhere; where the node/BBS boundary sits now that mail is
one service with its own addresses and mode.
