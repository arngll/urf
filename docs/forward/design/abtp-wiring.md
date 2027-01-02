# ABTP Session Wiring

## Overview

ABTP, the Authenticated Block Transfer Protocol, carries mail in both
directions between two BBSs.  It is authenticated with a session key
that the two agree on in an SRP-6a exchange.  The protocol layer
(`forward/src/abtp/`) provides a sans-IO state machine (`AbtpSession`),
COBS framing (`framing::frames`), and frames authenticated with
HMAC-SHA256.  This document describes how that protocol is connected to
the session modes and the message store.

## Architecture

### Two Paths

Like FBB forwarding, ABTP starts in one of two ways:

1. **Inbound**: a remote station connects to us.  The session is a
   `Mode` of ubbnode, entered through `Next::Abtp`.
2. **Outbound**: we connect to a remote ABTP endpoint.  The session is a
   process of its own, `rfmsgsfwd`, as an outgoing FBB session is
   ([rfmsgsfwd](../../rfmsgsfwd/design/rfmsgsfwd.md)), and does not use
   the `Mode` trait.

### Inbound: AbtpMode

`AbtpMode` is an ephemeral session mode.  A call to one of the addresses
of the `abtp` service reaches `Service::Abtp`.  stationd's router then
starts `ubbnode abtp`, and that program begins in `Next::Abtp`.  Nothing
else enters the mode.

`Maker::abtp(state)` asks `messagesd` whether the caller is a
partner (`Handle::is_partner` in `messagesd_client::forward`), and a caller
that no `forward_remote` block names is disconnected.  The TTY of a
session that starts in `Next::Abtp` is raw from the first byte, so no
line processing touches the caller's frames before the mode runs.

`AbtpMode::run`:
1. Set the TTY to `Mode::Raw`, because the transport is binary.
2. Run the SRP-6a exchange described below, then create
   `urf_forward::abtp::Inbound` with the session key.
3. Loop: read raw bytes, decode the COBS framing, call
   `inbound.on_frame()` and perform the steps it returns.  A
   `Step::Send` frame is written to the circuit.  For each complete
   message, call `Handle::store` and then `inbound.stored(..)` with the
   outcome, and send the frames that returns.  A message that was stored
   or was already known is acknowledged, and one that the store cannot
   keep is refused with the reason.
4. On a disconnect, a frame under another key, or a protocol error, set
   the TTY back to `Mode::Cooked` and end the session.

Steps 2 and 3 are `answer` in `ubbnode/src/session/mode/abtp/answering.rs`,
which the mode calls.

### Outbound: ABTP Forward

`rfmsgsfwd` runs `abtp::session` (`rfmsgsfwd/src/abtp.rs`)
instead of the FBB session when the partner's block has `abtp`.  It dials
`abtp.id`, or the partner's own callsign when there is none, in the way
`via` says.  A partner with `send_new` gets a session as soon as a
message is routed to it, and every partner gets one on its
`fwd_interval` if anything is queued for it.  An ABTP caller only sends,
so a session with an empty queue would carry nothing.  `FWD <partner>
NOW` calls the partner even so.

An ABTP forward has the same steps as an FBB one:

1. `Forward::run`, which places the call for FBB too, opens the session's
   `Ledger` and connects to the partner.  The SRP-6a exchange follows,
   in which we are the caller and use the password in the partner's
   block.
2. Build `urf_forward::abtp::Outbound` from the transmit queue with the
   session key.
3. Perform its steps: send frames to the circuit, enter the message of
   each `MarkForwarded` in the `Ledger` and have it confirmed, and log
   each refusal, which the `Ledger` notes as the partner's answer.  If `messagesd` cannot confirm a message, the session
   goes on, as an FBB one does
   ([forward-session](../../messagesd/design/forward-session.md)).
4. Read the circuit, decode the COBS framing, call `outbound.on_frame()`
   and perform the steps, until `Done`.  Each time the partner has been
   silent for `RETRANSMIT_WAIT` (one minute), `outbound.on_timeout()`
   retransmits part of the transfer in flight (see Retransmission).  If
   the partner is silent for `ANSWER_WAIT` (five minutes), resets the
   circuit or hangs up, the session ends and the number of messages
   still unanswered is logged.  Those messages stay queued.  Both times
   are counted from when our output has gone out
   ([forward-session](../../messagesd/design/forward-session.md), "When a
   Partner Is Quiet").
5. `messagesd_client::forward::session::finish` enters in the `Ledger`
   whether the session was completed and hangs up.  `Forward::run` then
   closes the `Ledger`.

### Message Framing over ABTP

ABTP is the transport, and carries octets without looking at them.  What
a mail message is written as is a format of its own, the envelope
(`forward/src/envelope.rs`), which stands beside the transport
(`forward/src/abtp/`) as the B2 container stands beside FBB's block
transfer.  `Outbound` and `Inbound` join the two: they put a message in
an envelope and give its octets to an `AbtpSession`, and read the
envelope from the octets that a session delivers.

Each mail message is one ABTP transfer, in which every frame's type byte
is 3, for mail.  The transfer's INIT gives the octets of the BID as the
filename, and the CRC-32 of the whole payload.  The payload is the
envelope, with the metadata first, then the message, then its files:

```text
[envelope header: JSON metadata]
\0
[message body bytes]
[bytes of the first file]
[bytes of the second file]
...
```

The header's fields are `from`, `to`, `at`, `bid`, `subject`, `msg_type`
(`P`, `B` or `T`), `length` and `files`.  `length` is the number of
octets in the body.  `files` lists the message's files in the order in
which their octets follow the body, and gives the `name`, the
`content_type` and the `length` of each; it is empty for a message that
has none.  A NUL cannot occur inside JSON, so the first NUL is the
separator.  The lengths must add up to exactly the octets that follow it,
and a payload in which they do not is refused.

The `bid` is written with one character for each octet of the BID, the
character whose number the octet is.  A BID in ASCII reads as itself, and the
octet 0xDC is written `Ü`, which JSON may also spell `\u00dc`.  The receiver
turns each character back into its octet, and refuses a `bid` with a character
above U+00FF.  Every BID therefore arrives as the octets it was sent with.
It must, because the BID is how a station knows that it already has a
message.

A JSON string is UTF-8, so the rest of the header's text goes with U+FFFD in
place of what is not UTF-8.  The body and the files are octets and go as
they are.  The receiver stores the files as the
message's attachments, as it does those of a B2 container, and puts a
space in place of a control character in a content type, as it does in a
subject and in a file's name.

### Acknowledgment

The receiver answers every transfer.  It sends a frame flagged `ACK`,
whose payload is the CRC-32 of what it kept, once the message is in the
store, the store is found to know its BID already, or the filters have
refused it.  `Handle::store` decides which of these applies, as it does
for the FBB answerer.  When the receiver cannot keep the message,
because the CRC is not the one announced, the payload is not an
envelope, or the store failed, it sends a `NAK` with the reason.  The
sender logs the octets of the reason.  It marks a message forwarded only
on an `ACK` naming the CRC it sent, and a refused message stays queued.

The sender numbers its transfers from 0 in a session.  The INIT carries
the number in its sequence field, and the receiver's `ACK` or `NAK`
carries the number of the transfer it answers.  The sender accepts only
the first answer that carries the number of the transfer in flight, and
drops an answer to an earlier transfer or a second answer to this one.

### Retransmission

A transfer's data frames are numbered from 0.  A frame that arrives past
a gap is buffered, and the receiver does not ask for the missing frames
at once.  It asks when a frame past the gap arrives a second time, when
the last frame (`EOT`) arrives and frames before it have not been heard,
or when a frame arrives more than `WINDOW` ahead of the next it expects,
which it cannot buffer.  After some losses, no frame arrives that would
prompt the receiver to ask: a lost frame that nothing follows, a lost
INIT, a lost request and a lost answer.  For these the sender keeps a
retransmit timer.  From the last frame of a transfer until its answer,
each time the partner has been silent for `RETRANSMIT_WAIT`, the sender
sends the INIT and the last frame again (`AbtpSession::on_timeout`):

- A receiver that never heard the INIT now begins the transfer, and asks
  for the frames before the last.
- A receiver part way through the transfer ignores the INIT, which it
  already has.  The last frame completes the transfer, or makes the
  receiver ask again for what is missing.
- A receiver that has answered the transfer gives the same answer to the
  repeated INIT.  One that has the whole transfer but has not answered
  yet ignores the INIT.  A data frame that arrives when no transfer has
  begun is dropped.

The timer starts when the frames have gone out and not when they were
queued, since otherwise a long transfer over a slow link would be followed by
copies of frames that the partner has yet to receive.

The timer is a minute so that the sender retransmits four times before
it gives up on a partner that has been silent for `ANSWER_WAIT`.  Over a
circuit that loses no frames, the timer fires only when a partner takes
more than a minute to answer, and then costs only the INIT and one
frame.

### Flow control

The sender keeps what it has sent for retransmission, and the receiver
buffers at most `WINDOW` (64) frames ahead of the next it expects.
Without flow control, a transfer longer than the sender's cache could
lose an early frame for good.  The sender therefore never sends more
than `WINDOW` frames past the receiver's progress.  The rest of a
transfer waits in the session, and is sent as the receiver reports
progress.

- **Progress.**  The receiver reports the next sequence it expects every
  `WINDOW / 2` frames delivered in order, and whenever a frame it has
  already delivered arrives again.  The report is a retransmit request
  that lists no sequence numbers.  It needs none, because its
  `retx_index` already carries the next expected sequence.  A sender
  that is holding nothing back sends nothing in response.
- **The window.**  A frame is sent only while it is fewer than `WINDOW`
  past the receiver's progress.  The frames after it are held, and are
  sent in order as reports move the progress on.  A retransmit request
  that asks for frames moves the progress too.
- **The cache.**  The sender keeps every frame it has sent from the
  receiver's progress on, and discards a frame once the progress passes
  it, so it always has the frames that the receiver may ask for.
- **A full window.**  When the window is full and the partner is silent
  for `RETRANSMIT_WAIT`, the sender sends the INIT and the last frame it
  sent again (`AbtpSession::on_timeout`).  A receiver that never heard
  the INIT now begins the transfer.  One that has delivered the frame
  reports its progress, and one that has buffered it past a gap asks for
  the missing frames before it.

A transfer over a link that loses no frames never waits for the timer,
because a report comes back every half window, before the window fills.

### Sequencers

`urf_forward::abtp::Outbound` takes the transmit queue and sends one
message at a time, moving to the next on `ACK` or `NAK`.  It yields
`Step::Send` (a frame to write), `Step::MarkForwarded`, `Step::Refused`
and `Step::Done`.  `urf_forward::abtp::Inbound` accepts the transfers and
yields `Step::Send` and `Step::Store(delivery)`, which holds the message
as a `urf_mail::Delivery`.  Its caller reports the outcome with
`stored(Ok(()))` or `stored(Err(reason))` and sends the frames that call
returns.  Both are sans-IO over `AbtpSession`.  The code around them
only moves bytes and calls handles, as `rfmsgsfwd/src/session.rs` does
over `urf_forward::session`.

### SRP-6a Key Exchange

The exchange (`urf_forward::abtp::handshake`, sans-IO over
`userd_client::srp`) takes place on the raw circuit, COBS-framed,
before the first ABTP frame.  Each of its messages begins with a type
byte:

1. `0x01`: the caller's callsign and SSID.
2. `0x02`: the salt and `B`.  The answerer looks up the caller's SRP
   verifier through `userd`, where the BBS `PASSWORD` command and
   the sysop's mail admin write it.  A password belongs to a callsign,
   so a caller at `KZ2X-7` is looked up as `KZ2X`, and gives SRP that
   callsign as its user name.
3. `0x03`: `A` and the caller's proof `M1`.
4. `0x04`: the answerer's proof `M2`.  At any step the answer may
   instead be `0x05`, a refusal with its reason.

Both sides take the SHA-256 of the premaster secret as the session key.
The answerer refuses a hello that does not name the session's caller,
and a caller with no password here.  A wrong password makes the proof
wrong, so it is refused as a bad proof.  If `userd` does not give the
challenge or check the proof within five seconds
(`userd_client::unless_answered`), the refusal says that the station
cannot check who the caller is right now and to call again later.  A
caller that no `forward_remote` block names never gets this far:
`Maker::abtp` hangs up on it before the exchange begins.  The two
stations share no configured secret, because the caller holds a password
and the answerer holds only a verifier.

## Configuration

ABTP answers at a callsign of its own, as every other service does, so
that no banner, prompt or line discipline touches the binary stream:

```kdl
services {
    bbs {
        abtp {
            address ax25 "N7LEM-3"
            address netrom "LEMABT" quality=200
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
```

`urf_config::destinations::Destinations` gives `Service::Abtp` for those
addresses, and the router starts the session described above.  A `tcp` address in the
block is refused when the configuration is read.  It would be answered by
`telnet`, which prompts the caller to log in, and a partner's first bytes
are a COBS frame.

The caller's block names the password it proves to that partner.  It
also names the callsign to dial, if that is not the partner's own:

```kdl
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp password="s3cret" id="VK2DOT-3"
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
```

On the answering station the caller must be a BBS user who has a
password.  The sysop sets the first one in the mail admin, and a user
who has proved their callsign can change it with `PASSWORD` in the BBS.
A `forward_remote` block must also name the caller, which is what
`Handle::is_partner` checks, and a caller that no block names is
disconnected before the handshake.  `urf_mail::abtp::Password` and
`urf_mail::abtp::Key` never print their contents.
