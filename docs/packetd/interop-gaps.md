# Interop Gaps

What packetd lacks, or has not shown, when it talks to other AX.25 and
NET/ROM implementations.  First written on 2026-03-24 as an audit
against JNOS2, the Linux kernel (net/ax25, net/netrom), LinBPQ, rax25,
ax25ms, PyHam AX.25, ubpq, OpenBCM, Direwolf and UZ7HO/QtSoundModem;
revised on 2026-12-17.  The ten gaps that audit found (ukza-aqi.14 to
ukza-aqi.23) are closed, and the
[architecture](design/ax25-netrom-architecture.md) describes what was
built for them.

## What remains

### Peers no live test covers

`tools/interop.sh` runs packetd against LinBPQ and JNOS2.  Nothing runs
it against Direwolf's link layer or the Linux kernel's, so what
the architecture says of those two is read from their source.

These have been tested only between packetd stations, or against a peer
the tests drive:

- **DAMA slave.**  Neither LinBPQ nor the Linux kernel is a DAMA
  master, so no real master has polled it.
- **INP3**, which LinBPQ also speaks.
- **AX.25 data compression**, which LinBPQ also negotiates: no live
  test checks that a compressed batch crosses.
- **ROSE** and **ARNGLL**.

### A TNC that sends an N(R) nobody can account for

packetd treats it as error J, as the specification says.  Direwolf and
ubpq ignore it, for the sake of TNCs with faulty firmware.  packetd did
too until 2026-09-16, when the LinBPQ tests passed without it
(ukza-gbq).  If such a TNC turns up, tolerance belongs in its entry
under `peers`, not in the default; the architecture gives the reasons.

## Comparison

packetd's column is as of 2026-12-17.  The others are as the March 2026
audit found them.  JNOS2 is the stock release: the live tests build it
with VE4KLM's AX.25 2.2 patch, and that build takes a SABME.

| Feature | packetd | ubpq | Direwolf | LinBPQ | JNOS2 | Linux | UZ7HO | OpenBCM |
|---------|---------|------|----------|--------|-------|-------|-------|---------|
| Mod-8 | yes | yes | yes | yes | yes | yes | yes | yes |
| Mod-128 | yes | yes | yes | no | no | buggy | no | no |
| SABME | yes | yes | yes | rejects | no | yes | no | no |
| XID | yes | yes | yes | yes | no | no | no | no |
| SREJ | yes | yes | yes | yes | no | no | basic | no |
| Adaptive T1 | yes | yes | yes | per-port | yes | no | no | no |
| DCD pause | T1 | yes | yes | no | no | no | no | no |
| RX reseq | yes | yes | yes | yes | no | no | yes | yes |
| Compression | yes | yes | no | yes | no | no | no | no |
| DAMA | slave | no | no | no | no | slave | no | yes |
| Kill timer | yes | yes | no | no | yes | idle | no | no |
| Tolerant N(R) | no, by decision | yes | yes | no | no | no | no | no |
| Per-station version | yes | yes | yes | yes | n/a | n/a | n/a | n/a |
| NET/ROM routing | yes | yes | no | yes | yes | yes | no | no |
| NET/ROM transport | yes | yes | no | yes | yes | yes | no | no |
| INP3 | yes | yes | no | yes | no | no | no | no |
| WIDEn-N digi | yes | yes | yes | no | no | no | no | no |
| Cross-port digi | yes | yes | yes | yes | no | no | no | no |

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

- JNOS2: github.com/DigitalHERMES/jnos2
- Linux kernel: github.com/torvalds/linux/tree/master/net/ax25
- LinBPQ: github.com/g8bpq/linbpq
- rax25: github.com/ThomasHabets/rax25
- ax25ms: github.com/ThomasHabets/ax25ms
- PyHam AX.25: github.com/mfncooper/pyham_ax25
- ubpq: ../ubpq (local)
- OpenBCM: github.com/oe5hpm/openBCM
- Direwolf: github.com/wb2osz/direwolf
- QtSoundModem: github.com/g8bpq/QtSoundModem
