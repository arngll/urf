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
  pattern means any, and a minimum length (`min_len`). Missing or empty
  patterns become `None` at the configuration boundary; matching does
  not interpret empty strings. A zero or omitted `min_len` means any
  length. The former `max_len` key is now named `min_len` to match its
  meaning.
- **Refusals** outright: all bulletins, or anything addressed to `WP`.
- **The sender's callsign** is checked: a message whose sender is not
  a callsign (up to six letters and digits) is refused, unless the
  operator has said not to check (`dont_check_from_call`).

## The decision

In this order, and the first that answers decides:

1. What the operator refuses outright is refused: a bulletin when
   bulletins are refused, a message to `WP` when White Pages
   bulletins are refused, and a message whose sender is not a
   callsign unless the operator has turned that check off.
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

## Holding a user's mail

A station whose mail should wait for the sysop is named in
`hold_to`, and the station's own mail in `hold_from`.  What follows
is the same for either: the message is stored held rather than
delivered, the sysop is sent a notice naming its number, and the mail
admin's **unhold** releases it.

BPQMail answered this a second way, with a per-user `F_HOLDMAIL` bit
in the user record, and ubbnode stored that bit and held nothing with it
(usrv-dy2.10.1, usrv-gac).  The filters are the answer: they say who
is held in one place an operator can read, they hold by sender and by
recipient rather than only by recipient, and they are already what
the held message, the notice and the release are built on.  A per-user
bit would be a second place to look and a second thing to keep true.

## Refusing before the body comes

An FBB proposal names a message's kind, its sender, its recipient, its
BBS and its size before a byte of the body is sent, which is
everything a rule needs but the words in it.  A proposal a rule would
reject is therefore declined at the proposal, not after the transfer:
the partner sends the next message instead, and the channel is not
spent on something that was going to be thrown away.  A rule naming a
length is how an operator refuses what is too big, and this is where
that refusal is worth having.

A rule that turns on a bad word cannot fire here, since the body has
not arrived; such a message is taken and then held, as it always was.
A proposal a rule would *hold* is also taken: holding is something to
do with a message, not a reason to refuse one.
