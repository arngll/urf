# On-air command audit against LinBPQ

usrv-qss, 2026-09-16.  The node and BBS command surface, command by
command, against LinBPQ's (`~/reference/linbpq`, `Cmd.c` for the
node table with its minimum lengths, `BBSUtilities.c` for the BBS
dispatch and its help text), with a bias toward what a ham at a
keyboard expects.  What was applied is marked so; the rest are
Dan's to rule on, and each names its recommendation.

The measure is `docs/design/scope.md`: parity with LinBPQ is not
the goal, and commands that belong to the protocol engine (CQ,
UNPROTO, ATTACH, RADIO, NRR, PING, the TNC parameters and the sysop
switches) are ukza's and are not audited here.

## Node

LinBPQ's minimum lengths are the number in its table; ours are the
`*` in the definition.

| Ours | LinBPQ | Divergence | Ruling |
| --- | --- | --- | --- |
| `B[YE]`, `QUIT` (`Q`) | `B[YE]`, `Q[UIT]` | none | — |
| `C[ONNECT]`, `NC` | `C[ONNECT]`, `NC` (2) | ours is one abbreviation, theirs a command; same effect | keep |
| `I[NFO]`, `U[SERS]`, `N[ODES]`, `P[ORTS]`, `R[OUTES]` | same, 1 | none | — |
| `VER[SION]` | `V[ERSION]` | shorter there | **applied**: `V[ERSION]` |
| `ST[ATS]` | `S[TATS]` | shorter there | **applied**: `S[TATS]` |
| `TELS[TATUS]` | `TEL[STATUS]` (3) | | **deleted** (usrv-7mo.6): it counted no telnet session once usrv served telnet, and SSH had nothing like it |
| `MH[EARD]` | `M[HEARD]` (1) | | **applied**: `M[HEARD]`; it and the `MH` variants take a port by number, as LinBPQ's do (usrv-6so.220) |
| `MHU MHL MHV MHUV MHLV` | same, 3 | none | — |
| `LINKS` | `L[INKS]` (1) | | **applied**: `L[INKS]`; `LIS[TEN]` and `LINKED` keep their spellings |
| `LIS[TEN]`, `PAC[LEN]`, `IDLE[TIME]`, `DUMP` (4) | same | none | — |
| `LISTEN OFF` / `LISTEN 1,3` | `LISTEN OFF` / `LISTEN 1 3` | commas accepted here | keep |
| `CAL`, `LINKED` | none | ours | keep |
| `H[ELP]`, `?` | `H[ELP]`, `?` | LinBPQ's `?` is its command names on a line and its HELP a file; ours were both the categorised list | **applied** (usrv-7mo.8): `?` is the command names, sorted, as LinBPQ's; HELP keeps the categorised list |
| `AP[RS]` | `AP[RS]` (2) | none | — |
| `CH[AT]`, `BB[S]` | applications, full name | ours shorter | keep ours; `MA[IL]`, a second name for the BBS, **deleted** (usrv-7mo.9) |
| `WP`, `CMS`, `FLMSG` | none at the node (WP is the BBS `I`) | ours | keep |
| `PASS[WORD]` | `PASSWORD` (8) | ours shorter | keep: `P` alone is `PORTS` either way |
| `GETPORTC[TEXT]` | `GETPORTCT[EXT]` (9) | one letter | keep |
| `MONTO[FILE]` | `MONTOFILE` (9) | ours shorter | keep |
| `MAINT`, `FWDS[TAT]` | none (BBS `DOHOUSEKEEPING`) | ours | keep |
| — | `CQ`, `UNPROTO`, `NRR`, `PING`, `ATTACH`, `RADIO` | engine commands | ukza's, out of scope |

Diagnostics: LinBPQ answers a bad line with its own text per
command; ours are the definition's `*** Usage: …` line and `***
Unknown command: X`.  The `***` prefix is FBB's convention and is
kept (ruled earlier).

## BBS

LinBPQ matches most BBS commands by any prefix of the word
(`_memicmp(Cmd, "Name", CmdLen)`), so `N`, `NA`, `NAM` and `NAME`
all set the name; the single letters below are the effective short
forms.

| Ours | LinBPQ | Divergence | Ruling |
| --- | --- | --- | --- |
| `B[YE]` | `B[YE]` | none | — |
| `Q[UIT]` | `Q` is `QTH` | **conflict** | **applied**: `Q[TH]`, QUIT is `QUI[T]`, not one letter, because it is destructive |
| `/B`, `/BYE` | `NODE` | return to the node | **applied**: `NODE` added; `/B` and `/BYE` kept |
| `S`, `SP`, `SB`, `ST` `call [@ bbs]` | same; also `SR n` reply, `SC n` copy | reply and copy missing | follow-up: needs the controller to quote a message |
| `R n` | `R n`; `RM` new to me; `RMR` oldest first | | **applied**: `RM` as `read [and [mine] [status N]]`; ordering flags not done |
| `K n` | `K n`; `KM` kill my read | | **applied**: `KM` as `kill [and [mine] [status Y]]` |
| `L` (was last 20) | `L` = new since last listing; "No New Messages" | | **applied**: `L` is `[new]`; empty answers "No messages." |
| `L n`, `L n-m` | `L n` one message, `L n-m` range | none | — |
| `LL n` | `LL n` last n | missing | **applied**: `LL n` |
| `LM` | `LM` mine | none | — |
| `LT call` | `L> call` to, `L< call` from, `L@ bbs` at; `LT` is traffic type | **conflict**: our `LT` was "to" | **applied**: `L>`, `L<`, `L@`; `LT` traffic, `LP` personal, `LB` bulletins |
| `LN` (was since last) | `LN` unread status | | **applied**: `LN LY LF LD LH LK` list by status |
| `LB [cat]` | `LB`, no category | ours takes one | keep |
| — | `LC` categories, `LR` oldest first, combined letters `LMP` | ordering and combination | follow-up |
| `NA[ME]`, `ZI[P]`, `QT[H]` | `N`, `Z`, `Q` | | **applied**: `N[AME]`, `Z[IP]`, `Q[TH]`; with no value, each and `HO[MEBBS]` say the current one, as LinBPQ does (usrv-7mo.3) |
| `HO[MEBBS]`, `PA[SSWORD]`, `PR[OFILE]` | `HO`… (`H` is help), `PASS` (any prefix, `P` included), no PROFILE | | keep: `P` alone as PASSWORD is a trap |
| `DD`, `DDU` | `YAPP`, `FILES`, `READ file` | file transfer | out of scope now |
| `H[ELP]`, `?` | same | help text differs | keep ours |
| — | `I call`, `I@`, `IZ`, `IH` (WP lookups), `INFO`, `VER`, `X`, `OP n`, `A`, `D n`, `CMSPASS`, `POLLRMS` | | follow-ups: WP lookup in the BBS is the one worth having; the rest are paging, expert mode, NTS delivery and Winlink |

## Selections

The message-list language is ours, not LinBPQ's: `[mine]`, `[older
30]`, `[and …]`.  LinBPQ's letters map onto it, and the abbreviations
above are that mapping, so a LinBPQ user's fingers work and the
composable form is there underneath.

## Rulings

Dan ruled on 2026-09-17:

1. `Q` is QTH at the BBS, as applied.  QUIT is destructive and is not
   reached by one letter: `QUI[T]` (applied).  At the node, where
   there is no QTH, `Q[UIT]` stands.
2. An empty listing says "No messages.", as applied.
3. `SR`, `SC`, `LC`, `LR` and the BBS `I` lookups are none of them
   written, and are worth beads: usrv-dur.
