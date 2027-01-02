# Command definitions

This document describes the command language of the node and the BBS:
how a command is declared, how a line is read, evaluated and printed,
and how a macro is defined.  The declaration language is compared with
the three from which the survey (`/home/cross/bbs-command-language.md`)
took the semantics: VMS DCL command tables (CDU, the `.CLD` language),
AS/400 CL command definition (`CMD`/`PARM`/`DEP`), and PRIMOS CPL
`&ARGS`.

## Rulings

- `command::stack::CommandStack` composes parsers according to
  configuration and authentication, and help is assembled from what each
  parser contributes.  Each parser is built from a list of command
  definitions.  Everything the parser knows about a command comes from
  its definition: how it is read, its usage line, its help entry and its
  short form.
- The reader parses a line into a tree.  A list of definitions is called
  "definitions", and one entry is a "command"; "verb" is also
  acceptable.
- Reading a line has no effects, and neither does printing the prompt.
  It is a classic REPL: Read, Eval, Print.
- Definitions are a stack.  Eval starts at the top and works down, so
  what is pushed later shadows what is beneath.  What a user may do is
  decided by which definitions are on the stack, never by a check per
  command.
- The first piece of a command may itself be something that evaluates
  to a command: `[[random list scan] from [me] to [blah]]`.
- `BYE` is a command whose evaluation exits the REPL, with whatever
  that entails: closing the connection, or returning to the node.
- Macro bodies end with `end`.  A few keywords are special forms,
  reserved, and never command names: `if`, `for`, `until`, `while`,
  `def`, `end`, `else`, and their kin.
- A macro parameter is referenced as `[name]`, which is a call in the
  macro's own scope.  A macro is a function call expanded at read time.
- CPL's `&` directives are not needed, because the signature is written
  with the name.
- Abbreviations are declared separately, as with PRIMOS `ABBREV`, and
  are not aliases inside a command.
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

What CPL has: the whole declaration on one line, positionals first and
then `-options`, each written `name:type=default`; an option with no
type is a flag; and a procedure's arguments have the same grammar as the
command processor uses for builtins.  That last property is the one
worth keeping.

## The KDL

One command per node, in KDL 2.0 (the `kdl` crate at version 6, so
booleans are `#true` and `#false`).  A `*` in the name marks its
shortest accepted truncation, so `l*ist` accepts `L`, `LI`, `LIS` and
`LIST` and nothing else.  A name with no `*`, such as `ddu`, must be
typed whole.  Short forms are never derived from unique prefixes, so
adding a command never changes what a short form means.  Help renders
the name as `L[IST]`.

A command's arguments are declared in order inside `args`.  `param`
nodes are positional and `qual` nodes are qualifiers.  A constraint over
several of them is a node that contains them, so the grouping is visible
in the text.  An attribute with a single value is a KDL property, and
one that is long or has structure is a child node.  Help text may be
written either way.  The schema is
`docs/stationd/schema/command-definitions.kdl`.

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

Each row shows what each source contributed:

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

The reader knows a fixed set of types.  A value is parsed when the line
is read, so an operation never checks it again:

| type | value |
| --- | --- |
| `int` | a signed integer |
| `word` | one word as typed |
| `text` | the rest of the call, verbatim; never evaluated |
| `station` | a `station::Id` |
| `date` | `MMDD` or `YYYYMMDD`: a month and day, and a year when given |
| `msglist` | a message selection, a serial such as `#1234`, or numbers as typed until they are put in an area |
| `area` | the name of an area, a path from the root, or `SENT` for the user's own sent area |
| `bool` | `yes` or `no`; a flag |
| `command` | the name of a command, which only the operator of a computed form returns |

A date typed without a year is the latest such day that is not after today,
so `SINCE 1225` in January means last Christmas.  A day that is still ahead
needs its year.  `SINCE` and the traffic board's `REPORT` resolve the
omitted year when they execute, using the current UTC date by the BBS's
clock. Command binding does not read the clock.
Node and station commands receive a clock through their contexts; local
heard-list times use the timezone supplied by the application wiring.

- **Flags are `bool`.**  `/mine` is `/mine=yes`.  `/mine=no` can also be
  written `/nomine`, which is CDU's negated qualifier.  When a word
  begins with `/no` and names no qualifier, but the rest of it names a
  boolean qualifier by its truncation rule, it is that qualifier with
  the value false.  A boolean qualifier that is not given is false.
  There is no untyped flag and no "nothing" value, because every value
  has a type.
- **A constraint nests what it constrains.**  `exclusive { qual … qual …
  }` declares that at most one of the qualifiers inside it may be given,
  where CDU writes `DISALLOW A AND B` and CL `DEP ... NBRTRUE`.  When
  one of the group is given, the others take no default.  A qualifier
  with qualifiers of its own would declare them inside its node.
- **Occurrence counts** are `min`/`max` on a `param`, as in CL.  A
  parameter with `default` or `min=0` is optional.  One whose `max` is
  above one takes up to that many words.  A qualifier with `min=0` may be
  given without a value, as `/bulletin` is in `LIST`.
- **`spcval`** is a child of a parameter, and gives a word and the text
  it stands for, as CL's `SPCVAL` does.  See [SPCVAL](#spcval).
- **`values`** is a child of the parameter it restricts, with one word
  per argument; **`range="lo..hi"`** bounds an `int`.
- **`exits=#true`** marks a command whose evaluation leaves the REPL.
  The operation decides whether that closes the connection or returns to
  the node.  Help can show the declaration, and a macro body can be
  checked for it when the macro is defined.
- **Help** is a property when it is short and a child when it is long;
  the loader accepts either.  `returns` is always a property: a type
  name, or `#null` for a command with no value.
- **Special forms** (`def`, `end`, `if`, `else`, `for`, `while`,
  `until`) are reserved by the reader.  No definitions file and no macro
  may name one, and each is evaluated by its own rules.

## SPCVAL

CL maps a symbolic value typed in a parameter's place to a real one,
`SPCVAL((*ALL '1-'))`.  A `param` does the same with a `spcval` child,
such as `spcval "all" "[status H]"`.  When that whole word is typed in
the parameter's place, in upper or lower case, it is read as if the text
it stands for, a literal or a call, had been typed there.  Any other
word is read as the parameter's type reads it.  The word has no special
meaning in any other parameter's place, so a message list's literal is
still only numbers and ranges, with or without an area before them.  This
is how the sysop's `UH ALL` becomes `UH [status H]` and releases every held
message, as LinBPQ's `UH ALL` does, while `K ALL` is still refused.

## Abbreviations

`abbrev "SP" "send /personal"` declares a word that stands for the start
of a line, as PRIMOS `ABBREV` does.  An abbreviation is matched whole,
never by truncation.  It is expanded when the line is read, wherever a
command name can appear, at the prompt or inside brackets, and the rest
of the call follows it.  `SP K1ABC hello` reads as `send /personal K1ABC
hello`, and `kill [LN]` as `kill [list [new]]`.

Commands and abbreviations are looked up together, so a word higher on
the stack shadows the same word beneath it whichever kind each is.
Within one list, an abbreviation is refused when the list is loaded if
it is also a name for a command, is defined twice, or is a special form.
What an abbreviation stands for must begin with a command: an
abbreviation of an abbreviation is refused as `*** SS: an abbreviation
of an abbreviation`.  Help lists each abbreviation and what it stands
for under Abbreviations.

The FBB set is then a system-owned list of commands and abbreviations at
the bottom of the stack, with a user's own above it.  An abbreviation
cannot yet be defined at the prompt; a definitions file is the only
source.

## Message lists

A `msglist` is a `Selection`, a query that the message store answers
when a command needs the messages.  Selections therefore compose, as in
`[and [mine] [older 30]]`, and stay true as the store changes between
commands.  The store compiles a selection into one SQL statement whose
values are all bound parameters, given who is asking and whether killed
or live messages are meant.  `and`, `or` and `not` become the same
operators in the WHERE clause, `reverse` reverses the order, and `last
n` is a subquery with a LIMIT.

A literal message list is numbers and ranges (`1`, `1-5`, `1,3,7-9`),
which may follow the name of an area and a slash (`/WX/3`, `/WX/1-5`,
`/N7LEM/SENT/12`), and an `int` where a `msglist` is expected is a list of
one message.  A number is a message's number in an area ([message
areas](../../design/message-areas.md)).  The reader leaves a literal as it
was typed.  When the call that holds it is evaluated, the stack puts it in
its area: the one it names, or the current area when it names none.  The
BBS's command set says which area is current; a stack without one takes the
user's own.

A literal may also be one message's serial, the number that the station's
header beacon gives it, after a number sign: `#1234`.  A serial belongs to
the whole station, so it is a selection as soon as it is read and is never
put in an area.  A command that acts on each message finds the message's
places from the serial and takes the first that the user may open, or the
first of all when there is none, and goes on as if that name had been
typed.  A message that is not the user's is therefore refused in the same
words whichever way it is named, and the command says of a serial that no
message has that there is no such message.

A user may leave off the slash that begins an area's name: `WX/3` is `/WX/3`.
`SENT` alone is not taken from the root.  It is the sent area of the user who
typed it, so `SENT/12` is `/N7LEM/SENT/12` when N7LEM types it.  A command
whose parameter has the type `area` takes a name without a number, by the
same two rules, as `AREA` and `within` do.

The commands that return a selection are `all`, `new` (what the user has
not read) and `sequence name` (the messages in the user's sequences of
that name, as [sequences](../../messagesd/design/sequences.md)
describes), `within name` (the messages in one area), `mine`, `last n
[of]`, `older days`, `since date`, `from call`, `to call`, `at bbs`,
`bulletins [category]`, `personal`, `traffic`, `status N|Y|F|H|K|D`
(LinBPQ's letters: unread, read, forwarded, held, killed, done), and
`and`, `or` and `not` over selections.  `[within SENT]` leaves the current
area as it is.  `date [days]` returns a date, today or that many days from
it, so `[since [date -7]]` is the last week's messages.

The current area is part of the BBS's state in a session.  It starts as the
user's own, and `AREA name` changes it to that, to the user's sent area, to
an area the user made, or to one with a message the user may read; any
other is `No area /NAME.`, and changes nothing.  With a name or without, `AREA` answers with the area,
how many messages it has that the user may read, and how many of them are
new to the user: `Area /WX: 12 messages, 3 new.`

`LIST` takes one message list.  Without one it lists the current area: what
is new there when it is typed alone, and all of the area, narrowed by the
qualifiers, when it has any.  `/personal`, `/bulletin` and `/traffic` ask
for a kind of message, and list that kind in every area.  A list that is
given is taken as written.  `READ`, `KILL` and `UNKILL` take up to sixteen,
as LinBPQ's `R` and `K` take space-separated numbers, and so do the traffic
commands that have no line after the numbers, and `MARK` after its name, so `k 1 3 7-9`, `r [list [mine]]` and `k
[older 30]` all work.  `LIST` returns the messages it showed, as a `Listed`
selection that prints as the listing.  A command that is given one takes
the messages in the order they were shown, so `R [LR]` reads the newest
first.  So does a selection that takes its messages from a listing with
`last`, `and` or a qualifier: `R [LAST 5 [LR]]` reads the last five lines of
that listing.  `or` and `not` can add messages that the listing did not show,
and what they select is in the order the messages arrived.  A message the user sent to a station
has two names, one in its addressee's area and one in the user's sent area.
A listing of an area shows the message's number there, and one across areas
its number in the addressee's area, or in the sent area when it went to an
Internet address.  The To column is the addressee: the callsign or category,
or as much of the Internet address as the column holds.  Anything else that
names a message writes its name in full, as `/WX/3`, and a command answers
with the name in the area the user named.  A message that was just sent is
named in the sender's sent area: `Message /N7LEM/SENT/12 saved.`  When the
user gives one message's number, the command answers for it, so `R 42` says
the message is not there rather than listing nothing.  A range is the
messages there are in it, since an area's numbers have gaps where messages
were removed.

`MKAREA name` makes an area under the user's own and `RMAREA name` removes
an empty one.  `FILE which area` and `MOVE which area` take one message list
and then the area, and `UNFILE` takes up to sixteen lists as `KILL` does.
None of the five has an abbreviation.  Each answers for every message with
the name it had and the one it has now: `Message /N7LEM/3 moved to
/N7LEM/SAVED/1.`  When the area that is removed is the current one, the
current area is the user's own again, and `RMAREA` says so.  What they do is
in [message areas](../../design/message-areas.md).

`SEND` takes the station or category, and after an `@` the BBS that the
message goes to.  An `@` with nothing after it, or with more than one word,
names no BBS, and `SEND` refuses the line and begins no message: `*** SEND:
"@ no am" does not name a BBS`.  Taking the message without its route would
file it here, where the sender did not mean it to stay.  The send line of a
forwarding partner, which also names the sender and the BID, is not read as
this command
([forward-session](../../messagesd/design/forward-session.md#receiving-text)).

The LinBPQ spellings are abbreviations and bound commands over these:
`LM`, `LN` … `LK` by status, `L>`, `L<`, `L@`, `LL n`, `LP`, `LB`,
`RM` and `KM` (`docs/Archive/onair-audit.md`).

## Binding

A definition names the operation that a call to it runs, as CLD's
`ROUTINE` does, and a definitions file names the set of operations it
binds:

```kdl
binds "BbsCommands"
command "r*ead" category="Mail" help="Read a message" returns="text" {
    args { param "n" type="int" range="1..4294967295" }
}
command "lb*" category="Mail" help="List bulletins" bind="list-bulletins" returns="text" {
    args { param "category" type="word" min=0 }
}
```

`bind=` names the operation.  A command without it binds the operation
that has the command's own name in lower case.  The set is a Rust enum
with one variant per operation and typed fields: `BbsCommands`,
`NodeCommands`, `StationCommands`, `SysopCommands`, one per network
protocol and one per service.
Each implements `Bound`, which has three parts:

- `NAME`, which the file's `binds` must match.
- `signatures`, which lists what each operation reads of its call, by
  declared name, type and optionality.
- `bind`, which builds the variant from the bound call through typed
  accessors that take the declared name.  Reading something the
  definition does not declare is therefore a diagnostic.

A set whose operations run on the stack also implements `Commands`.  It
has a `Context`, the session or the handles the operations run against,
and `run`, which returns the call's `Value` and what the call asks of
the session.

`Definitions::aligned_with` checks a file against its set in both
directions.  Every command must bind an operation the set has, and every
operation must be bound by some command.  Every parameter and qualifier
an operation reads must be declared with that type and optionality, and
everything declared must be read.  `Definitions::bound::<C>` refuses a
file that binds another set or is misaligned, and `DefinitionsParser`
accepts only the `Binding` it returns.  Each set's test asserts the
alignment too, so a definitions file and its operations cannot drift
apart without a failing build.  The text UIs' own lists (HELP, `?`,
PASSWORD) bind sets that are only `Bound`, because the UI runs those
commands itself.

## Read, eval, print

A line goes through the three steps of a classic REPL.

**Read** parses the whole line, brackets included, into a tree, and does
nothing else.  A line is octets, and what they stand for beyond ASCII is
not known ([octets](/docs/design/octets.md)): the names of commands and
qualifiers are ASCII, and a word, a string literal and a `text` parameter
are the octets that were typed.  The pieces of a line are separated by
ASCII white space:

- `[` and `]` nest a call.  `[[` at the start of a piece opens two
  calls, as in the computed form below.
- `/name` and `/name=` are qualifiers, and the piece after `/name=` is its
  value.  When nothing follows the sign, or another qualifier or a `]`
  does, a qualifier with `min=0` has the empty word as its value, which is
  how `HOMEBBS /HIER=` removes an address.  A slash that has a number
  after it in the same word is not a qualifier's, and is part of the word,
  as each is in `WX/3` and in `/N7LEM/SENT/12`.  Where a parameter of the
  type `area` comes next, every slash is part of the word, so the
  qualifiers of such a command come after the area.
- A string literal is double-quoted, with `\"` and `\\` inside it.
- Anything else is a word, in which `[[` after the first character is a
  literal `[`.

The first word names a command, whose definition says what each
following piece is.  A nested `[call]` is read the same way, and the
type its definition's `returns` gives must fit the place it is in.  An
`int` fits a `msglist` place as the one-message list, and a `word` fits
a `text` place.  A call whose value has to be widened like this is a
widened node in the tree, so Eval does not have to decide on it.

A `text` parameter takes the rest of its call raw, to the end of the
line or to the `]` that closes the call, counting balanced brackets
inside it.  It is the one thing never evaluated, so qualifiers have to
come before a text parameter.  A default is read as if it had been
typed, and may be a call: `default="[new]"`.  The default of a macro's
parameter may therefore call that macro again, or call another whose own
defaults are calls.  So that reading always ends, a line may make at most
sixty-four calls, counting those its defaults make.  Past that, nothing is
evaluated and the answer is `*** Stopped reading after 64 calls`.

A first piece that is itself a call, as in `[[pick list] /from=[me]]`,
is read as a computed form.  Its operator must be declared to return a
`command`.  Its other pieces are kept as read, because they cannot be
bound until the operator has a value.  The brackets among them count as
calls all the same, because each will be read as one.

A line that does not fit its definition is answered with the usage
derived from it, `*** Usage: L[IST] [range] [/SI[NCE]=date]
[/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]`, and a word that names no
command with `*** Unknown command: <word>`.  The `***` prefix is the FBB
convention that clients and forwarding peers expect.

**Eval** evaluates a call's arguments eagerly, left to right and
recursively, then performs the operation the definition names on the
values.  The definition for a word, at the prompt or inside brackets, is
found by walking the stack from the top down, and the first parser that
has it evaluates it.  An operation is given the bound call and the
session, and may have effects.  It returns `Result<Option<Value>,
Diagnostic>` together with what it asks of the session: nothing, to
exit, to change mode, or to collect the message that it began, as the
BBS's SEND and REPLY do.  A nested call that asks to exit or to change
mode ends the line.

To evaluate a computed form, Eval first evaluates the operator, which
must return a command.  It then reads the other pieces against that
command, on the stack and in the scope current at that moment, and
evaluates the resulting call.  If the operator returns something else,
the diagnostic is `*** [version]: gives a word, not a command`.

**Print** renders the value, or the innermost diagnostic, then the
prompt.  A command with no value prints nothing.

`READ` returns the text of several messages, and Print sends them one at a
time.  After each it waits until the text has reached the user, and only
then asks `messagesd` to mark that message read and seen
([messages](../../messagesd/design/messages.md)).  Over a circuit that
`ubbnode` has, the text has reached the user when the user's station has
acknowledged all of it, which is as near as the protocol comes to saying
that it is on their screen.  A reset of the circuit discards text that the
user's station has not acknowledged, and nothing says which, so a message
during which packetd counts a reset has not been shown, whatever is
outstanding afterwards.  In a session relayed by `telnet`, `ssh` or
`webd` it is when that program has handed the text to the caller's
connection.  If the circuit ends or the session goes idle before that, the
message stays new, so a caller who loses the link in the third of forty
messages finds the third and all after it still new on the next call.  The
wait costs one exchange with the user's station for each message.  A
message that `READ` could not show, because it is killed or belongs to
someone else, is not marked, and neither is one that `READ` returned as the
argument of another command.

Each command that uses a message's header or text, which are `READ`,
`REPLY`, `COPY` and `DD`, answers for a killed message that it has been
killed, and does nothing with it.  The message can be used again after
`UNKILL`.

A command over several messages stops at the first that `messagesd` fails
to handle, and its diagnostic (`Diagnostic::Partway`) carries what was done
before.  Print shows that first and then the reason for stopping, so `K 1 2
3` that fails at the third answers `Message /N7LEM/1 killed.`, `Message
/N7LEM/2 killed.` and `*** BBS: system error, please try again`.  A macro
stops there as at any other failure.

Each definition also produces a help entry, such as `L[IST]`, listed
under its category with its `help` text.

## Macros

`def sw*eep range:msglist who:station=n7lem /da*ys:int=30 /mi*ne:bool`
starts a macro.  The signature is a command definition written on one
line, as in CPL: the name with its shortest truncation marked, then
`name:type[=default]` for each positional parameter and
`/name[:type][=default]` for each qualifier, which is a `bool` when it
has no type.  A special form's name is refused.

Every line until `end` is the body.  Each is read when it is typed,
against the macro's own parameters and the definitions on the stack
beneath them.  A line that does not fit is refused then, with its
diagnostic, and the definition continues.  In the body, a parameter is a
command that takes nothing and returns a value of its type, so `[range]`
and `[days]` are calls.  The macro itself is in that scope too, so a
body may call it.

What is kept is the text of the line, and the line is read again each time
it runs, as a line typed at the prompt is.  A call to another macro is
therefore bound to that macro as it is defined at that moment, and a user
may define a macro again without defining again those that call it.  A
change can leave a body that no longer fits, because the macro it calls now
takes other arguments or returns another type.  When a macro is defined,
every body is read again to find these, and the user is told of each, with
the diagnostic: `OUTER can no longer be read:` and on the next line `***
Usage: IN[NER]`.  Such a macro stays defined, and stops at that line when it
runs, until it or the macro it calls is defined again.  The type that a
macro returns is the type of its last line, so it is worked out again at the
same time.

The macros are a parser at the front of the stack, above the system's
definitions, so a macro shadows a builtin of the same name.  A later
definition replaces an earlier one, and two macros may not accept the
same truncation.  A call to a macro is resolved by its signature like a
builtin's, and its body is evaluated in a scope where each parameter is
bound to the value the call gave it.  No other scope is looked in while
the body runs.  If `TIDY` has a parameter `kill` and calls `CLEAN`, a
`kill` in the body of `CLEAN` is still the command.

At the prompt, each line of the body is evaluated and printed as if
typed, with one prompt at the end, stopping where a line exits or fails.
When SEND or REPLY begins a message in the body, the subject and the text
are asked for once every line of the body has run.  If the body begins
several messages, each is asked for and filed before the next, in the order
in which they were begun.
In argument position, the macro returns the value of its last line, so
`[sweep]` fits wherever that type does, and a message that SEND or REPLY
began in the body is not collected.  One typed line can run at most
sixty-four macro lines, and reaching the limit prints `*** LOOP stopped
after 64 lines`.  `end` outside a definition is refused.

## In code

In the `ubbnode` crate:

- `definitions`: `Definitions::parse(kdl)` checks the commands and
  abbreviations once (at most one `*` in a name, no two accepting the
  same word, no special form).  The module also has `Command`, `Param`,
  `Qual`, `Check` and `Abbrev`; `Value` and `ValueType`; `Invocation`, a
  bound call; and `Diagnostic`.
- `definitions::bind`: `Bound`, and `Signature`, which is what a command
  set declares for each command.
- `definitions::read`: `read(line, &dyn Defined) -> Form` returns the
  tree, which is a `Call` bound to its command or a `Computed` form.  An
  `Arg` is a value, a call, or a widened call.  A `winnow` lexer splits
  the line into pieces.  `Defined` looks a word up, in one definitions
  list or the stack, and answers with a `Named`: a command or an
  abbreviation.
- `command::eval`: `Evaluated { value, control }`, `Control` (`Stay`,
  `Exit`, `Transition`, `Compose`), and `Outcome` (a value, or the
  `Expansion` a call stands for).
- `command::macros`: `Definition` (a `def` in progress), `Macro`,
  `Macros`, and `Expansion`'s scope.
- `command::stack::CommandStack`: `dispatch` reads, evaluates and prints
  a line.  `run` reads and evaluates it without printing, for the BBS,
  which takes the messages that SEND or REPLY began from the results before
  it prints them.  The stack owns the session's macros, which are looked
  up after the scope of the body that is running and before the parsers.
  A body's scope is pushed while it runs and popped after.  A step that
  fails, leaves, or reaches the limit ends the body and every body around
  it.
- `command::definitions_parser::DefinitionsParser`: a `CommandParser`
  over a definitions list and the command set bound to it.

The node's commands are definitions files under
`ubbnode/src/node/definitions/`, each bound to a command set in the
directory above: `node.kdl` (`NodeCommands`, `node_commands.rs`),
`station.kdl` (`StationCommands`, `station_commands.rs`), `ax25.kdl`,
`netrom.kdl`, `rose.kdl` and `flexnet.kdl` (`network_commands.rs`),
`wp.kdl`, `cms.kdl`, `mail.kdl`, `chat.kdl`, `convers.kdl` and `aprs.kdl`
(`service_commands.rs`), and, for a sysop, `sysop.kdl` (`SysopCommands`,
`sysop_commands.rs`) and `aprs_sysop.kdl` (`AprsSysopCommands`,
`service_commands.rs`).  `ui.kdl` has HELP, `?` and PASSWORD, which the
text UI reads before the stack.  `?` prints the names of the commands the
stack has, which each parser supplies (`CommandParser::names`).  `HELP`
or `?`  with a word looks the word up as a call would and prints that
command's usage and help line, or what an abbreviation stands for.  The
stack handles `def` and `end` itself: while a definition is open, every
line the UI is given goes to it.

The BBS's commands are in `ubbnode/src/bbs/definitions/bbs.kdl`, bound
to `BbsCommands` over the session's `Bbs`, with the LinBPQ spellings
as abbreviations.  `traffic.kdl` beside it has the commands of the traffic
queue ([traffic-queue](../../messagesd/design/traffic-queue.md)), which
`TrafficCommands` in `ubbnode/src/bbs/traffic.rs` runs.  Every caller has
them, and `messagesd` refuses the ones that need a handler to anyone who
is not one.  `sysop.kdl` has the sysop's commands
(`BbsSysopCommands`, `ubbnode/src/bbs/sysop.rs`), which are put on the
stack only for a sysop.  `ui.kdl` is the BBS text UI's own list, read
before the stack: HELP with `?`.  The BBS has its own macros on its
stack, and its `HELP` with a word prints the same as the node's.

The commands typed after a `/` in chat and in CONVERS are in `chat.kdl`
and `convers.kdl` under `ubbnode/src/session/mode/definitions/`, and are
run by `chat.rs` and `convers.rs` in the directory above.

## Not yet

- `if`, `else`, `for`, `while`, `until`: reserved, not evaluated.
