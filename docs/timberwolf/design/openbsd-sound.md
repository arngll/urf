# Sound on OpenBSD

timberwolf reaches a sound card on OpenBSD through sndio, which is OpenBSD's
audio system.  On the other systems it uses the library cpal, which has no
support for sndio.  The module `timberwolf/audio/src/sndio.rs` implements cpal's
traits over sndio, and the rest of timberwolf is the same on every system.

## How sndio works

Programs use sound through the library `libsndio`, which is part of OpenBSD.  A
program names a device by a descriptor.  `snd/0` is the first card as the
server `sndiod` shares it, and `rsnd/0` is the same card without the server,
for one program alone.  `default` means what the environment says, or
`snd/default`, or `rsnd/0`.  The server converts between the format that a
program asks for and the one that the card has.

A program opens a device for playing, for recording or for both, agrees on the
format, starts it, and then writes and reads samples.  There are no callbacks
for the samples.  The library can say how many frames have been played or
recorded since the start, by calling a function that the program registers with
`sio_onmove`.

Three things were measured on OpenBSD 8.0, with an emulated AC97 card:

* One program can hold a stream for playing and another for recording on the
  same card at the same time, each opened by itself.  Both took 48 kHz, 16 bits
  and one channel, with a block of 480 frames (10 ms) and a buffer of 12,480
  frames from end to end.
* If a program writes sound and then nothing more, all of the sound is played.
  The count of played frames stops short of the end, though, by 7,200 to 7,680
  frames in the runs measured.  If the program goes on writing silence, the
  count goes on too.
* What a program plays on `snd/default` can be recorded from a monitor device,
  if `sndiod` was started with one.  That gives the tests a cable between two
  programs that needs no hardware.

The second point matters for PTT.  timberwolf unkeys the radio when the card has
played everything, and it would wait in vain for a count that has stopped.

## Recording is muted by default

OpenBSD mutes recording on every card unless `kern.audio.record` is 1 or the
card's own `record.enable` says `on`.  A muted card gives no error.  It delivers
samples at the usual rate, and all of them are silence.

timberwolf would take that for a quiet channel.  Carrier detect would read clear
at all times, and timberwolf would transmit over stations that it could not
hear.  It must therefore not use a card whose recording is muted.

timberwolf asks the system before it opens a card, and does not start if
recording is muted.  The error names the setting:

```
channel '2m': recording is muted on this system, so the channel would always
seem clear; set kern.audio.record=1 in /etc/sysctl.conf
```

It asks again each time it reopens a card that has stopped, so a card is not
taken back into use if recording has been muted since the start.

It reads `kern.audio.record` with `sysctl`.  It does not read the card's own
`record.enable`, which needs access to the audio control device that a program
using `sndiod` does not have.  An operator who has muted recording in general
and enabled it for one card has to set `kern.audio.record` as well.  The reverse
case, where recording is enabled in general and muted for the one card, is not
noticed.

## Options

1. **Implement cpal's traits for sndio, in `twaudio`.**  cpal describes a sound
   system by the traits `HostTrait`, `DeviceTrait` and `StreamTrait`, and the
   code in `cpal_backend.rs` that opens streams, sizes the ring buffers and
   keeps track of what has been played is written against those traits.  Its
   tests use an implementation of their own.  A module for OpenBSD implements
   them, and the rest does not change.

2. **Write a second `AudioBackend`.**  It would read and write sndio's buffers
   without cpal's types.  sndio has no callbacks, so at first sight this needs
   no thread and no ring buffer.  But someone has to go on writing silence
   between transmissions, or the count of played frames stops, so a thread is
   needed after all.  The backend would then repeat what `cpal_backend.rs`
   has: the ring buffers, their sizes, and the record of what is still sounding.

3. **Add sndio to cpal itself.**  Every program that uses cpal would gain by it.
   It depends on cpal's maintainers and their releases.

4. **Have no sound on OpenBSD.**  A station on OpenBSD would run its modem on
   another machine.

## Decision

Option 1.  It adds only what differs, and the code that decides when the radio
may unkey is the same on every system.  The module implements cpal's own traits,
so it could be offered to cpal later.

## How it works

`timberwolf/audio/src/sndio.rs` is compiled on OpenBSD only, and
`cpal_backend.rs` uses it there in place of cpal's own host.  Each stream has a
thread.  The thread of an output calls the output's callback for a block of 480
frames, writes the block to sndio, and waits until sndio takes more.  The
callback fills a block with silence when there is nothing to send, so the count
of played frames never stops.  The thread of an input waits for a block and gives
it to the input's callback.

Neither thread waits for sndio longer than 100 ms at a time, and between waits it
looks whether the stream has been closed.  Closing a stream therefore ends its
thread even if the card no longer takes or delivers anything.  What an output has
not yet played is then discarded.

cpal tells an output's callback when the block it fills will be heard, and
timberwolf computes from that how long the card still has to play.  The thread
has the two numbers this needs: the frames it has written and the frames that
sndio says have been played.  The difference between them, at the sample rate, is
the delay.

With the buffer measured above, a burst begins to sound up to 270 ms after the
radio is keyed: the 260 ms of silence in sndio's buffer and a block that the
thread holds are played first.  The half second that a burst leaves for this (see
"The period of the sound card" in [dcd-streaming](dcd-streaming.md)) covers it.
An operator who gives `sndiod` a longer buffer with `-b` lengthens the delay.

The samples are 16-bit integers, which every card has, and the thread converts
them to and from the floating-point samples that timberwolf uses.  The stream
asks for the sample rate and the number of channels in the configuration, and
fails to open if sndio gives others.

If the device goes away, sndio's calls fail.  The thread reports one error and
ends.  The reader then finds that no samples arrive and opens the card again,
as [dcd-streaming](dcd-streaming.md) describes under "When the sound card
stops".

## Naming a device

sndio cannot list devices.  `--list-devices` shows `default` and those of
`snd/0` to `snd/7` that can be opened.  The `device` of a channel takes any
descriptor that sndio takes.

A channel opens its device once for playing and once for recording.  According to
`audio(4)`, only one open at a time is possible on a raw device such as
`rsnd/0`, so a channel needs `sndiod`.  An operator who wants no other program to
play sound over the radio gives the radio's card a name of its own in `sndiod`,
for instance with `-f rsnd/0 -s default -f rsnd/1 -s radio`, and sets the
channel's `device` to `snd/radio`.  Other programs use `snd/default` unless they
are told otherwise.

## Testing

The conversion of samples, the delay and the message about muted recording are
tested without a card.  A test that is run on OpenBSD plays a frame into a
monitor device and decodes it, which covers sending and receiving together.  It
is ignored unless it is asked for, because it needs a `sndiod` that was started
with `-s default -m play,mon -s mon`.
