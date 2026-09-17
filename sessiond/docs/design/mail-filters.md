# Mail filters

usrv-dy2.5.  Every message entered here or arriving from a partner is
put to the operator's filters, which accept it, hold it for the sysop,
or refuse it.  This document is the specification; the tests in
`mail::filters` say the same in code.

## What a filter is given

A message as the filters see it: its kind (`P`, `B` or `T`), who it is
from, who it is to, the BBS it is at, its bulletin identifier, its
subject, its body and its length.

## What the operator writes

- **Patterns** on from, to, at and bid, each in two lists: one that
  refuses a message and one that holds it.  A pattern matches without
  regard to case; `*` stands for any run of characters and `?` for one.
- **Bad words**, which hold a message whose subject or body says one.
- **Rules** in the FBB style: an action (refuse, hold, accept), a kind
  or `*` for any, patterns for from, at, to and bid, where an empty
  pattern means any, and a length.
- **Refusals** outright: all bulletins, or anything addressed to `WP`.

## The decision

In this order, and the first that answers decides:

1. What the operator refuses outright is refused: a bulletin when
   bulletins are refused, and a message to `WP` when White Pages
   bulletins are refused.
2. The first rule that matches the message decides, unless it says
   accept, which means the rest of the rules have nothing to say.
3. A refusing pattern on from, to, at or bid refuses it.
4. A bad word, or a holding pattern, holds it.
5. Otherwise it is accepted.

A rule matches when the kind matches, every pattern it names matches,
and, where it names a length, the message is **at least** that long: a
rule with a length is how an operator refuses what is too big.  A
message with no bulletin identifier is not matched by a pattern on
identifiers.

## What changed

The length was compared the other way round, so a rule naming a length
matched only messages shorter than it, and an operator refusing
bulletins over ten thousand octets refused every small one instead.
