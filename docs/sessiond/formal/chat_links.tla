\* SPDX-License-Identifier: ISC
---- MODULE chat_links ----
EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    n1, n2, n3, n4,
    ua, ub, uc, ud,
    m1, m2,
    t1, t2,
    x1, x2,
    Edge,
    User,
    Present,
    Home,
    Msg,
    Speaker,
    Text,
    MaxDials,
    MaxLosses,
    MaxExpiries,
    MaxMoves,
    Flood,
    ForgetNeighborOnly,
    TellTopicAsSender,
    Race,
    ReplaceKeepsState,
    BreakLoops

Triangle == {<<n1, n2>>, <<n2, n3>>, <<n3, n1>>}
Chain == {<<n1, n2>>, <<n2, n3>>}
Spur == Triangle \cup {<<n4, n1>>}

Homes == [u \in {ua, ub, uc, ud} |->
              CASE u = ua -> n1 [] u = ub -> n2 [] u = uc -> n3 [] u = ud -> n4]
EachSays == [m \in {m1, m2} |-> IF m = m1 THEN ua ELSE uc]
OneSays == [m \in {m1, m2} |-> ua]
FarSays == [m \in {m1, m2} |-> ud]
Distinct == [m \in {m1, m2} |-> IF m = m1 THEN x1 ELSE x2]
Same == [m \in {m1, m2} |-> x1]

Node == {e[1] : e \in Edge} \cup {e[2] : e \in Edge}
Dir == Edge \cup {<<e[2], e[1]>> : e \in Edge}
Ckt == UNION {{<<d, d[1]>>, <<d, d[2]>>} : d \in Dir}
Nbrs(n) == {d[2] : d \in {d \in Dir : d[1] = n}}
Rev(d) == <<d[2], d[1]>>
Topic == {t1, t2}
DefTopic == t1
Key == {<<Speaker[m], Text[m]>> : m \in Msg}
Sides == {"Idle", "Calling", "Linked", "Lost"}
Absent == [via |-> "none", topic |-> DefTopic]

ASSUME Edge \subseteq Triangle \cup Chain \cup Spur
ASSUME \A u \in User : Home[u] \in Node
ASSUME Present \subseteq User
ASSUME \A m \in Msg : Speaker[m] \in User
ASSUME MaxDials \in Nat /\ MaxLosses \in Nat /\ MaxExpiries \in Nat /\ MaxMoves \in Nat
ASSUME \A flag \in {Flood, ForgetNeighborOnly, TellTopicAsSender, Race, ReplaceKeepsState, BreakLoops} : flag \in BOOLEAN

Fr(k, x, y, t) == [k |-> k, x |-> x, y |-> y, t |-> t]
Rtl == Fr("RTL", "-", "-", "-")
Disc == Fr("DISC", "-", "-", "-")
Close == Fr("CLOSE", "-", "-", "-")
Join(x, u) == Fr("J", x, u, "-")
Leave(x, u) == Fr("L", x, u, "-")
TopicF(x, u, t) == Fr("T", x, u, t)
Data(x, m) == Fr("D", x, m, "-")
NodeLink(x, y) == Fr("N", x, y, "-")
NodeUnlink(x, y) == Fr("Q", x, y, "-")

RECURSIVE SeqOf(_)
SeqOf(S) == IF S = {} THEN <<>>
            ELSE LET x == CHOOSE x \in S : TRUE IN <<x>> \o SeqOf(S \ {x})

RECURSIVE Flatten(_)
Flatten(s) == IF s = <<>> THEN <<>> ELSE Head(s) \o Flatten(Tail(s))

VARIABLES
    side,
    on,
    chan,
    cn,
    users,
    dups,
    said,
    shown,
    shownTwice,
    audience,
    disturbed,
    dials,
    losses,
    expiries,
    moves

link == <<side, on, chan>>
know == <<cn, users, dups>>
ghost == <<said, shown, shownTwice, audience, disturbed>>
counters == <<dials, losses, expiries, moves>>
vars == <<link, know, ghost, counters>>

None == [d \in Dir |-> <<>>]

KnownIn(st, n, x) ==
    \/ \E c \in Node : st.cn[n][x][c] > 0
    \/ x = n /\ \E u \in User : st.users[n][u].via = "local"
Here == [cn |-> cn, users |-> users, loops |-> {}, out |-> None]
Known(n, x) == KnownIn(Here, n, x)
Linked(n, c) == side[<<n, c>>] = "Linked"
Interested(n, c, t) == \E v \in User : users[n][v].via = c /\ users[n][v].topic = t
InChat(u) == users[Home[u]][u].via = "local"
TrueTopic(u) == users[Home[u]][u].topic

UpDirs == {d \in Dir : side[d] = "Linked" /\ side[Rev(d)] = "Linked"}
RECURSIVE Grow(_)
Grow(S) == LET S2 == S \cup {d[2] : d \in {d \in UpDirs : d[1] \in S}}
           IN IF S2 = S THEN S ELSE Grow(S2)
Connected(a, b) == b \in Grow({a})

Quiet == /\ \A x \in Ckt : chan[x] = <<>>
         /\ \A d \in Dir : side[d] \in {"Idle", "Linked"}

In(n, c) == <<<<c, n>>, on[<<n, c>>]>>
Called(n, c) == <<<<c, n>>, c>>
Out(n, c, k) == <<<<n, c>>, k>>

Put(o, ch, out) == [x \in Ckt |-> IF o[x[1]] = x[2] THEN ch[x] \o out[x[1]] ELSE ch[x]]

Plus(a, b) == [d \in Dir |-> a[d] \o b[d]]
ToEach(n, S, f) == [d \in Dir |-> IF d[1] = n /\ d[2] \in S THEN <<f>> ELSE <<>>]
LinkedFrom(n) == {c \in Nbrs(n) : Linked(n, c)}

Relay(st, n, from, f, relay) ==
    IF relay \/ Flood
    THEN [st EXCEPT !.out =
              Plus(@, ToEach(n, {c \in LinkedFrom(n) :
                                     c # from /\ (Flood \/ st.cn[n][f.x][c] = 0)}, f))]
    ELSE st

Tell(st, n, c, fs) == [st EXCEPT !.out = Plus(@, [d \in Dir |-> IF d = <<n, c>> THEN fs ELSE <<>>])]

Retold(st, n, u) ==
    LET h == Home[u]
        node == IF h = n THEN <<>> ELSE <<NodeLink(n, h)>>
    IN node \o <<Join(h, u), TopicF(h, u, st.users[n][u].topic)>>

HeardElsewhere(st, n, c, u) == st.users[n][u].via \notin {"none", c}

Order == <<n1, n2, n3, n4>>
Rank(x) == CHOOSE i \in 1..Len(Order) : Order[i] = x

EdgeKey(a, b) == IF Rank(a) < Rank(b) THEN <<Rank(a), Rank(b)>> ELSE <<Rank(b), Rank(a)>>
Later(e, f) == e[1] > f[1] \/ (e[1] = f[1] /\ e[2] > f[2])

Broken(st, n, c, x) ==
    LET ends == {c} \cup {d \in Node : st.cn[n][x][d] > 0}
    IN CHOOSE d \in ends : \A e \in ends : ~Later(EdgeKey(n, e), EdgeKey(n, d))

Looped(st, n, c, x) == [st EXCEPT !.loops = @ \cup {Broken(st, n, c, x)}]

Gossip(st, n, c, f) ==
    IF c \in st.loops THEN st
    ELSE IF BreakLoops /\ f.k = "L" /\ HeardElsewhere(st, n, c, f.y)
    THEN Tell(st, n, c, Retold(st, n, f.y))
    ELSE IF f.x = n \/ ~KnownIn(st, n, f.x) THEN st
    ELSE CASE f.k = "J" ->
                LET new == st.users[n][f.y].via = "none"
                    s == Relay(st, n, c, f, new)
                IN IF new
                   THEN [s EXCEPT !.users[n][f.y] = [via |-> c, topic |-> DefTopic],
                                  !.cn[n][f.x][c] = @ + 1]
                   ELSE s
           [] f.k = "L" ->
                LET known == st.users[n][f.y].via # "none"
                    s == Relay(st, n, c, f, known)
                IN IF known
                   THEN [s EXCEPT !.users[n][f.y] = Absent,
                                  !.cn[n][f.x][c] = IF @ > 0 THEN @ - 1 ELSE 0]
                   ELSE s
           [] f.k = "T" ->
                LET change == /\ st.users[n][f.y].via # "none"
                              /\ Home[f.y] = f.x
                              /\ st.users[n][f.y].topic # f.t
                    s == Relay(st, n, c, f, change)
                IN IF change THEN [s EXCEPT !.users[n][f.y].topic = f.t] ELSE s
           [] f.k = "N" ->
                IF BreakLoops /\ f.y = n THEN [st EXCEPT !.loops = @ \cup {c}] ELSE
                LET new == ~KnownIn(st, n, f.y)
                    s == Relay(st, n, c, f, new)
                IN IF new THEN [s EXCEPT !.cn[n][f.y][c] = @ + 1]
                   ELSE IF BreakLoops /\ st.cn[n][f.y][c] = 0
                   THEN Looped(s, n, c, f.y)
                   ELSE s
           [] f.k = "Q" ->
                LET here == KnownIn(st, n, f.y) /\ st.cn[n][f.y][c] > 0
                    s == Relay(st, n, c, f, here)
                IN IF here THEN [s EXCEPT !.cn[n][f.y][c] = @ - 1]
                   ELSE IF BreakLoops /\ KnownIn(st, n, f.y) /\ f.y # n
                   THEN Tell(s, n, c, <<NodeLink(n, f.y)>>)
                   ELSE s

RECURSIVE Apply(_, _, _, _)
Apply(st, n, c, fs) == IF fs = <<>> THEN st ELSE Apply(Gossip(st, n, c, Head(fs)), n, c, Tail(fs))

Receive(from, o, out) ==
    chan' = Put(o, [chan EXCEPT ![from] = Tail(@)], out)

Commit(st, from, o) ==
    /\ cn' = st.cn
    /\ users' = st.users
    /\ Receive(from, o, st.out)

Settle(st, n, c) ==
    LET shut == {d \in st.loops : d = c \/ side[<<n, d>>] = "Linked"}
        o == [e \in Dir |-> IF e[1] = n /\ e[2] \in shut THEN "none" ELSE on[e]]
        ch == Put(o, [chan EXCEPT ![In(n, c)] = Tail(@)], st.out)
    IN /\ cn' = st.cn
       /\ users' = st.users
       /\ on' = o
       /\ side' = [e \in Dir |-> CASE e[1] = n /\ e[2] \in shut -> "Lost"
                                   [] e = <<n, c>> -> "Linked"
                                   [] OTHER -> side[e]]
       /\ chan' = [x \in Ckt |-> IF x[1][1] = n /\ x[1][2] \in shut /\ x[2] = on[x[1]]
                                 THEN ch[x] \o <<Close>> ELSE ch[x]]

Disturb == disturbed' = [m \in Msg |-> disturbed[m] \/ (m \in said /\ ~Quiet)]

Show(n, m, t) ==
    LET to == {v \in User : users[n][v].via = "local" /\ users[n][v].topic = t /\ v # Speaker[m]}
    IN /\ shownTwice' = (shownTwice \/ to \cap shown[m] # {})
       /\ shown' = [shown EXCEPT ![m] = @ \cup to]

StateTell(st, n, c) ==
    LET ns == SeqOf({x \in Node \ {n} : KnownIn(st, n, x) /\ st.cn[n][x][c] = 0})
        us == SeqOf({u \in User : st.users[n][u].via # "none"})
        told(u) == IF TellTopicAsSender THEN n ELSE Home[u]
        one(u) == (IF st.cn[n][Home[u]][c] = 0 THEN <<Join(Home[u], u)>> ELSE <<>>)
                  \o <<TopicF(told(u), u, st.users[n][u].topic)>>
    IN [i \in 1..Len(ns) |-> NodeLink(n, ns[i])] \o Flatten([i \in 1..Len(us) |-> one(us[i])])

LinkUp(n, c, kind) ==
    LET k == [cn EXCEPT ![n][c][c] = @ + 1]
        st == [Here EXCEPT !.cn = k]
        others == {d \in LinkedFrom(n) : d # c /\ cn[n][c][d] = 0}
        told == Fr(kind, "-", StateTell(st, n, c), "-")
    IN [st EXCEPT !.out = Plus([d \in Dir |-> IF d = <<n, c>> THEN <<told>> ELSE <<>>],
                               ToEach(n, others, NodeLink(n, c)))]

Init ==
    /\ side = [d \in Dir |-> "Idle"]
    /\ on = [d \in Dir |-> "none"]
    /\ chan = [x \in Ckt |-> <<>>]
    /\ cn = [n \in Node |-> [x \in Node |-> [c \in Node |-> 0]]]
    /\ users = [n \in Node |-> [u \in User |->
                   IF u \in Present /\ Home[u] = n THEN [via |-> "local", topic |-> DefTopic]
                   ELSE Absent]]
    /\ dups = [n \in Node |-> {}]
    /\ said = {}
    /\ shown = [m \in Msg |-> {}]
    /\ shownTwice = FALSE
    /\ audience = [m \in Msg |-> {}]
    /\ disturbed = [m \in Msg |-> FALSE]
    /\ dials = 0
    /\ losses = 0
    /\ expiries = 0
    /\ moves = 0

Silent(a, b) == \A k \in {a, b} : chan[Out(a, b, k)] = <<>> /\ chan[Out(b, a, k)] = <<>>

Calls(a, b) == \E i \in 1..Len(chan[Called(a, b)]) : chan[Called(a, b)][i] = Rtl

Dial(a, b) ==
    /\ dials < MaxDials
    /\ side[<<a, b>>] = "Idle"
    /\ IF Race THEN ~Calls(a, b) ELSE side[<<b, a>>] = "Idle" /\ Silent(a, b)
    /\ ~Known(a, b)
    /\ side' = [side EXCEPT ![<<a, b>>] = "Calling"]
    /\ on' = [on EXCEPT ![<<a, b>>] = a]
    /\ chan' = [chan EXCEPT ![Out(a, b, a)] = @ \o <<Rtl>>]
    /\ dials' = dials + 1
    /\ UNCHANGED <<know, ghost, losses, expiries, moves>>

Heard(from, kind) ==
    /\ chan[from] # <<>>
    /\ Head(chan[from]).k = kind

OnCircuit(n, c) == on[<<n, c>>] # "none"

Answer(n, c) ==
    /\ Heard(Called(n, c), "RTL")
    /\ side[<<n, c>>] = "Idle"
    /\ IF Known(n, c)
       THEN /\ chan' = [chan EXCEPT ![Called(n, c)] = <<>>, ![Out(n, c, c)] = <<Disc>>]
            /\ UNCHANGED <<side, on, cn>>
       ELSE LET o == [on EXCEPT ![<<n, c>>] = c]
            IN /\ side' = [side EXCEPT ![<<n, c>>] = "Linked"]
               /\ on' = o
               /\ Commit(LinkUp(n, c, "OK"), Called(n, c), o)
    /\ UNCHANGED <<users, dups, ghost, counters>>


Replace(n, c) ==
    LET k == on[<<n, c>>]
    IN /\ Heard(Called(n, c), "RTL")
       /\ k \notin {"none", c}
       /\ \/ side[<<n, c>>] = "Linked"
          \/ side[<<n, c>>] = "Calling" /\ Rank(c) < Rank(n)
       /\ side' = [side EXCEPT ![<<n, c>>] =
                       IF @ = "Linked" /\ ~ReplaceKeepsState THEN "Lost" ELSE "Idle"]
       /\ on' = [on EXCEPT ![<<n, c>>] = "none"]
       /\ chan' = [chan EXCEPT ![Out(c, n, k)] = <<>>, ![Out(n, c, k)] = <<>>]
       /\ UNCHANGED <<know, ghost, counters>>

Decline(n, c) ==
    /\ Heard(Called(n, c), "RTL")
    /\ on[<<n, c>>] \notin {"none", c}
    /\ side[<<n, c>>] = "Calling"
    /\ Rank(n) < Rank(c)
    /\ chan' = [chan EXCEPT ![Called(n, c)] = <<>>, ![Out(n, c, c)] = <<Disc>>]
    /\ UNCHANGED <<side, on, know, ghost, counters>>

ReadDisc(n, c) ==
    /\ OnCircuit(n, c)
    /\ Heard(In(n, c), "DISC")
    /\ side[<<n, c>>] = "Calling"
    /\ side' = [side EXCEPT ![<<n, c>>] = "Idle"]
    /\ on' = [on EXCEPT ![<<n, c>>] = "none"]
    /\ chan' = [chan EXCEPT ![In(n, c)] = <<>>]
    /\ UNCHANGED <<know, ghost, counters>>

ReadClose(n, c) ==
    LET k == on[<<n, c>>]
        lost(s) == IF s = "Linked" THEN "Lost" ELSE "Idle"
    IN /\ OnCircuit(n, c)
       /\ Heard(In(n, c), "CLOSE")
       /\ side' = [side EXCEPT ![<<n, c>>] = lost(@)]
       /\ on' = [on EXCEPT ![<<n, c>>] = "none"]
       /\ chan' = [chan EXCEPT ![In(n, c)] = Tail(@), ![Out(n, c, k)] = <<>>]
       /\ UNCHANGED <<know, ghost, counters>>

Discard(n, c, k) ==
    /\ on[<<n, c>>] # k
    /\ chan[Out(c, n, k)] # <<>>
    /\ Head(chan[Out(c, n, k)]) # Rtl
    /\ chan' = [chan EXCEPT ![Out(c, n, k)] = Tail(@)]
    /\ UNCHANGED <<side, on, know, ghost, counters>>

ReadOk(n, c) ==
    LET k == on[<<n, c>>]
    IN /\ OnCircuit(n, c)
       /\ Heard(In(n, c), "OK")
       /\ side[<<n, c>>] = "Calling"
       /\ IF Known(n, c)
          THEN /\ chan' = [chan EXCEPT ![Out(c, n, k)] = <<>>, ![Out(n, c, k)] = <<>>]
               /\ side' = [side EXCEPT ![<<n, c>>] = "Idle",
                                       ![<<c, n>>] = IF on[<<c, n>>] = k /\ @ = "Linked"
                                                     THEN "Lost" ELSE @]
               /\ on' = [on EXCEPT ![<<n, c>>] = "none",
                                   ![<<c, n>>] = IF @ = k THEN "none" ELSE @]
               /\ UNCHANGED <<cn, users>>
          ELSE Settle(Apply(LinkUp(n, c, "S"), n, c, Head(chan[In(n, c)]).y), n, c)
       /\ UNCHANGED <<dups, ghost, counters>>

ReadData(n, c, f) ==
    LET m == f.y
        u == Speaker[m]
        key == <<u, Text[m]>>
        t == users[n][u].topic
        fresh == Flood \/ key \notin dups[n]
        known == users[n][u].via # "none"
        to == {d \in LinkedFrom(n) : IF Flood THEN d # c
                                     ELSE cn[n][f.x][d] = 0 /\ Interested(n, d, t)}
    IN /\ dups' = IF Flood THEN dups ELSE [dups EXCEPT ![n] = @ \cup {key}]
       /\ IF fresh /\ (known \/ Flood)
          THEN /\ Show(n, m, t)
               /\ Receive(In(n, c), on, ToEach(n, to, f))
          ELSE /\ Receive(In(n, c), on, None)
               /\ UNCHANGED <<shown, shownTwice>>
       /\ UNCHANGED <<side, on, cn, users, said, audience, disturbed>>

ReadFrame(n, c) ==
    /\ side[<<n, c>>] = "Linked"
    /\ OnCircuit(n, c)
    /\ chan[In(n, c)] # <<>>
    /\ Head(chan[In(n, c)]).k \in {"D", "S", "J", "L", "T", "N", "Q"}
    /\ LET f == Head(chan[In(n, c)])
       IN CASE f.k = "D" ->
                 IF f.x = n \/ ~Known(n, f.x)
                 THEN /\ Receive(In(n, c), on, None)
                      /\ UNCHANGED <<side, on, know, shown, shownTwice>>
                 ELSE ReadData(n, c, f)
            [] f.k = "S" ->
                 /\ Settle(Apply(Here, n, c, f.y), n, c)
                 /\ UNCHANGED <<dups, shown, shownTwice>>
            [] f.k \in {"J", "L", "T", "N", "Q"} ->
                 /\ Settle(Gossip(Here, n, c, f), n, c)
                 /\ UNCHANGED <<dups, shown, shownTwice>>
    /\ UNCHANGED <<said, audience, disturbed, counters>>

Rehomed(n, c, u) ==
    LET others == {d \in Node \ {c} : cn[n][Home[u]][d] > 0}
    IN IF BreakLoops /\ others # {}
       THEN CHOOSE d \in others : \A e \in others : Rank(d) <= Rank(e)
       ELSE "none"

LinkDrop(n, c) ==
    LET heardOn == {u \in User : users[n][u].via = c}
        kept == {u \in heardOn : Rehomed(n, c, u) # "none"}
        gone == IF ForgetNeighborOnly
                THEN {u \in User : Home[u] = c /\ users[n][u].via # "none"}
                ELSE heardOn \ kept
        heard == {x \in Node : cn[n][x][c] > 0}
        StillKnown(x) == BreakLoops /\ \E d \in Node \ {c} : cn[n][x][d] > 0
        leaves(d) == LET s == SeqOf({u \in gone : cn[n][Home[u]][d] = 0})
                     IN [i \in 1..Len(s) |-> Leave(Home[s[i]], s[i])]
        unlinks(d) == LET s == SeqOf({x \in heard : cn[n][x][d] = 0 /\ ~StillKnown(x)})
                      IN [i \in 1..Len(s) |-> NodeUnlink(n, s[i])]
        out == [d \in Dir |->
                    IF d[1] = n /\ Linked(n, d[2])
                    THEN IF ForgetNeighborOnly THEN <<NodeUnlink(n, c)>>
                         ELSE leaves(d[2]) \o unlinks(d[2])
                    ELSE <<>>]
        moved(x, d) == Cardinality({u \in kept : Home[u] = x /\ Rehomed(n, c, u) = d})
    IN /\ side[<<n, c>>] = "Lost"
       /\ side' = [side EXCEPT ![<<n, c>>] = "Idle"]
       /\ chan' = Put(on, chan, out)
       /\ users' = [users EXCEPT ![n] = [u \in User |->
                         CASE u \in gone -> Absent
                           [] u \in kept -> [@[u] EXCEPT !.via = Rehomed(n, c, u)]
                           [] OTHER -> @[u]]]
       /\ cn' = IF ForgetNeighborOnly
                THEN [cn EXCEPT ![n][c] = [x \in Node |-> 0]]
                ELSE [cn EXCEPT ![n] = [x \in Node |-> [d \in Node |->
                         IF d = c THEN 0 ELSE @[x][d] + moved(x, d)]]]
       /\ UNCHANGED <<on, dups, ghost, counters>>

UserJoin(u) ==
    LET h == Home[u]
    IN /\ moves < MaxMoves
       /\ users[h][u].via = "none"
       /\ users' = [users EXCEPT ![h][u] = [via |-> "local", topic |-> DefTopic]]
       /\ chan' = Put(on, chan, ToEach(h, {d \in LinkedFrom(h) : cn[h][h][d] = 0}, Join(h, u)))
       /\ moves' = moves + 1
       /\ Disturb
       /\ UNCHANGED <<side, on, cn, dups, said, shown, shownTwice, audience, dials, losses, expiries>>

UserLeave(u) ==
    LET h == Home[u]
    IN /\ moves < MaxMoves
       /\ InChat(u)
       /\ users' = [users EXCEPT ![h][u] = Absent]
       /\ chan' = Put(on, chan, ToEach(h, {d \in LinkedFrom(h) : cn[h][h][d] = 0}, Leave(h, u)))
       /\ moves' = moves + 1
       /\ Disturb
       /\ UNCHANGED <<side, on, cn, dups, said, shown, shownTwice, audience, dials, losses, expiries>>

ChangeTopic(u, t) ==
    LET h == Home[u]
    IN /\ moves < MaxMoves
       /\ InChat(u)
       /\ TrueTopic(u) # t
       /\ users' = [users EXCEPT ![h][u].topic = t]
       /\ chan' = Put(on, chan, ToEach(h, LinkedFrom(h), TopicF(h, u, t)))
       /\ moves' = moves + 1
       /\ Disturb
       /\ UNCHANGED <<side, on, cn, dups, said, shown, shownTwice, audience, dials, losses, expiries>>

PresenceAgrees ==
    \A n \in Node :
        /\ \A x \in Node \ {n} : Known(n, x) <=> Connected(n, x)
        /\ \A u \in User :
               Home[u] # n =>
                   /\ (users[n][u].via # "none") <=> (InChat(u) /\ Connected(n, Home[u]))
                   /\ users[n][u].via # "none" => users[n][u].topic = TrueTopic(u)

Say(m) ==
    LET u == Speaker[m]
        h == Home[u]
        t == TrueTopic(u)
    IN /\ m \notin said
       /\ InChat(u)
       /\ said' = said \cup {m}
       /\ Show(h, m, t)
       /\ audience' =
              [audience EXCEPT ![m] =
                   {v \in User \ {u} : InChat(v) /\ TrueTopic(v) = t /\ Connected(h, Home[v])}]
       /\ disturbed' = [disturbed EXCEPT ![m] = ~(Quiet /\ PresenceAgrees)]
       /\ chan' = Put(on, chan, ToEach(h, {d \in LinkedFrom(h) : Flood \/ Interested(h, d, t)},
                                    Data(h, m)))
       /\ UNCHANGED <<side, on, know, counters>>

LoseLink(e) ==
    LET a == e[1]
        b == e[2]
        lost(s) == CASE s = "Linked" -> "Lost" [] s = "Calling" -> "Idle" [] OTHER -> s
    IN /\ ~Race
       /\ losses < MaxLosses
       /\ side[<<a, b>>] # "Idle" \/ side[<<b, a>>] # "Idle"
       /\ side' = [side EXCEPT ![<<a, b>>] = lost(@), ![<<b, a>>] = lost(@)]
       /\ on' = [on EXCEPT ![<<a, b>>] = "none", ![<<b, a>>] = "none"]
       /\ chan' = [x \in Ckt |-> IF x[1] \in {<<a, b>>, <<b, a>>} THEN <<>> ELSE chan[x]]
       /\ losses' = losses + 1
       /\ Disturb
       /\ UNCHANGED <<know, said, shown, shownTwice, audience, dials, expiries, moves>>

LoseEnd(n, c) ==
    LET k == on[<<n, c>>]
        lost(s) == IF s = "Linked" THEN "Lost" ELSE "Idle"
    IN /\ Race
       /\ losses < MaxLosses
       /\ OnCircuit(n, c)
       /\ side' = [side EXCEPT ![<<n, c>>] = lost(@)]
       /\ on' = [on EXCEPT ![<<n, c>>] = "none"]
       /\ chan' = [chan EXCEPT ![Out(c, n, k)] = <<>>, ![Out(n, c, k)] = <<Close>>]
       /\ losses' = losses + 1
       /\ Disturb
       /\ UNCHANGED <<know, said, shown, shownTwice, audience, dials, expiries, moves>>

ExpireDup(n) ==
    /\ expiries < MaxExpiries
    /\ \E k \in dups[n] : dups' = [dups EXCEPT ![n] = @ \ {k}]
    /\ expiries' = expiries + 1
    /\ UNCHANGED <<link, cn, users, ghost, dials, losses, moves>>

Protocol(d) ==
    LET n == d[2]
        c == d[1]
    IN \/ Answer(n, c)
       \/ Replace(n, c)
       \/ Decline(n, c)
       \/ ReadClose(n, c)
       \/ \E k \in {n, c} : Discard(n, c, k)
       \/ ReadDisc(n, c)
       \/ ReadOk(n, c)
       \/ ReadFrame(n, c)
       \/ LinkDrop(n, c)

Protocols == \E d \in Dir : Protocol(d)

Next ==
    \/ Protocols
    \/ \E e \in Edge : Dial(e[1], e[2]) \/ (Race /\ Dial(e[2], e[1])) \/ LoseLink(e)
    \/ \E d \in Dir : LoseEnd(d[1], d[2])
    \/ \E u \in User : UserJoin(u) \/ UserLeave(u)
    \/ \E u \in User, t \in Topic : ChangeTopic(u, t)
    \/ \E m \in Msg : Say(m)
    \/ \E n \in Node : ExpireDup(n)

Spec == Init /\ [][Next]_vars /\ WF_vars(Protocols)

Gossips == {Fr(k, x, y, "-") : k \in {"J", "L"}, x \in Node, y \in User}
           \cup {TopicF(x, u, t) : x \in Node, u \in User, t \in Topic}
           \cup {Fr(k, x, y, "-") : k \in {"N", "Q"}, x \in Node, y \in Node}

IsFrame(f) ==
    IF f.k \in {"OK", "S"} THEN f.y \in Seq(Gossips)
    ELSE f \in {Rtl, Disc, Close} \cup Gossips \cup {Data(x, m) : x \in Node, m \in Msg}

TypeOK ==
    /\ side \in [Dir -> Sides]
    /\ on \in [Dir -> Node \cup {"none"}]
    /\ \A x \in Ckt : \A i \in 1..Len(chan[x]) : IsFrame(chan[x][i])
    /\ \A n \in Node, x \in Node, c \in Node : cn[n][x][c] \in Nat
    /\ users \in [Node -> [User -> [via : Node \cup {"none", "local"}, topic : Topic]]]
    /\ dups \in [Node -> SUBSET Key]
    /\ said \subseteq Msg
    /\ shown \in [Msg -> SUBSET User]
    /\ shownTwice \in BOOLEAN
    /\ audience \in [Msg -> SUBSET User]
    /\ disturbed \in [Msg -> BOOLEAN]
    /\ dials \in 0..MaxDials /\ losses \in 0..MaxLosses
    /\ expiries \in 0..MaxExpiries /\ moves \in 0..MaxMoves

NoMessageShownTwice == ~shownTwice

ReachesItsTopic ==
    Quiet => \A m \in said : ~disturbed[m] => audience[m] \subseteq shown[m]

PresenceAgreesWhenQuiet == Quiet => PresenceAgrees

EventuallyQuiet == <>[]Quiet

ChanBound == \A x \in Ckt : Len(chan[x]) <= 2
====
