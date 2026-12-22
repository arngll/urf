# Interop Gaps

What packetd lacks, or has not shown, when it talks to other AX.25 and
NET/ROM implementations.  First written on 2026-03-24 as an audit
against JNOS2, the Linux kernel (net/ax25, net/netrom), LinBPQ, rax25,
ax25ms, PyHam AX.25, ubpq, OpenBCM, Direwolf and UZ7HO/QtSoundModem;
revised on 2026-12-17 and 2026-12-21.  The ten gaps that audit found (ukza-aqi.14 to
ukza-aqi.23) are closed, and the
[architecture](design/ax25-netrom-architecture.md) describes what was
built for them.

## What remains

### Peers no live test covers

`tools/interop.sh` runs packetd against LinBPQ, JNOS2 and, since
2026-12-21, Direwolf's link layer and the Linux kernel's AX.25, NET/ROM
and ROSE: the out-of-tree modules in a QEMU guest, linked to packetd
over AXUDP (`packetd/tests/linux`, urf-ln5.19.13).  Calls cross each
way in each of the three protocols.  To a callsign with a listening
socket the kernel leaves packetd's XID unanswered, and to its NET/ROM
node's callsign it answers the XID with DM.  Either way packetd's SABME
follows, the kernel answers it with UA, and the link runs at modulo
128.  The same tests
reproduce the kernel's departures that [the
errata](../design/linux-ax25-errata.md) lists.

The Direwolf tests (`packetd/tests/direwolf`, urf-73c.1) run against a
corrected copy of Direwolf 1.8.2, because Direwolf as released runs
connected mode only on the channels of its own modems, and the tests
reach it over a network KISS channel.  Its link layer is not changed;
[tools.md](../design/tools.md) says what is.  A test against an
unmodified Direwolf, over audio, is urf-73c.4.  Direwolf leaves an XID
unanswered when it has no link with the station that sent it, so
packetd's call waits out two XIDs, comes up with SABME at modulo 128, and
asks its XID again on the link, where Direwolf answers it.  An operator
who names Direwolf as `v22-` saves the wait.

Among the implementations that are not urf's own, Direwolf, the kernel
and JNOS2 with VE4KLM's patch run modulo 128, and all three do so on a
bare SABME.  Direwolf exchanges XID on such a link whichever end called:
when it calls, it sends its XID command after the UA, and when packetd
calls it answers packetd's.  JNOS2 answers packetd's there too, with
fixed values of its own, and the kernel ignores it.  LinBPQ
exchanges XID and stays at modulo 8.  An exchange that comes before the
SABME and settles on modulo 128, which is how packetd calls, has run
only between packetd stations.

packetd offers SREJ and its multi-frame form in every XID command it
sends, and REJ beside them.  The
Direwolf tests lose I frames in each direction after an XID exchange, and
whichever end missed them asks with SREJ, once for two frames in a row.
LinBPQ asks packetd with SREJ after an exchange too, and packetd sends
the missing frame alone.  When packetd asks, LinBPQ sends the missing
frame at once, and then sends it again with those after it, because
packetd answers LinBPQ's poll with an RR at the frame still missing
(urf-73c.14).

These have been tested only between packetd stations, or against a peer
the tests drive:

- **DAMA slave.**  Neither LinBPQ nor the Linux kernel is a DAMA
  master, so no real master has polled it.
- **INP3**, which LinBPQ also speaks.
- **AX.25 data compression**, which LinBPQ also negotiates: no live
  test checks that a compressed batch crosses.
- **ARNGLL**.

### A TNC that sends an N(R) nobody can account for

packetd treats it as error J, as the specification says.  Direwolf and
ubpq ignore it, for the sake of TNCs with faulty firmware.  packetd did
too until 2026-09-16, when the LinBPQ tests passed without it
(ukza-gbq).  If such a TNC turns up, tolerance belongs in its entry
under `peers`, not in the default; the architecture gives the reasons.

## Comparison

packetd's column is as of 2026-12-21.  The others are as the March 2026
audit found them, except Linux's adaptive T1, JNOS2's INP3 and the ROSE
row, which were read from the sources on 2026-12-21.  JNOS2 is the
stock 2.0q release, and "patch" marks what VE4KLM's AX.25 2.2 patch
adds to it.  The live tests build JNOS2 with that patch: it answers a
SABME with UA and runs the link at modulo 128, answers an XID on a link
that is up, and sends no SABME or XID command of its own.

| Feature | packetd | ubpq | Direwolf | LinBPQ | JNOS2 | Linux | UZ7HO | OpenBCM |
|---------|---------|------|----------|--------|-------|-------|-------|---------|
| Mod-8 | yes | yes | yes | yes | yes | yes | yes | yes |
| Mod-128 | yes | yes | yes | no | patch | buggy | no | no |
| SABME | yes | yes | yes | rejects | patch: answers | yes | no | no |
| XID | yes | yes | yes | yes | patch: answers on a link | no | no | no |
| SREJ | yes | yes | yes | yes | no | no | basic | no |
| Adaptive T1 | yes | yes | yes | per-port | yes | crude | no | no |
| DCD pause | T1 | yes | yes | no | no | no | no | no |
| RX reseq | yes | yes | yes | yes | no | no | yes | yes |
| Compression | yes | yes | no | yes | no | no | no | no |
| DAMA | slave | no | no | no | no | slave | no | yes |
| Kill timer | yes | yes | no | no | yes | idle | no | no |
| Tolerant N(R) | no, by decision | yes | yes | no | no | no | no | no |
| Per-station version | yes | yes | yes | yes | n/a | n/a | n/a | n/a |
| NET/ROM routing | yes | yes | no | yes | yes | yes | no | no |
| NET/ROM transport | yes | yes | no | yes | yes | yes | no | no |
| INP3 | yes | yes | no | yes | read-only, off | no | no | no |
| ROSE | yes | no | no | no | no | yes | no | no |
| WIDEn-N digi | yes | yes | yes | no | no | no | no | no |
| Cross-port digi | yes | yes | yes | yes | no | no | no | no |

Linux's T1 adapts, crudely.  With `backoff` at its default, linear, or
at exponential, the kernel keeps a round trip time smoothed nine parts
old to one part new, sampled only when nothing was retransmitted, and
sets T1 to twice that time.  Each retry then adds twice the round trip
time again (linear) or doubles T1 up to eight times the round trip
time (exponential).  With `backoff` at 0 it measures nothing and T1
stays where it was set.  This is `ax25_calculate_rtt` and
`ax25_calculate_t1` in `net/ax25/ax25_subr.c`.

JNOS2's INP3 is partial and compiled out.  `newinp.c` is what its
author calls a read-only INP: it sends and answers L3RTT, and reads
the RIFs it receives into its node table, and sends no RIF of its own.
`config.h.default` has left `INP2011` undefined since 2020, with a
note that users reported crashes.

## Techniques worth studying

1. **JNOS2's three T1 backoff modes** (binary exponential, linear,
   fixed), with a remote-busy 4x multiplier and a configurable longest
   wait.
2. **ubpq's 18 Hz L2 tick**, for finer round-trip measurement.
3. **ubpq's linear T1 backoff**, which adds the least T1 at each retry
   and so does not run away on a lossy channel.
4. **QtSoundModem's dynamic frack** for HF, which adapts retry timing to
   congestion (`frack + frack * active_users * 0.5`).
5. **QtSoundModem's RSID** before SABM and UA, to identify the modem on
   HF.
6. **LinBPQ's cross-session L4 choke**, which watches the total queue
   depth.
7. **LinBPQ's fragmented NODES broadcasts**, ten seconds apart, to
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
- ubpq: ../ubpq (local)
- OpenBCM: github.com/oe5hpm/openBCM
- Direwolf: github.com/wb2osz/direwolf
- QtSoundModem: github.com/g8bpq/QtSoundModem
