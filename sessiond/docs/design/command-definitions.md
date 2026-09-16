# Command definitions in KDL

DRAFT for Dan's decision, 2026-09-17 (usrv-6dh).  How a command is
declared, cross-referenced against the three declaration languages
the survey (`/home/cross/bbs-command-language.md`) took the semantics
from: VMS DCL command tables (CDU, the `.CLD` language), AS/400 CL
command definition (`CMD`/`PARM`/`DEP`), and PRIMOS CPL `&ARGS`.

## Rulings so far (Dan, 2026-09-16)

- The reader parses a line into a tree.  "Verb" is fine; a table is
  "definitions"; a table row is a "command".
- The first piece of a command may itself be something that evaluates
  to a command: `[[random list scan] from [me] to [blah]]`.
- `BYE` is a command whose evaluation exits the REPL, with whatever
  that entails: closing the connection, or returning to the node.
- Macro bodies end with `end`, not `/ex`.  A few keywords are special
  forms, reserved, and never command names: `if`, `for`, `until`,
  `while`, `def`, `end`, `else`, and their kin.
- A macro parameter is referenced as `[name]`, a call in the macro's
  own scope; a macro is a function call expanded at read time.
- The `&` directives are not needed; the signature goes with the name.

## The three sources, side by side

The same command, `list`: a message range, a since-date, a sender,
a flag, and a page size with a default.

**DCL, CDU `.CLD`** (`DEFINE VERB`, `PARAMETER`, `QUALIFIER`,
`VALUE(...)`, `DISALLOW`; abbreviation in DCL is by unique prefix,
which the survey rejects in favour of a declared `*`):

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
truncation with `*`.  Its arguments are declared inside `args`, in
order: `param` nodes are positional, `qual` nodes are qualifiers, and
a constraint over several of them is a node that nests them, so the
grouping is visible in the text.  A fact that is one value is a
property; one that is long, or that has structure, is a child.  Help
text may be written either way.

```kdl
command "li*st" returns="msglist" help="List messages" {
    args {
        param "range" type="msglist" default="[new]" help="Which messages"
        qual "si*nce" type="date" help="Only since this date"
        qual "fr*om" type="callsign" help="Only from this station"
        qual "mi*ne" type="bool" default=#false help="Only mine"
        qual "pa*ge" type="int" default=1500 range="0..65535" help="Bytes per page"
    }
}

command "s*end" {
    help "Send a message to a station, or a bulletin to a category"
    args {
        param "to" type="callsign" help="The station, or the bulletin category"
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

command "b*ye" help="Leave" exits=#true

abbrev "SP" "send /personal"
abbrev "SB" "send /bulletin"
abbrev "ST" "send /traffic"
abbrev "LM" "list /mine"
abbrev "LN" "list [new]"
```

A command with no value omits `returns`, or writes `returns {}`, the
empty tuple; the two are the same declaration.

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
| `values="a" "b"` | `DEFINE TYPE` keyword list | `RSTD(*YES) VALUES()` | (none) |
| `special "*ALL" "1-"` | (none) | `SPCVAL()` | (none) |
| `exclusive { qual … }` | `DISALLOW A AND B` | `DEP ... NBRTRUE(*EQ 1)` | (none) |
| `requires "from" when="since"` | `DISALLOW SINCE AND NOT FROM` | `DEP CTL(SINCE) PARM(FROM)` | (none) |
| `abbrev "SP" "send /personal"` | `SYNONYM` (name only) | (none) | PRIMOS `ABBREV` |
| `*` for the least truncation | (survey) | (none: 3-letter conventions) | (none) |
| `exits=#true` | (none) | (none) | (none) |
| `special=#true` | (none) | (none) | `&IF`, `&DO` are the interpreter's |

Decisions this proposes, for ruling:

- **Types are a closed set the reader knows**: `int`, `word`, `text`,
  `callsign`, `date`, `msglist`, `bool`, and `command` (for a first
  piece that evaluates to a command).  CDU's `DEFINE TYPE` keyword
  lists become `values=` on a `word` parameter; CL's `*LGL` is
  `bool`.  No user-defined types now.
- **Flags are `bool`**: `/mine` is `/mine=yes`, and `/mine=no` has a
  second spelling, `/nomine`, CDU's negated qualifier: a word
  beginning with `/no` that names no qualifier, whose remainder names
  a boolean qualifier by its truncation rule, is that qualifier with
  the value false.  This retires the untyped flag and the "nothing"
  value: a value is always of a type.
- **A constraint nests what it constrains**: `exclusive { qual …
  qual … }` declares that at most one of the qualifiers inside it may
  be given, a "one of" over its children, where CDU writes `DISALLOW
  A AND B` and CL `DEP ... NBRTRUE`.  The nesting is what makes the
  grouping visible, and it is where sub-qualifiers would go: a
  qualifier that has qualifiers of its own declares them inside its
  node.  `requires`, a qualifier that must accompany another, is the
  other constraint the FBB set needs.
- **Occurrence counts** are `min`/`max` on a `param`, as CL has them;
  `repeats` goes.  A parameter with `default` or `min=0` is optional.
- **Abbreviations are a form of their own**, PRIMOS `ABBREV`:
  `abbrev "SP" "send /personal"` is a short macro with no parameters,
  expanded in command position at read time with the rest of the
  line appended, so `SP K1ABC` reads as `send /personal K1ABC`.  The
  FBB command set is then a system-owned definitions list of
  commands plus a system-owned list of abbreviations, both at the
  bottom of the stack; a user's own abbreviations sit above and
  shadow them, as a user's macros do.
- **`exits=#true`** marks a command whose evaluation leaves the REPL;
  what that means, closing the connection or returning to the node,
  is the operation's.  It is a declaration so help can say it and so
  a macro body can be checked for it at definition time.
- **Special forms are declared, not implemented as commands**: `def`,
  `end`, `if`, `else`, `for`, `while`, `until` are reserved by the
  reader, may not be redefined by a definitions file or a macro, and
  are evaluated by their own rules.  A definitions file names them
  only so that `help` can list them; `special=#true` is not a
  handler.
- **Macro signatures use the same grammar in one line**, a CPL habit
  worth keeping, and it is the KDL spelled short: `def sw*eep
  range:msglist who:callsign=n7lem /da*ys:int=30 /mi*ne:bool`, ending
  with `end`.  A macro is a `command` node too, one the user wrote;
  the export that recreates a user's macros is the `def` line and
  the body.
- **A computed first piece** (`[[random list scan] from [me]]`) means
  the reader cannot bind the following pieces to a definition until
  the operator is known.  Such a node is read as an operator
  expression plus its unbound pieces, and binding happens at eval
  once the operator has a value of type `command`.  A literal first
  word is bound at read, as now.

## Properties or children

Ruled (Dan, 2026-09-17): both forms are permitted for help text.  A
short help text is a property on the node it describes, which reads
better on one line, and a long one is a child node.  The loader
accepts either.  `returns` is a type tag and is a property, or the
child `returns {}` for a command with no value.

## What this does not settle

Which parameters take `values=` and `special=` in the FBB set; the
help text for each; whether `requires` needs a `when=` at all or
`exclusive` with a required member says the same thing.  Those are
the vocabulary talk.
