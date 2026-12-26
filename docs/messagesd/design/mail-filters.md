# Mail filters

Every message that is entered here or arrives from a partner is checked
against the operator's filters, which accept it, hold it for the sysop,
or refuse it.  This document is the specification.  The tests in
`messagesd::filters` check the code against it.

## What a filter is given

A filter sees a message's kind (`P`, `B` or `T`), who it is from, who it
is to, the BBS it is addressed at, its bulletin identifier (BID), its
subject, its body and its length.

## What the operator writes

- **Patterns** on from, to, at and bid.  Each has two lists, one of
  patterns that refuse a message and one of patterns that hold it.  A
  pattern matches without regard to case; `*` stands for any run of
  characters and `?` for one.
- **Bad words**.  A message is held if its subject or body contains one.
- **Rules** in the FBB style.  A rule has an action (refuse, hold,
  accept), a kind or `*` for any, patterns for from, at, to and bid, and
  a minimum length (`min_len`).  An empty pattern means any, and a
  `min_len` that is zero or omitted means any length.  The configuration
  parser turns a missing or empty pattern into `None`, so the code that
  matches rules never has to interpret an empty string.
- **Outright refusals**, of all bulletins or of anything addressed to
  `WP`.
- **The sender's callsign** check.  A message whose sender is a station
  and not a callsign (up to six letters and digits) is refused, unless
  the operator has turned the check off with `dont_check_from_call`.  A
  sender that is an email address has no callsign and is not checked;
  the patterns on from match it as it is written, `SMTP:user@domain`.

## The decision

These steps are tried in order, and the first that applies decides:

1. A bulletin is refused if the operator refuses bulletins, and a
   message to `WP` if the operator refuses White Pages bulletins.  A
   message whose sender is a station and not a callsign is refused unless
   the operator has turned that check off.
2. The first rule that matches the message decides, unless its action is
   accept.  In that case no further rule is tried, but the message still
   has to pass the steps below.
3. If a refusing pattern on from, to, at or bid matches, the message is
   refused.
4. If it contains a bad word, or a holding pattern matches, it is held.
5. Otherwise it is accepted.

A rule matches when the kind matches, every pattern it has matches, and,
if it has a length, the message is **at least** that long.  An operator
can therefore refuse messages that are too big with a rule that has a
length.  A pattern on the bulletin identifier never matches a message
that has none.

## Holding a user's mail

An operator who wants a station's mail to wait for the sysop lists the
station in `hold_to`, for mail addressed to it, or in `hold_from`, for
mail it sends.  Both work the same way: the message is stored held
rather than delivered, the sysop is sent a notice with its number, and
**unhold** in the mail admin releases it.  Until then only the sysop and
the sender can read it or see it in a listing
([who may read a message](../../design/bbs-controller.md)).

BPQMail has a second way to do this, a per-user `F_HOLDMAIL` bit in the
user record.  ubbnode has no such bit, because the filters cover the
case and do more.  They list everyone whose mail is held in one place,
where an operator can read it, and they can hold by sender as well as by
recipient.  Holding, the notice and the release are already built on
them.  A per-user bit would give the operator a second place to look,
and a second setting to keep consistent with the first.

## Refusing before the body comes

An `FA` or `FB` proposal gives a message's kind, sender, recipient, BBS,
BID and size before any of the body is sent.  That is everything a rule
needs, so a message that a rule would reject is declined at the proposal
rather than after the transfer.  The partner goes on to its next
message, and no channel time is spent on one that would have been thrown
away.  This matters most for a rule with a length, since the messages it
refuses are the big ones.

An `FC` proposal, which offers a message in the B2 format, gives only
the BID and the sizes.  The rest is in the header of the B2 message, so
such a proposal is declined only when its BID is already known, and the
filters refuse the message once it has arrived.

A bad word cannot be found at this point, because the body has not
arrived, so a message that contains one is accepted and then held.  A
proposal that a rule would *hold* is also accepted, because a message
has to be received before it can be held.
