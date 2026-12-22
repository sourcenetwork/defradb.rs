---- MODULE BackupHistorySegments ----
\* The story, in plain words.
\*
\* An export writes one document's history: every block its heads reach,
\* each after the blocks it names (its links), so a restore never meets a
\* block before what it points at. The file writes the blocks by key:
\* priority, then kind (a field block before the composite of its priority),
\* then CID. As long as every link goes to a smaller key, that order puts
\* every block after its links.
\*
\* A long history does not fit in memory, so the export never holds it
\* whole. It walks from the heads and always opens the held block with the
\* highest key: since links go down, it meets the blocks in exactly the
\* reverse of the written order, holding only the few between (its
\* frontier). On that first walk it keeps a checkpoint now and then: a copy
\* of the frontier, taken only between two priorities, once at least
\* SegmentSize blocks have passed since the last one (the code also keeps
\* one once a few megabytes have; when is a matter of memory, not of
\* order, so the model counts blocks alone). Then it writes the
\* history segment by segment, from the last checkpoint (the oldest blocks)
\* back to the first: each segment is walked again from its checkpoint, down
\* to the next checkpoint's priority, and written reversed. Only one
\* segment's blocks are held at a time.
\*
\* A block merged from a peer keeps whatever priority it came with, so one
\* of its links may go up instead of down. The first walk notices a link to a
\* key no smaller than its block's and writes that history links-first
\* instead, block by block once its links are written.
\*
\* What must never happen:
\*   1. a block written before a block it names - INV_LinksFirst;
\*   2. a block written twice - INV_Once;
\*   3. a finished export that left a block of the history out - INV_Whole;
\*   4. a segmented file that differs from the one the first walk alone would
\*      write, the order a short history is written in - INV_SameAsHeld;
\*   5. a segment holding more than SegmentSize blocks plus one priority's
\*      worth - INV_SegmentBound.
\*
\* The guards, each with a RED configuration that removes or breaks it:
\*   - BetweenPriorities: a checkpoint is taken only once every block of the
\*     priority above has been opened. Red_MidPriority takes one in the
\*     middle of a priority: the segment above stops at that priority, the
\*     blocks of it the first walk had already passed are in neither
\*     segment, and the export loses them (INV_Whole).
\*   - FloorExcluded: a segment stops at the next checkpoint's priority, not
\*     below it. Red_FloorIncluded also writes that priority, which the next
\*     segment writes again (INV_Once).
\*   - CheckBroken: the walk checks every new link goes down. Red_NoBrokenCheck
\*     walks a history with a link that goes up by key: the block it names,
\*     opened already, comes back into the frontier and is written twice
\*     (INV_Once), after the block naming it.
\*
\* Correspondence to code (crates/database/db/src/backup/car_export):
\*   - WalkStep        <-> document.rs ordered (Frontier::pop, Frontier::expand)
\*   - the checkpoint  <-> document.rs ordered, `since >= segment && priority < last`
\*   - Fallback        <-> unordered.rs walk, links_first
\*   - SegStep/SegEnd  <-> document.rs segment, `key.0 <= floor`
\*   - Reverse(popped) <-> Shape::Held, the order a short history is written in
\* Modelled: the order and coverage of the written blocks. Not modelled:
\* bytes, signatures as their own kind (a signature is a link of its
\* composite at the same priority, kind 0), encryption blocks (written first,
\* leaves), reads failing (a pruned history is refused before any byte).

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS SegmentSize, BetweenPriorities, FloorExcluded, CheckBroken, Graphs

\* A history: per block id, its priority, kind and links; and its heads.
\* Kind: 0 a signature, 1 a field block, 2 a composite.
B(p, k, l) == [pri |-> p, kind |-> k, links |-> l]

\* Two fields a and b; composites at 1..4, a signature on the composite at 3.
Linear == [blocks |-> <<B(1, 1, {}), B(1, 1, {}), B(1, 2, {1, 2}), B(2, 1, {1}),
                       B(2, 2, {3, 4}), B(3, 1, {2}), B(3, 2, {5, 6, 8}),
                       B(3, 0, {}), B(4, 1, {4}), B(4, 2, {7, 9})>>,
           heads |-> {10}]
\* Two writers update at priority 2 at once; a merge at 3 joins them.
Branches == [blocks |-> <<B(1, 1, {}), B(1, 2, {1}), B(2, 1, {1}), B(2, 2, {2, 3}),
                         B(2, 1, {1}), B(2, 2, {2, 5}), B(3, 1, {3, 5}),
                         B(3, 2, {4, 6, 7})>>,
             heads |-> {8}]
\* A peer's field block at priority 5 under a composite at 2: the link from
\* 4 to 3 goes up by key.
Upward == [blocks |-> <<B(1, 1, {}), B(1, 2, {1}), B(5, 1, {1}), B(2, 2, {2, 3}),
                       B(6, 2, {4, 3})>>,
           heads |-> {5}]

GraphOf(name) == CASE name = "Linear" -> Linear
                   [] name = "Branches" -> Branches
                   [] name = "Upward" -> Upward

VARIABLES g, phase, frontier, popped, checkpoints, last, since,
          k, segFront, segOut, floor, out
vars == <<g, phase, frontier, popped, checkpoints, last, since,
          k, segFront, segOut, floor, out>>

Ids == DOMAIN g.blocks
Pri(b) == g.blocks[b].pri
Links(b) == g.blocks[b].links
\* Keys compare by priority, then kind, then id (the CID).
Less(a, b) == \/ Pri(a) < Pri(b)
              \/ Pri(a) = Pri(b) /\ g.blocks[a].kind < g.blocks[b].kind
              \/ Pri(a) = Pri(b) /\ g.blocks[a].kind = g.blocks[b].kind /\ a < b
Max(S) == CHOOSE m \in S : \A o \in S \ {m} : Less(o, m)
TopPri(S) == Pri(Max(S))
Range(s) == {s[i] : i \in DOMAIN s}
Reverse(s) == [i \in 1..Len(s) |-> s[Len(s) + 1 - i]]
RECURSIVE Reach(_, _)
Reach(S, n) == IF n = 0 THEN S ELSE Reach(S \cup UNION {Links(b) : b \in S}, n - 1)
History == Reach(g.heads, Cardinality(Ids))
\* The most blocks one priority of the history holds.
Width == LET counts == {Cardinality({b \in History : Pri(b) = p}) : p \in {Pri(x) : x \in History}}
         IN CHOOSE w \in counts : \A c \in counts : c <= w

Init == /\ g \in {GraphOf(name) : name \in Graphs}
        /\ phase = "walk"
        /\ frontier = g.heads
        /\ popped = <<>>
        /\ checkpoints = <<[top |-> TopPri(g.heads), front |-> g.heads]>>
        /\ last = TopPri(g.heads)
        /\ since = 0
        /\ k = 0 /\ segFront = {} /\ segOut = <<>> /\ floor = 0
        /\ out = <<>>

\* The first walk opens the held block with the highest key, after taking a
\* checkpoint if one is due.
WalkStep ==
    /\ phase = "walk" /\ frontier # {}
    /\ LET top == TopPri(frontier)
           due == since >= SegmentSize /\ (top < last \/ ~BetweenPriorities)
           m == Max(frontier)
           new == Links(m) \ frontier
           broken == \E c \in new : ~Less(c, m)
       IN /\ checkpoints' = IF due
                            THEN Append(checkpoints, [top |-> top, front |-> frontier])
                            ELSE checkpoints
          /\ IF broken /\ CheckBroken
             THEN /\ phase' = "fallback"
                  /\ UNCHANGED <<frontier, popped, last, since>>
             ELSE /\ frontier' = (frontier \ {m}) \cup new
                  /\ popped' = Append(popped, m)
                  /\ last' = Pri(m)
                  /\ since' = IF due THEN 1 ELSE since + 1
                  /\ UNCHANGED phase
    /\ UNCHANGED <<g, k, segFront, segOut, floor, out>>

\* Segment `i` starts from its checkpoint and stops at the next one's top.
Start(i) == /\ k' = i
            /\ segFront' = checkpoints[i].front
            /\ segOut' = <<>>
            /\ floor' = IF i < Len(checkpoints) THEN checkpoints[i + 1].top ELSE 0

WalkDone ==
    /\ phase = "walk" /\ frontier = {}
    /\ phase' = "write"
    /\ Start(Len(checkpoints))
    /\ UNCHANGED <<g, frontier, popped, checkpoints, last, since, out>>

Stops(m) == IF FloorExcluded THEN Pri(m) <= floor ELSE Pri(m) < floor

SegStep ==
    /\ phase = "write" /\ segFront # {}
    /\ ~Stops(Max(segFront))
    /\ LET m == Max(segFront)
       IN /\ segFront' = (segFront \ {m}) \cup Links(m)
          /\ segOut' = Append(segOut, m)
    /\ UNCHANGED <<g, phase, frontier, popped, checkpoints, last, since, k, floor, out>>

SegEnd ==
    /\ phase = "write"
    /\ IF segFront = {} THEN TRUE ELSE Stops(Max(segFront))
    /\ out' = out \o Reverse(segOut)
    /\ IF k = 1
       THEN /\ phase' = "done"
            /\ UNCHANGED <<k, segFront, segOut, floor>>
       ELSE /\ Start(k - 1)
            /\ UNCHANGED phase
    /\ UNCHANGED <<g, frontier, popped, checkpoints, last, since>>

\* Links-first: any block of the history whose links are all written.
Fallback ==
    /\ phase = "fallback"
    /\ IF Range(out) = History
       THEN /\ phase' = "done" /\ UNCHANGED out
       ELSE \E b \in History \ Range(out) :
              /\ Links(b) \subseteq Range(out)
              /\ out' = Append(out, b)
              /\ UNCHANGED phase
    /\ UNCHANGED <<g, frontier, popped, checkpoints, last, since, k, segFront, segOut, floor>>

Done == phase = "done" /\ UNCHANGED vars

Next == WalkStep \/ WalkDone \/ SegStep \/ SegEnd \/ Fallback \/ Done

Spec == Init /\ [][Next]_vars

TypeOK == /\ phase \in {"walk", "write", "fallback", "done"}
          /\ frontier \subseteq Ids /\ segFront \subseteq Ids
          /\ Range(out) \subseteq Ids

INV_LinksFirst == \A i \in 1..Len(out) : \A c \in Links(out[i]) :
                     \E j \in 1..(i - 1) : out[j] = c
INV_Once == \A i, j \in 1..Len(out) : i # j => out[i] # out[j]
INV_Whole == phase = "done" => Range(out) = History
INV_SameAsHeld == phase = "done" /\ Len(popped) = Cardinality(History)
                     => out = Reverse(popped)
INV_SegmentBound == Len(segOut) <= SegmentSize + Width
====
