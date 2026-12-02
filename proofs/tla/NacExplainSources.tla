-------------------------- MODULE NacExplainSources --------------------------
\* The story. A node's admin hands a permission to a source, and a source can
\* hand it on: a source may list the actor, or list other sources, and the
\* lists may loop back on themselves. Asked why the actor holds a
\* permission, the node answers with one entry for every source that lists
\* the actor: that source's chain of sources from the node, outermost first.
\*
\* The node walks the sources one level at a time. It expands a level's
\* entries in chain order, smallest first, and remembers every source it has
\* met, so each source is met once. When no level is left it sorts the
\* entries it found and answers.
\*
\* What must never happen: a reachable source that lists the actor is left
\* out; an entry is not a real chain, is longer than its source's shortest
\* chain, or is not the smallest among equally short chains; the answer is out
\* of order; or the walk goes on forever because the sources loop.
\*
\* Every graph on the nodes below is tried, loops included: TLC picks the
\* stored edges and the granting sources in the first state.
\*
\* Models crates/engine/acp/src/nac/node_acp/explain.rs (source_paths,
\* explain_subject).
EXTENDS Naturals, Sequences, FiniteSets, TLC

\* Each constant is one guard of the design; a RED configuration flips one.
\* SortLevels: each level is expanded smallest chain first (FALSE: in any
\*   order, as the store happened to list the sources).
\* UseVisited: a source already met is not met again (FALSE: no memory, so a
\*   loop of sources is walked round and round).
\* FirstMatch: the walk stops at the first source that lists the actor
\*   (TRUE: the old bug; FALSE: the walk lists every one).
CONSTANTS SortLevels, UseVisited, FirstMatch

\* The node itself: where every walk starts.
Root == 0
\* The sources: three, enough for a diamond, a loop and a chain of three.
Sources == {1, 2, 3}
\* Every place an edge can start: the node or a source.
Nodes == {Root} \cup Sources
\* No source's shortest chain is longer than the number of sources.
MaxLen == Cardinality(Sources)

\* edges: the stored relationships, `<<u, w>>` meaning u lists source w.
\* grants: the sources that list the actor directly.
\* level: the entries of the level being expanded, each <<chain, source>>.
\* next: the entries found for the level after it.
\* visited: every source met so far.
\* found: the chains of sources found listing the actor, in finding order.
\* depth: how many levels have been opened after the node's own.
\* out: the answer, once the walk is done.
\* phase: "walk" while walking, "done" once answered.
VARIABLES edges, grants, level, next, visited, found, depth, out, phase

\* All variables, for stuttering.
vars == <<edges, grants, level, next, visited, found, depth, out, phase>>

\* Dictionary order on chains, as Rust compares `Vec`s: the empty chain first,
\* then by first word, then by the rest.
RECURSIVE LexLe(_, _)
\* Chain a comes no later than chain b.
LexLe(a, b) ==
    \* The empty chain comes first.
    IF a = <<>> THEN TRUE
    \* A nonempty chain never comes before the empty one.
    ELSE IF b = <<>> THEN FALSE
    \* Otherwise the first words decide, or the rests when those are equal.
    ELSE a[1] < b[1] \/ (a[1] = b[1] /\ LexLe(Tail(a), Tail(b)))

\* Chain a comes strictly before chain b.
LexLt(a, b) == LexLe(a, b) /\ a # b

\* The sources u lists.
Succ(u) == {w \in Sources : <<u, w>> \in edges}

\* The last source of a nonempty chain.
Last(c) == c[Len(c)]

\* Every real chain from the node of exactly n sources: the node lists the
\* first, and each lists the next.
ChainsOfLen(n) ==
    {c \in [1..n -> Sources] :
        \* The node lists the first source.
        /\ <<Root, c[1]>> \in edges
        \* Each source lists the one after it.
        /\ \A i \in 1..(n - 1) : <<c[i], c[i + 1]>> \in edges}

\* Every real chain of one to MaxLen sources; a shortest chain is never longer.
Chains == UNION {ChainsOfLen(n) : n \in 1..MaxLen}

\* The sources some real chain reaches.
Reachable == {Last(c) : c \in Chains}

\* The level entries the walk may expand next: the one with the smallest
\* chain when levels are sorted, else any of them.
Pick == IF SortLevels
        \* Sorted: the entry no other entry's chain comes before.
        THEN {e \in level : \A o \in level : LexLe(e[1], o[1])}
        \* Unsorted: whichever the store gave first.
        ELSE level

\* The first state: any stored graph, the node's own entry to expand, the
\* node already met.
Init ==
    \* Any edges between the node and the sources, loops included.
    /\ edges \in SUBSET (Nodes \X Sources)
    \* Any sources listing the actor.
    /\ grants \in SUBSET Sources
    \* The node, with the empty chain.
    /\ level = {<<<<>>, Root>>}
    \* Nothing for the next level yet.
    /\ next = {}
    \* The node is met.
    /\ visited = {Root}
    \* Nothing found yet.
    /\ found = <<>>
    \* No level opened yet past the node's.
    /\ depth = 0
    \* No answer yet.
    /\ out = <<>>
    \* Walking.
    /\ phase = "walk"

\* Expand one entry of the level: note it if its source lists the actor, and
\* put every source it lists that was not met yet into the next level.
Expand ==
    \* Still walking, with an entry left in this level.
    /\ phase = "walk"
    /\ level # {}
    \* The entry to expand.
    /\ \E e \in Pick :
        \* Its chain, its source, and the sources it lists still to meet.
        LET c == e[1]
            u == e[2]
            new == IF UseVisited THEN Succ(u) \ visited ELSE Succ(u)
            \* Whether its source lists the actor (the node's own grant is not a source).
            grant == c # <<>> /\ u \in grants
        IN
        \* The entry is done.
        /\ level' = level \ {e}
        \* The new sources are met.
        /\ visited' = visited \cup new
        \* Each new source goes to the next level with the chain extended.
        /\ next' = next \cup {<<Append(c, w), w>> : w \in new}
        \* A granting source's chain is found.
        /\ found' = IF grant THEN Append(found, c) ELSE found
        \* The first-match walk answers with it at once; the right walk goes on.
        /\ IF grant /\ FirstMatch
           THEN out' = <<c>> /\ phase' = "done"
           ELSE UNCHANGED <<out, phase>>
    \* The graph never changes, nor does the level count within a level.
    /\ UNCHANGED <<edges, grants, depth>>

\* Open the next level once this one is expanded.
NextLevel ==
    \* Walking, this level done, and something waits.
    /\ phase = "walk"
    /\ level = {}
    /\ next # {}
    \* The waiting entries become the level.
    /\ level' = next
    \* Nothing waits now.
    /\ next' = {}
    \* One more level opened.
    /\ depth' = depth + 1
    \* Nothing else changes.
    /\ UNCHANGED <<edges, grants, visited, found, out, phase>>

\* No level left: sort what was found and answer.
Finish ==
    \* Walking, with nothing left to expand or open.
    /\ phase = "walk"
    /\ level = {}
    /\ next = {}
    \* The found chains, sorted.
    /\ out' = SortSeq(found, LexLt)
    \* Answered.
    /\ phase' = "done"
    \* Nothing else changes.
    /\ UNCHANGED <<edges, grants, level, next, visited, found, depth>>

\* Every step the walk can take.
Next == Expand \/ NextLevel \/ Finish

\* The walk, always taking a step while one is possible.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Every variable holds what it should.
TypeOK ==
    \* Edges and grants from the picture.
    /\ edges \subseteq Nodes \X Sources
    /\ grants \subseteq Sources
    \* The walk is walking or done.
    /\ phase \in {"walk", "done"}
    \* The level count is a number.
    /\ depth \in Nat

\* The walk is answered.
Done == phase = "done"

\* Every reachable source that lists the actor has an entry ending at it.
INV_EverySourceListed ==
    \* Once answered.
    Done => \A v \in grants \cap Reachable :
        \* Some entry ends at that source.
        \E i \in 1..Len(out) : Last(out[i]) = v

\* Every entry is a real chain from the node.
INV_RealChains ==
    \* Once answered, each entry is a real chain.
    Done => \A i \in 1..Len(out) : out[i] \in Chains

\* Every entry is the shortest chain to its source, and the smallest in
\* dictionary order among equally short ones.
INV_ShortestSmallest ==
    \* Once answered, against every real chain to the same source.
    Done => \A i \in 1..Len(out) : \A c \in Chains :
        \* Same source.
        Last(c) = Last(out[i]) =>
            \* Ours is shorter, or as short and no later.
            \/ Len(out[i]) < Len(c)
            \/ (Len(out[i]) = Len(c) /\ LexLe(out[i], c))

\* The answer comes sorted, smallest chain first.
INV_Sorted ==
    \* Once answered, each entry before the next.
    Done => \A i \in 1..(Len(out) - 1) : LexLt(out[i], out[i + 1])

\* The walk never opens more levels than there are sources: it cannot loop.
INV_WalkEnds == depth <= MaxLen

\* The walk always answers.
Terminates == <>Done
=============================================================================
