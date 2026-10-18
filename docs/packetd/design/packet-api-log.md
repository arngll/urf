# The Packet API: change log

A dated record of changes made to [packet-api.md](packet-api.md) on
the owner's behalf, so that each can be checked against what was
written.

## 2026-10-21: corrections to the opening sections

The opening sections (Purpose and Goals through the RPC table), as
written by the owner, were copied into
packet-api-draft.md with these factual
corrections:

1. ROSE: "nothing outside of Linux has implemented ROSE" became
   "nothing outside of Linux implements ROSE today".  ROSE began
   outside Linux, as W2VY's RATS Open Systems Environment, switch
   firmware for TNC-2-class hardware.
2. Ancestry: AX.25 descends from X.25's link layer and ROSE from its
   packet layer; NET/ROM does not descend from X.25.
3. Sockets were designed to be protocol-independent (4.2BSD's
   communication domains; XNS and OSI were carried later); the point
   is that the Internet protocols shaped them.
4. Only ROSE sends a rejection reason to the distant end.
5. `Accept`/`Refuse` became `Answer`/`Reject`, and "accept" became
   "answer".
6. A circuit connects stations; its local end need not be an endpoint,
   since a call may be dialed from an unbound address.
7. The monitor shows transmitted frames and stations heard, not only
   received frames.
8. Only `Attach` takes a stream of requests; the other streaming RPCs
   take one request.
9. Misuse of the interface is a gRPC status; only protocol outcomes
   are typed events.
10. The RPC table's Section column names sections instead of the old
    numbers, and "implementation" in it became "provider".

Spelling and small slips were corrected too: "exit" to "exist",
"receivcing" to "receiving", "protcools" to "protocols", "pacetks" to
"packets"; "associated a" to "associated with a"; "incoming calls
notifications" to "incoming call notifications"; a stray comma after
the ROSE item; "and packets and receive" to "and receive"; "Every
outcome defined protocol reports" to "Every outcome a protocol
reports"; "The Following RPCs are defined" to "The following RPCs are
defined:"; and "attach a stream to it" to "attach a stream to each".

## 2026-10-22: spelling, and the `axcall` package

In packet-api-draft.md, at the owner's request:

- "ax25-tools `axcall`" became "ax25-apps `axcall`": `axcall` is in
  the ax25-apps package.
- Spelling: "Programminter" to "Programming" in the title;
  "descendent" to "descendant"; "were been exposed" to "were exposed";
  "interface that, which itself" to "interface, which itself";
  "protogram" to "program"; "implmented" to "implemented"; "beynd" to
  "beyond"; "with and broad language support" to "with broad language
  support"; "each protocol is in terms of" to "each protocol in terms
  of".

## 2026-12-15: the draft becomes the contract

At the owner's direction, packet-api-draft.md replaced the 2026-10-19
text of packet-api.md, and is gone, as is packet-api-gaps.md, whose
resolutions were all adopted.  The changes to the draft's text are
these:

- The sixteen gaps and the smaller points, each where its subject is
  treated.  [packet-api-rationale.md](packet-api-rationale.md), section
  7, gives them with their reasons.
- Rule labels of two letters in place of one.
- "Errors" has tables of the status and `Local` reasons, which the
  draft gave in part and in prose.
- "Not for this document" moved to
  [ax25-netrom-architecture.md](ax25-netrom-architecture.md).
- "an gRPC error" became "a gRPC error".
- A grace period of zero is no longer allowed; it cannot be, once a
  client is out of contact whenever it has no RPC in progress.
