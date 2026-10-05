# Interop Gaps and Comparative Audit

Audit date: 2026-03-24.  Compared ukza's AX.25 and NET/ROM implementations
against: JNOS2, Linux kernel (net/ax25, net/netrom), LinBPQ, rax25, ax25ms,
PyHam AX.25, ubpq, OpenBCM, Direwolf, and UZ7HO/QtSoundModem.

## Summary

ukza has one of the most spec-complete AX.25 v2.2 implementations: full
mod-8/mod-128, SABME with v2.0 fallback, XID negotiation (ISO 8885), REJ
and SREJ, typestate state machine with typed Poll/Final.  Only Direwolf
and ubpq approach this completeness.  Most implementations (JNOS2, UZ7HO,
OpenBCM, PyHam, aioax25, ax25ms) are mod-8 only with no XID.  The Linux
kernel has mod-128 but it is famously broken.  LinBPQ does XID+SREJ but
intentionally refuses SABME/mod-128.

## Tracked issues

All gaps below have beads tasks under the production hardening epic (ukza-aqi).

## P0 -- Will cause real interop failures

### aqi.14: SABME silence fallback for broken TNCs

Real hardware responds to SABME in three ways:
- **KPC-3+**: Responds with DM (not FRMR).  We handle this -- `on_dm()` falls
  back to SABM.
- **TM-D710**: Completely ignores SABME -- sends nothing.  Direwolf has a
  special hack: after N unanswered SABMEs, it switches to SABM.  Our T1 retry
  loop exhausts N2 retries on SABME and disconnects with Error G rather than
  falling back.
- **LinBPQ**: Explicitly rejects SABME with DM.  We handle this.

Fix: after a configurable count (2-3) of unanswered SABMEs in
AwaitingConnection, fall back to SABM instead of continuing SABME retries.

### aqi.15: Per-station v2.0/NOXID config override

Direwolf has `V20` and `NOXID` per-station config.  LinBPQ has `VER1FLAG`.
ubpq has `no_v2_2` per-adjacency flag.  These exist because some stations
have partial or broken v2.2 support and the operator knows which ones.

We have no equivalent.  Every connection attempt starts with SABME, wasting a
round-trip on stations that will never understand it.

## P1 -- Significant performance/robustness improvements

### aqi.16: Wire RttEstimator into state machine for adaptive T1

`RttEstimator` exists in `timer.rs` with 90/10 EWMA, baud-rate T1 floor,
and linear backoff -- fully implemented and tested.  But the state machine
always uses the fixed `ctx.params.ack_timeout`.  The estimator was built but
never wired in.

Other implementations with adaptive T1:
- **JNOS2**: Van Jacobson SRTT/MDEV estimator (from TCP), Karn's algorithm,
  three selectable backoff modes (binary exponential, linear, fixed), remote-
  busy 4x multiplier.
- **ubpq**: 90/10 EWMA with linear backoff, 18 Hz tick rate for finer RTT.
- **Direwolf**: SRT smoothing with channel-busy pause.
- **LinBPQ**: Per-port T1 tuning.

### aqi.17: DCD-aware timer pausing

AX.25 spec, Direwolf, and ubpq all specify that T1/T3 should pause when
the channel is busy (DCD active).  On half-duplex radio the peer cannot
respond while someone else is transmitting.  Without pausing, T1 expires
prematurely on busy channels causing unnecessary retransmissions.

Requires Timberwolf to report DCD state.

### aqi.18: RX frame resequencing buffer

ubpq, QtSoundModem, OpenBCM, and LinBPQ all buffer frames received out of
order.  When N(S) != V(R), they save the frame and wait for the gap to be
filled.  We discard out-of-sequence frames and send REJ (go-back-N).  This
wastes bandwidth: every lost frame causes the entire window to be
retransmitted.  With buffering, only the missing frame(s) need
retransmission.

Separate from SREJ -- this is receiver-side buffering regardless of reject
mode.  The flow control design doc already describes a receive window with
bounded ring buffer and O(1) SREJ.

## P2 -- Nice to have

### aqi.19: Tolerant N(R) mode (configurable)

ubpq and Direwolf silently ignore invalid N(R) values instead of triggering
Error J or FRMR, accommodating buggy TNC firmware.  We trigger Error J
(spec-correct but disconnects from buggy peers).  Add configurable
strict/tolerant mode.

### aqi.20: Kill timer (T4) for zombie link cleanup

JNOS2 has T4 (redundancy timer) that disconnects after sustained inactivity
that T3 alone doesn't catch.  ubpq has a 10-minute kill timer.  Without T4,
links can become zombies if the peer disappears and T3 enquiries go
unanswered indefinitely.

### aqi.21: TX queue frame optimization

QtSoundModem removes redundant supervisory frames from the transmit queue
before keying up.  If you queue an RR then need to send REJ, the RR is
pointless.  We don't optimize the TX queue.

### aqi.22: AX.25 data compression (XID-negotiated, BPQ-compatible)

LinBPQ and ubpq support zlib compression over AX.25 links, negotiated via
XID extension parameters (PI 0x10 offer, PI 0x11 accept).  Multi-fragment
with PID 0xF1 (last) and 0xF2 (intermediate).  Significant at 1200/9600
baud for text traffic.

### aqi.23: DAMA slave mode (P3)

Linux kernel and OpenBCM support DAMA (Demand Assigned Multiple Access).
Important for European packet networks where a DAMA master coordinates
transmissions.  Without DAMA slave support, ukza transmits out of turn and
disrupts coordinated channels.

## What ukza does better than everyone else

| Feature | Advantage |
|---------|-----------|
| Typestate state machine | Compile-time enforcement of valid transitions |
| Typed Poll/Final | PollFinal enum prevents command/response confusion |
| Parse-don't-validate | Newtype wrappers prove validity at construction |
| Pure protocol crate | Zero I/O deps, fully testable and embedable |
| Test coverage | 546 tests with exact assertions |
| ARNGLL multi-protocol | Dual link-layer support from day one |

## Cross-implementation comparison matrix

| Feature | ukza | ubpq | Direwolf | LinBPQ | JNOS2 | Linux | UZ7HO | OpenBCM |
|---------|------|------|----------|--------|-------|-------|-------|---------|
| Mod-8 | yes | yes | yes | yes | yes | yes | yes | yes |
| Mod-128 | yes | yes | yes | no | no | buggy | no | no |
| SABME | yes | yes | yes | rejects | no | yes | no | no |
| XID | yes | yes | yes | yes | no | no | no | no |
| SREJ | yes | yes | yes | yes | no | no | basic | no |
| Adaptive T1 | built not wired | yes | yes | per-port | yes | no | no | no |
| DCD pause | no | yes | yes | no | no | no | no | no |
| RX reseq | no | yes | yes | yes | no | no | yes | yes |
| Compression | no | yes | no | yes | no | no | no | no |
| DAMA | no | no | no | no | no | slave | no | yes |
| Kill timer | no | yes | no | no | yes | idle | no | no |
| Tolerant N(R) | no | yes | yes | no | no | no | no | no |
| V20/NOXID knobs | no | yes | yes | yes | n/a | n/a | n/a | n/a |
| NET/ROM routing | yes | yes | no | yes | yes | yes | no | no |
| NET/ROM transport | yes | yes | no | yes | yes | yes | no | no |
| INP3 | no | yes | no | yes | no | no | no | no |
| WIDEn-N digi | no | yes | yes | no | no | no | no | no |
| Cross-port digi | no | yes | yes | yes | no | no | no | no |

## Notable implementation techniques worth studying

1. **JNOS2 three-mode T1 backoff** (binary exp, linear, fixed) with
   remote-busy 4x multiplier and configurable max wait.

2. **JNOS2 NET/ROM NAK flood prevention** (`naksent` flag) -- simple and
   effective.

3. **LinBPQ SREJ-without-mod-128** -- gets 80% of v2.2's benefit (selective
   retransmission) without 2-byte control field complexity.

4. **Direwolf three preemptive digi modes** (DROP, MARK, TRACE).

5. **ubpq 18 Hz L2 tick rate** for finer RTT measurement resolution.

6. **ubpq linear T1 backoff** (adds T1-min each retry) avoids runaway growth
   on lossy channels vs binary exponential.

7. **QtSoundModem dynamic frack** for HF: adapts retry timing based on
   channel congestion (`frack + frack * active_users * 0.5`).

8. **QtSoundModem RSID signaling** before SABM/UA for modem identification
   on HF.

9. **LinBPQ cross-session L4 choke** monitors aggregate queue depth.

10. **LinBPQ fragmented NODES broadcasts** with 10-second intervals to
    manage QRM.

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
