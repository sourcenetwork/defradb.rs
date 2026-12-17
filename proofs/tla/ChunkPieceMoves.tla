--------------------------- MODULE ChunkPieceMoves ---------------------------
\* The story. Two nodes, a and b, each keep a copy of one long text. The text is
\* stored as pieces: separate documents that the parent document names in a
\* list. A reader sees the text by walking the pieces the parent names, in turn.
\* People type and delete letters on either node, and the nodes swap everything
\* they know, in any order, whenever they like.
\*
\* When a piece grows too big, a node may split it: it copies some of its letters
\* into a brand-new piece, deletes them from the old piece, and adds the new piece
\* to the parent's list. When a piece gets too small, a node may merge it: it
\* copies its letters into a neighbour, deletes the small piece and takes it off
\* the list. Both of these "move" letters from one document to another.
\*
\* The other way, "pages", never moves a letter. New text that does not fit in a
\* page goes into a new page, and a marker in the old page points at it. A
\* reader follows the markers. Pages are never merged.
\*
\* What must never happen, once both nodes hold the same state:
\*   NoLoss          a letter someone typed, and nobody deleted, is missing;
\*   NoDup           a letter shows up twice;
\*   NoResurrection  a letter someone deleted is back.
\* Letter order is left out on purpose: the model asks only whether each letter
\* is there the right number of times. (The benchmark checks order too.)
\*
\* What it mirrors: issue #4401's design and the alternatives to it, as emulated
\* in benches/benches/chunk_pieces.rs: Doc::rechunk (split and merge moves),
\* Doc::list_insert_after and Doc::list_remove (the LWW list and the sequence
\* list), Doc::insert_paragraph for pages, and sync (the swap).
EXTENDS Naturals, FiniteSets \* Numbers for counters, Cardinality for counting copies.

CONSTANTS
    Mode,          \* How the parent names its pieces: "MoveLww", "MoveSeq" or "Pages".
    Deterministic, \* TRUE: a split's piece and list line are named by its letters, so equal splits are one split (unsigned blocks).
                   \* FALSE: each node's split is its own, as when every author signs its blocks.
    Splitters,     \* The nodes allowed to split and merge: both, or a single leader.
    AllowDelete,   \* TRUE: people may delete letters.
    AllowMerge,    \* TRUE: a small piece may be merged into another one.
    MaxMoves       \* How many splits, merges or new pages one node may make; keeps the search small.

Nodes == {"a", "b"} \* The two nodes.
InitChars == {"c1", "c2"} \* The letters the text starts with, in the first piece.
NewChars == {"x", "y"} \* Letters people may type later, each at most once.
Letters == InitChars \cup NewChars \* Every letter the model knows.
\* A piece's name is a triple: what made it, a set saying who or what, and a number.
Root == <<"root", {}, 0>> \* The first piece, which every node starts with.

VARIABLES
    ins,    \* ins[n]: every copy of a letter node n has heard of, as <<piece, letter, origin>>.
    del,    \* del[n]: the copies node n knows were deleted (their tombstones).
    gone,   \* gone[n]: the pieces node n knows were deleted as whole documents.
    lval,   \* lval[n]: the LWW list at node n, a set of pieces.
    lts,    \* lts[n]: the LWW list's timestamp at node n, <<counter, node rank>>.
    lines,  \* lines[n]: the sequence list's lines at node n, each <<piece, who wrote the line>>.
    lrem,   \* lrem[n]: the sequence list's lines node n knows were removed.
    refs,   \* refs[n]: page markers at node n, each <<page holding it, page it points to>>.
    moves,  \* moves[n]: how many splits, merges or new pages node n has made.
    typed,  \* Bookkeeping only: the letters people typed after the start.
    erased  \* Bookkeeping only: the letters people deleted.

vars == <<ins, del, gone, lval, lts, lines, lrem, refs, moves, typed, erased>> \* All state together.

Init ==
    /\ ins = [n \in Nodes |-> {<<Root, c, "init">> : c \in InitChars}] \* Both start with the letters in the first piece.
    /\ del = [n \in Nodes |-> {}] \* Nothing is deleted yet.
    /\ gone = [n \in Nodes |-> {}] \* No piece is deleted yet.
    /\ lval = [n \in Nodes |-> {Root}] \* The LWW list names the first piece.
    /\ lts = [n \in Nodes |-> <<0, 0>>] \* Its timestamp is the oldest one.
    /\ lines = [n \in Nodes |-> {<<Root, "init">>}] \* The sequence list has one line, for the first piece.
    /\ lrem = [n \in Nodes |-> {}] \* No line is removed yet.
    /\ refs = [n \in Nodes |-> {}] \* No page markers yet.
    /\ moves = [n \in Nodes |-> 0] \* Nobody has split, merged or made a page.
    /\ typed = {} \* Nobody has typed.
    /\ erased = {} \* Nobody has deleted.

Rank(n) == IF n = "a" THEN 1 ELSE 2 \* Breaks LWW timestamp ties: b's write wins a tie.
\* x is a later LWW timestamp than y: bigger counter, or same counter and bigger rank.
Later(x, y) == x[1] > y[1] \/ (x[1] = y[1] /\ x[2] > y[2])
Live(n) == ins[n] \ del[n] \* The copies node n holds and has not seen deleted.

\* The pages a reader at n reaches from the first page by following markers (three hops cover the model).
Reach(n) ==
    LET l1 == {Root} \cup {r[2] : r \in {x \in refs[n] : x[1] = Root}} \* The first page and what it points to.
        l2 == l1 \cup {r[2] : r \in {x \in refs[n] : x[1] \in l1}} \* One hop further.
    IN l2 \cup {r[2] : r \in {x \in refs[n] : x[1] \in l2}} \* And one more.

\* The entries a reader at n walks: one per time the parent names a piece.
Entries(n) ==
    CASE Mode = "MoveLww" -> {<<p, "lww">> : p \in lval[n]} \* A set names each piece once.
      [] Mode = "MoveSeq" -> lines[n] \ lrem[n] \* Every line that is not removed; two lines may name one piece.
      [] Mode = "Pages" -> {<<p, "page">> : p \in Reach(n)} \* Every page the markers reach.

Shown(n) == {e \in Entries(n) : e[1] \notin gone[n]} \* Entries whose piece still exists.
Pieces(n) == {e[1] : e \in Shown(n)} \* The pieces a reader at n sees.
\* Every place a reader at n sees letter c: an entry, and a live copy of c in that entry's piece.
Spots(n, c) == {s \in Shown(n) \X Live(n) : s[2][1] = s[1][1] /\ s[2][2] = c}
Count(n, c) == Cardinality(Spots(n, c)) \* How many times a reader at n sees c.
LettersIn(n, p) == {i[2] : i \in {j \in Live(n) : j[1] = p}} \* The letters node n holds live in piece p.

\* Adds piece q to the parent's list at node n.
AddToList(n, q) ==
    IF Mode = "MoveLww"
    THEN /\ lval' = [lval EXCEPT ![n] = @ \cup {q}] \* The whole list is written again, with q in it.
         /\ lts' = [lts EXCEPT ![n] = <<@[1] + 1, Rank(n)>>] \* With a newer timestamp.
         /\ UNCHANGED <<lines, lrem>> \* The sequence list is not used.
    \* A content-named split's line is the same operation on every node (defradb's unsigned blocks carry no author), so it merges into one line.
    ELSE /\ lines' = [lines EXCEPT ![n] = @ \cup {<<q, IF Deterministic THEN "det" ELSE n>>}] \* One new line.
         /\ UNCHANGED <<lval, lts, lrem>> \* The LWW list is not used.

\* Takes piece q off the parent's list at node n.
RemoveFromList(n, q) ==
    IF Mode = "MoveLww"
    THEN /\ lval' = [lval EXCEPT ![n] = @ \ {q}] \* The whole list is written again, without q.
         /\ lts' = [lts EXCEPT ![n] = <<@[1] + 1, Rank(n)>>] \* With a newer timestamp.
         /\ UNCHANGED <<lines, lrem>> \* The sequence list is not used.
    ELSE /\ lrem' = [lrem EXCEPT ![n] = @ \cup {l \in lines[n] : l[1] = q}] \* Every line naming q that n sees.
         /\ UNCHANGED <<lval, lts, lines>> \* The LWW list is not used.

\* Someone at n types a fresh letter c into piece p.
Type(n, c, p) ==
    /\ c \in NewChars \ typed \* A letter nobody has typed yet.
    /\ p \in Pieces(n) \* Into a piece the reader at n sees.
    /\ ins' = [ins EXCEPT ![n] = @ \cup {<<p, c, "user">>}] \* The letter's one copy lives in p.
    /\ typed' = typed \cup {c} \* Remember it was typed.
    /\ UNCHANGED <<del, gone, lval, lts, lines, lrem, refs, moves, erased>> \* Nothing else changes.

\* Pages only: someone at n types c where it does not fit, so c starts a new page that p marks.
TypeNewPage(n, c, p) ==
    /\ Mode = "Pages" \* Only the pages layout makes pages.
    /\ moves[n] < MaxMoves \* Within the bound.
    /\ c \in NewChars \ typed \* A letter nobody has typed yet.
    /\ p \in Pieces(n) \* The page the text belongs in.
    /\ LET q == <<"page", {n}, moves[n]>> \* A new page, named by its maker and count.
       IN /\ ins' = [ins EXCEPT ![n] = @ \cup {<<q, c, "user">>}] \* The letter lives in the new page.
          /\ refs' = [refs EXCEPT ![n] = @ \cup {<<p, q>>}] \* A marker in p points at the new page.
    /\ moves' = [moves EXCEPT ![n] = @ + 1] \* Count the new page.
    /\ typed' = typed \cup {c} \* Remember it was typed.
    /\ UNCHANGED <<del, gone, lval, lts, lines, lrem, erased>> \* Nothing is moved or deleted.

\* Someone at n deletes letter c everywhere they see it.
Erase(n, c) ==
    /\ AllowDelete \* Deleting is switched on.
    /\ Spots(n, c) # {} \* They can see c.
    /\ del' = [del EXCEPT ![n] = @ \cup {s[2] : s \in Spots(n, c)}] \* Tombstone every copy they see.
    /\ erased' = erased \cup {c} \* Remember c was deleted.
    /\ UNCHANGED <<ins, gone, lval, lts, lines, lrem, refs, moves, typed>> \* Nothing else changes.

\* Node n splits piece p: the letters S move into a new piece.
Split(n, p, S) ==
    /\ Mode # "Pages" \* Pages never move letters.
    /\ n \in Splitters \* Only allowed nodes split.
    /\ moves[n] < MaxMoves \* Within the bound.
    /\ p \in Pieces(n) \* A piece n sees.
    /\ S # {} /\ S \subseteq LettersIn(n, p) /\ S # LettersIn(n, p) \* Some of its letters, not all.
    /\ LET q == IF Deterministic THEN <<"content", S, 0>> ELSE <<"node", {n}, moves[n]>> \* The new piece's name.
           o == IF Deterministic THEN "det" ELSE n \* Equal deterministic splits make equal copies.
       IN /\ ins' = [ins EXCEPT ![n] = @ \cup {<<q, c, o>> : c \in S}] \* New copies of S in the new piece.
          /\ del' = [del EXCEPT ![n] = @ \cup {i \in Live(n) : i[1] = p /\ i[2] \in S}] \* The old copies are deleted.
          /\ AddToList(n, q) \* The parent's list gains the new piece.
    /\ moves' = [moves EXCEPT ![n] = @ + 1] \* Count the split.
    /\ UNCHANGED <<gone, refs, typed, erased>> \* No document is deleted.

\* Node n merges piece q into piece p: q's letters move to p, and q is deleted.
MergeInto(n, q, p) ==
    /\ Mode # "Pages" /\ AllowMerge \* Pages never merge; merging must be switched on.
    /\ n \in Splitters \* Only allowed nodes merge.
    /\ moves[n] < MaxMoves \* Within the bound.
    /\ p \in Pieces(n) /\ q \in Pieces(n) /\ p # q \* Two different pieces n sees.
    /\ ins' = [ins EXCEPT ![n] = @ \cup {<<p, c, n>> : c \in LettersIn(n, q)}] \* New copies of q's letters in p.
    /\ del' = [del EXCEPT ![n] = @ \cup {i \in Live(n) : i[1] = q}] \* q's copies are deleted.
    /\ gone' = [gone EXCEPT ![n] = @ \cup {q}] \* The document q is deleted.
    /\ RemoveFromList(n, q) \* And taken off the list.
    /\ moves' = [moves EXCEPT ![n] = @ + 1] \* Count the merge.
    /\ UNCHANGED <<refs, typed, erased>> \* Nothing else changes.

\* Node n takes in everything node m knows: copies, tombstones, deletions, list lines and markers grow; the LWW list keeps the later write.
Sync(m, n) ==
    /\ m # n \* Two different nodes.
    /\ ins' = [ins EXCEPT ![n] = @ \cup ins[m]] \* Every copy.
    /\ del' = [del EXCEPT ![n] = @ \cup del[m]] \* Every tombstone.
    /\ gone' = [gone EXCEPT ![n] = @ \cup gone[m]] \* Every deleted piece.
    /\ lines' = [lines EXCEPT ![n] = @ \cup lines[m]] \* Every list line.
    /\ lrem' = [lrem EXCEPT ![n] = @ \cup lrem[m]] \* Every removed line.
    /\ refs' = [refs EXCEPT ![n] = @ \cup refs[m]] \* Every page marker.
    /\ IF Later(lts[m], lts[n]) \* m's LWW list is newer:
       THEN /\ lval' = [lval EXCEPT ![n] = lval[m]] \* n takes it whole,
            /\ lts' = [lts EXCEPT ![n] = lts[m]] \* with its timestamp.
       ELSE UNCHANGED <<lval, lts>> \* Otherwise n keeps its own.
    /\ UNCHANGED <<moves, typed, erased>> \* Bookkeeping is unchanged.

Next ==
    \/ \E n \in Nodes : \E c \in NewChars, p \in Pieces(n) : Type(n, c, p) \/ TypeNewPage(n, c, p) \* Typing.
    \/ \E n \in Nodes, c \in Letters : Erase(n, c) \* Deleting.
    \/ \E n \in Nodes : \E p \in Pieces(n), S \in SUBSET Letters : Split(n, p, S) \* Splitting.
    \/ \E n \in Nodes : \E p, q \in Pieces(n) : MergeInto(n, q, p) \* Merging.
    \/ \E m, n \in Nodes : Sync(m, n) \* Swapping.

Spec == Init /\ [][Next]_vars \* Start as above and take those steps, in any order.

\* Both nodes hold exactly the same state: the moment a reader on either sees the settled text.
Converged ==
    /\ ins["a"] = ins["b"] /\ del["a"] = del["b"] /\ gone["a"] = gone["b"] \* Same copies, tombstones, deletions.
    /\ lval["a"] = lval["b"] /\ lines["a"] = lines["b"] /\ lrem["a"] = lrem["b"] \* Same lists.
    /\ refs["a"] = refs["b"] \* Same page markers.

\* Every letter someone typed (or started with) and nobody deleted is there once both nodes agree.
NoLoss == Converged => \A c \in (InitChars \cup typed) \ erased : Count("a", c) >= 1
\* No letter is there twice once both nodes agree.
NoDup == Converged => \A c \in Letters : Count("a", c) <= 1
\* No deleted letter is back once both nodes agree.
NoResurrection == Converged => \A c \in erased : Count("a", c) = 0
=============================================================================
