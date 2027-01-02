# Interop Gaps

This document lists what packetd lacks, or has not been shown to do,
when it talks to other AX.25 and NET/ROM implementations, and compares
its features with theirs.  The comparison is based on an audit in March
2026 of the implementations listed under Sources.  How packetd does what
is described here is in the
[architecture](design/ax25-netrom-architecture.md).

## What remains

### Peers no live test covers

`tools/interop.sh` runs packetd against LinBPQ, JNOS2, Direwolf's link
layer, OpenTNC, and the Linux kernel's AX.25, NET/ROM and ROSE.

The kernel's protocols are the out-of-tree modules, which run in a QEMU
guest linked to packetd over AXUDP (`interop/tests/linux/packetd`).
Calls cross in both directions in each of the three protocols.  When
packetd calls a callsign that has a listening socket, the kernel does
not answer packetd's XID.  When packetd calls the callsign of the
kernel's NET/ROM node, the kernel answers the XID with DM.  In both
cases packetd then sends SABME, the kernel answers it with UA, and the
link runs at modulo 128.  The same tests reproduce the kernel's
departures from the standards that [the
errata](../design/linux-ax25-errata.md) list.  In AX.25 alone, a call
and a UI frame also cross in each direction over audio, with timberwolf
as packetd's modem and the kernel attached to Direwolf's KISS terminal
(`packetd/audio.rs`).

Most of the Direwolf tests (`interop/tests/direwolf/packetd`) run
against a corrected copy of Direwolf 1.8.2.  They reach Direwolf over a
network KISS channel, and Direwolf as released runs connected mode only
on the channels of its own modems.  Its link layer is not changed;
[tools.md](../design/tools.md) says what is.  The others
(`packetd/audio.rs`) run against Direwolf 1.7 as Debian packages it, and
reach it over audio.  timberwolf is packetd's modem there, and both
modems run in the Linux guest.  At 1200 bit/s with plain HDLC they place
a call from each end and send a UI frame each way, and packetd also
calls Direwolf in FX.25, in IL2P, and at 9600 bit/s with plain HDLC.
They lose no frames; the tests against OpenTNC are the ones that lose
frames over audio.

OpenTNC (`interop/tests/opentnc/packetd`) is tested as a station on the
air and not as a KISS TNC.  It has a modem and an AX.25 of its own, and
packetd reaches it over audio through timberwolf, both in the Linux
guest.  The tests run OpenTNC 8.4.1 built for a PC, which has 1200 bit/s
AFSK only; [tools.md](../design/tools.md) says what is corrected in that
build.  packetd calls it in plain HDLC, in FX.25 and in IL2P with the
CRC, each time with an XID exchange and then a SABME.  OpenTNC answers
the XID that comes before the link, and when it is told to use FX.25 it
still sends that one answer in plain HDLC.  OpenTNC calls packetd with a
SABM and with a SABME, and after a SABME it sends an XID of its own on
the link, which packetd answers.

Two of the tests lose frames.  In one OpenTNC discards a third of the
frames it hears, and asks packetd for each of them with SREJ.  In the
other it spoils the check sequence of a fifth of the frames it sends, and
packetd asks for them again and delivers the whole text.  packetd asks
with SREJ, and with REJ when more than half a window is missing at
once.

Direwolf does not answer an XID from a station with which it has no
link.  A call from packetd therefore waits out two XIDs before it sends
SABME and the link comes up at modulo 128.  packetd then sends its XID
again on the link, where Direwolf answers it.  An operator can avoid the
wait by naming Direwolf as `v22-`.

Among the implementations that are not urf's own, Direwolf, the kernel
and JNOS2 with VE4KLM's patch run modulo 128, and all three do so on a
bare SABME.  What happens to XID on such a link differs:

- Direwolf exchanges XID whichever end called.  When it calls, it sends
  its XID command after the UA, and when packetd calls, it answers
  packetd's.
- JNOS2 answers packetd's XID too, with fixed values of its own.
- The kernel ignores it.

LinBPQ exchanges XID and stays at modulo 8.  packetd's own way of
calling is to exchange XID before the SABME and to settle on modulo 128
in that exchange.  Besides packetd itself, only OpenTNC answers that
first XID.

packetd offers SREJ, the multi-frame form of SREJ, and REJ in every XID
command it sends.  The Direwolf tests lose I frames in each direction
after an XID exchange, and whichever end missed them asks for them with
SREJ, using a single SREJ for two frames in a row.  LinBPQ also asks
packetd with SREJ after an exchange, and packetd sends only the missing
frame.  When it is packetd that asks, LinBPQ sends the missing frame at
once.  packetd answers a poll with an SREJ for the frame it is still
missing.  If the answer were an RR, LinBPQ would send the missing frame
again together with all those after it.  LinBPQ sends a copy for every
SREJ it hears with F set, so in the test the missing frame is sent
twice, but the frames after it are not sent again.

The following have been tested only between packetd stations, or against
a peer that the tests drive:

- **DAMA slave.**  Neither LinBPQ nor the Linux kernel is a DAMA
  master, so no real master has polled it.
- **ARNGLL**.

### A TNC that sends an N(R) nobody can account for

packetd treats such an N(R) as error J, as the specification says.
Direwolf ignores it, for the sake of TNCs with faulty firmware.  The
LinBPQ tests pass without that tolerance.  If a TNC that needs it turns
up, the tolerance belongs in the TNC's entry under `peers` and not in
the default; the architecture gives the reasons.

### INP3 without a limit for negative news

INP3 has a node tell its neighbors within about 10 s that a destination is
lost or has become slower.  If the interlink is too busy to carry the news
in that time, the interlink is to be reset, so that the neighbor drops the
routes it had through the node.  LinBPQ does not reset an interlink for
this.  Its neighbor gets the news when the link comes to it.

packetd follows INP3 by default, and counts the 10 s from when the news is
next to go on the link.  `negative_limit` on the neighbor's route sets
another time.  `negative_limit="none"` is a departure from INP3: packetd
then never resets a link for being slow, as LinBPQ does not.  The news still
goes ahead of the other frames that wait, and a neighbor that accepts
nothing is given up when it does not answer the RTT request.  The option is
for a link so slow that it would be reset often.  Its cost is that the
neighbor may send frames toward a lost destination until it has the news.

## Comparison

packetd's column is as of 2026-12-21.  The others are as the March 2026
audit found them, except for Linux's adaptive T1, JNOS2's INP3 and the
ROSE row, which were read from the sources on 2026-12-21.  The UZ7HO
column is QtSoundModem.

The JNOS2 column describes the stock 2.0q release, and "patch" marks
what VE4KLM's AX.25 2.2 patch adds to it.  The live tests build JNOS2
with that patch.  With it, JNOS2 answers a SABME with UA and runs the
link at modulo 128, and answers an XID on a link that is up, but it
never sends a SABME or an XID command of its own.

| Feature | packetd | Direwolf | LinBPQ | JNOS2 | Linux | UZ7HO | OpenBCM |
|---------|---------|----------|--------|-------|-------|-------|---------|
| Mod-8 | yes | yes | yes | yes | yes | yes | yes |
| Mod-128 | yes | yes | no | patch | buggy | no | no |
| SABME | yes | yes | rejects | patch: answers | yes | no | no |
| XID | yes | yes | yes | patch: answers on a link | no | no | no |
| SREJ | yes | yes | yes | no | no | basic | no |
| Adaptive T1 | yes | yes | per-port | yes | crude | no | no |
| DCD pause | T1 | yes | no | no | no | no | no |
| RX reseq | yes | yes | yes | no | no | yes | yes |
| Compression | yes | no | yes | no | no | no | no |
| DAMA | slave | no | no | no | slave | no | yes |
| Kill timer | yes | no | no | yes | idle | no | no |
| Tolerant N(R) | no, by decision | yes | no | no | no | no | no |
| Per-station version | yes | yes | yes | n/a | n/a | n/a | n/a |
| NET/ROM routing | yes | no | yes | yes | yes | no | no |
| NET/ROM transport | yes | no | yes | yes | yes | no | no |
| INP3 | yes | no | yes | read-only, off | no | no | no |
| ROSE | yes | no | no | no | yes | no | no |
| WIDEn-N digi | yes | yes | no | no | no | no | no |
| Cross-port digi | yes | yes | yes | no | no | no | no |

Linux's T1 adapts, but crudely.  With `backoff` set to linear (the
default) or exponential, the kernel keeps a smoothed round trip time,
nine parts old to one part new, which it samples only when nothing was
retransmitted, and sets T1 to twice that time.  Each retry then adds
twice the round trip time again (linear), or doubles T1 up to eight
times the round trip time (exponential).  With `backoff` at 0 it
measures nothing, and T1 stays where it was set.  The code is
`ax25_calculate_rtt` and `ax25_calculate_t1` in `net/ax25/ax25_subr.c`.

JNOS2's INP3 is partial and is not compiled in by default.  `newinp.c`
is what its author calls a read-only INP.  It sends and answers L3RTT,
and reads the RIFs it receives into its node table, but sends no RIF of
its own.  `config.h.default` has left `INP2011` undefined since 2020,
with a note that users reported crashes.

## Techniques worth studying

1. **JNOS2's three T1 backoff modes** (binary exponential, linear,
   fixed), with a 4x multiplier when the remote station is busy and a
   configurable longest wait.
2. **Linear T1 backoff** that adds the least T1 at each retry, and so
   does not run away on a lossy channel.
3. **QtSoundModem's dynamic frack** for HF, which adapts retry timing to
   congestion (`frack + frack * active_users * 0.5`).
4. **QtSoundModem's RSID** before SABM and UA, to identify the modem on
   HF.
5. **LinBPQ's cross-session L4 choke**, which watches the total queue
   depth.
6. **LinBPQ's fragmented NODES broadcasts**, sent ten seconds apart to
   limit QRM.

## Sources

- JNOS2: www.langelaar.net, VE4KLM's site; the source is served by
  rsync from `www.langelaar.net::development`
- Linux kernel: `net/ax25`, `net/netrom` and `net/rose` as mainline had
  them before it removed them (the parent of commit dd8d4bc28ad7), and
  the same code kept out of tree at github.com/linux-netdev/mod-orphan
- LinBPQ: github.com/g8bpq/linbpq
- rax25: github.com/ThomasHabets/rax25
- ax25ms: github.com/ThomasHabets/ax25ms
- PyHam AX.25: github.com/mfncooper/pyham_ax25
- OpenBCM: github.com/oe5hpm/openBCM
- Direwolf: github.com/wb2osz/direwolf
- OpenTNC: gitlab.com/davidplatt/opentnc
- QtSoundModem: github.com/g8bpq/QtSoundModem
