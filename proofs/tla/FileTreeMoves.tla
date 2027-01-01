--------------------------- MODULE FileTreeMoves ---------------------------
\* THE STORY. A file tree is an ordinary collection: every folder is one
\* document, and its `parent` field says which folder it is in. Two machines
\* each hold a copy and both can move and delete folders while they are apart.
\* Later they exchange documents, and for each document the newest write wins.
\*
\* WHAT CAN GO WRONG. Ann moves folder 1 into folder 2. At the same time Bob
\* moves folder 2 into folder 1. Each move is fine alone. After the exchange 1
\* is inside 2 and 2 is inside 1: a loop, and neither is in the tree any more.
\* Or Ann deletes an empty folder while Bob moves something into it. Or Ann deletes
\* 2 with all that is in it. She is shown 2 inside 1, but the document of 1 says it
\* is in 2, and 1 must not go with it.
\*
\* WHAT MUST NEVER HAPPEN. A folder that is not deleted must never vanish from
\* the tree, two machines with the same documents must never show two trees, and
\* a move must change the place of the moved folder and of nothing else. A removal
\* must take the folder and what is shown below it, and nothing else.
\*
\* THE RULE. Nothing is repaired behind anyone's back. The tree is READ from the
\* documents: a folder whose parent is gone is shown at the top, and of the
\* folders in a loop the one with the smallest ID is shown at the top. A person
\* who then moves a folder of that loop also writes down where the shown one is.
\*
\* Code it models:
\*   crates/entry-points/file-tree/src/moves.rs `rename`, `refuse_into_itself`, `untangle`, `walk`,
\*     `remove`, `remove_all`, `stray_above`
\*   crates/entry-points/file-tree/src/strays.rs `strays`
EXTENDS Naturals, FiniteSets
\* How many folders there are; their IDs are 1 to this number.
CONSTANT Count
\* The machines, as numbers, so that two writes made at one time have an order.
CONSTANT Nodes
\* How many moves are made in all, which keeps the model finite.
CONSTANT MaxMoves
\* Whether folders are deleted too.
CONSTANT MayDelete
\* GUARD: a move into the folder itself, or below it, is refused.
CONSTANT CheckMove
\* GUARD: a loop is opened by showing one of its folders at the top.
CONSTANT OpenLoops
\* GUARD: that folder is picked by its ID and not by what arrived last.
CONSTANT PickById
\* GUARD: a folder whose parent is deleted is shown at the top.
CONSTANT LiftOrphans
\* GUARD: a move of a folder in a loop writes down the shown place of the other.
CONSTANT PinShown
\* GUARD: a removal takes what is shown below the folder, not what its documents say.
CONSTANT RemoveShown

\* The folders.
Folders == 1..Count
\* The top of the tree. It is no document, and it can not be moved or deleted.
\* Here it stands for two lists a caller sees: what was put at the top, and the
\* strays, which are shown beside it.
Top == 0
\* Every place a folder can be in.
Places == Folders \cup {Top}

VARIABLES
  \* reg[n][x] is what machine n holds of folder x: the parent, the stamp of the
  \* write that set it, and the machine that wrote it.
  reg,
  \* dead[n] is the set of folders machine n knows to be deleted.
  dead,
  \* last[n] is the folder whose document changed last at machine n. Only the
  \* broken rule looks at it.
  last,
  \* moves counts the moves made.
  moves,
  \* placed is FALSE once a move did not put its folder where the person asked.
  placed,
  \* still is FALSE once a move or a removal changed the shown place of another folder.
  still,
  \* spared is FALSE once a removal took a folder that was not shown below the
  \* removed one.
  spared
\* All state variables together.
vars == <<reg, dead, last, moves, placed, still, spared>>

\* The parent of x as the document at machine n says it, but a deleted parent
\* counts as the top when orphans are lifted.
Parent(r, d, x) == IF LiftOrphans /\ r[x].parent \in d THEN Top ELSE r[x].parent

\* The places met on the way up from x in the parent function p, at most k steps.
RECURSIVE Above(_, _, _)
Above(p, x, k) == IF k = 0 \/ x = Top THEN {}
                  ELSE {p[x]} \cup Above(p, p[x], k - 1)

\* Every place above x. Count + 1 steps reach the top or go around any loop.
Up(p, x) == Above(p, x, Count + 1)

\* x is in a loop when going up from it comes back to it.
InLoop(p, x) == x \in Up(p, x)

\* Whether x is the folder of its loop that is shown at the top. Going up from a
\* folder in a loop meets exactly the folders of the loop.
Chosen(p, l, x) ==
  /\ OpenLoops
  /\ InLoop(p, x)
  /\ IF PickById \/ l \notin Up(p, x)
     THEN \A y \in Up(p, x) : x <= y
     ELSE x = l

\* The parents as the documents give them, before a loop is opened.
Raw(r, d) == [x \in Folders |-> Parent(r, d, x)]
\* The tree a person at a machine with registers r, deletions d and last arrival
\* l is shown: the chosen folder of each loop is at the top, all others stay.
Shown(r, d, l) ==
  LET p == Raw(r, d)
  IN [x \in Folders |-> IF Chosen(p, l, x) THEN Top ELSE p[x]]
\* The tree machine n shows.
Tree(n) == Shown(reg[n], dead[n], last[n])

\* The folders machine n still has.
Live(n) == Folders \ dead[n]

\* Write a is newer than write b: the larger stamp wins, then the larger machine.
Newer(a, b) == a.stamp > b.stamp \/ (a.stamp = b.stamp /\ a.by > b.by)

\* At the start all folders are at the top, everywhere.
Init ==
  /\ reg = [n \in Nodes |-> [x \in Folders |-> [parent |-> Top, stamp |-> 0, by |-> 0]]]
  /\ dead = [n \in Nodes |-> {}]
  /\ last = [n \in Nodes |-> 1]
  /\ moves = 0
  /\ placed = TRUE
  /\ still = TRUE
  /\ spared = TRUE

\* What arrived last, kept only for the broken rule that looks at it.
Arrived(n, x) == last' = IF PickById THEN last ELSE [last EXCEPT ![n] = x]

\* A person at machine n moves folder x into `to`.
Move(n, x, to) ==
  LET tree == Tree(n)
      p == Raw(reg[n], dead[n])
      \* A write of a document counts one more than the document it changes.
      Written(y, place) == [parent |-> place, stamp |-> reg[n][y].stamp + 1, by |-> n]
      \* The other folder of x's loop that is shown at the top, if there is one.
      pinned == IF PinShown
                THEN {y \in Folders \ {x} : Chosen(p, last[n], y) /\ x \in Up(p, y)}
                ELSE {}
  IN \* The model stops here, not the product.
     /\ moves < MaxMoves
     /\ moves' = moves + 1
     \* Both the folder and the place it goes to are there.
     /\ x \in Live(n) /\ to \in Live(n) \cup {Top}
     \* It is a move, not a stay.
     /\ tree[x] # to
     \* The place is neither the folder itself nor below it, in the shown tree.
     /\ CheckMove => (to # x /\ x \notin Up(tree, to))
     \* One transaction writes the moved folder and, in a loop, the shown one.
     /\ reg' = [reg EXCEPT ![n] = [y \in Folders |->
                  IF y = x THEN Written(x, to)
                  ELSE IF y \in pinned THEN Written(y, Top)
                  ELSE reg[n][y]]]
     /\ Arrived(n, x)
     \* Compare the tree shown after the move with the one shown before it.
     /\ LET after == Shown(reg'[n], dead[n], last'[n])
        IN /\ placed' = (placed /\ after[x] = to)
           /\ still' = (still /\ \A y \in Live(n) \ {x} : after[y] = tree[y])
     /\ UNCHANGED <<dead, spared>>

\* A person at machine n removes folder x with all that is below it. An empty
\* folder has nothing below it, so this is the plain removal too.
Remove(n, x) ==
  LET tree == Tree(n)
      \* The live folders below x in the tree the person is shown.
      shown == {y \in Live(n) \ {x} : x \in Up(tree, y)}
      \* The live folders below x when every document is believed.
      stored == {y \in Live(n) \ {x} : x \in Up(Raw(reg[n], dead[n]), y)}
      \* What goes besides x.
      below == IF RemoveShown THEN shown ELSE stored
  IN /\ MayDelete
     /\ x \in Live(n)
     /\ dead' = [dead EXCEPT ![n] = @ \cup {x} \cup below]
     /\ spared' = (spared /\ below \subseteq shown)
     \* Every folder that stays is shown where it was.
     /\ LET after == Shown(reg[n], dead'[n], last[n])
        IN still' = (still /\ \A y \in Live(n) \ ({x} \cup below) : after[y] = tree[y])
     /\ UNCHANGED <<reg, last, moves, placed>>

\* Machine m receives the document of folder x from machine n: the newer parent
\* wins, and a deletion stays.
Receive(n, m, x) ==
  /\ n # m
  /\ Newer(reg[n][x], reg[m][x]) \/ (x \in dead[n] /\ x \notin dead[m])
  /\ reg' = IF Newer(reg[n][x], reg[m][x])
            THEN [reg EXCEPT ![m][x] = reg[n][x]] ELSE reg
  /\ dead' = IF x \in dead[n] THEN [dead EXCEPT ![m] = @ \cup {x}] ELSE dead
  /\ Arrived(m, x)
  /\ UNCHANGED <<moves, placed, still, spared>>

\* One step: somebody moves, somebody removes, or one document arrives.
Next ==
  \/ \E n \in Nodes, x \in Folders, to \in Places : Move(n, x, to)
  \/ \E n \in Nodes, x \in Folders : Remove(n, x)
  \/ \E n, m \in Nodes, x \in Folders : Receive(n, m, x)
\* Start as Init says, then take any steps.
Spec == Init /\ [][Next]_vars

\* Every folder that is not deleted is found by walking down from the top: the
\* way up from it ends there and passes no deleted folder.
INV_NothingVanishes ==
  \A n \in Nodes : \A x \in Live(n) :
    Top \in Up(Tree(n), x) /\ Up(Tree(n), x) \cap dead[n] = {}

\* Two machines that hold the same documents show the same tree.
INV_SameDocumentsSameTree ==
  \A n, m \in Nodes :
    (reg[n] = reg[m] /\ dead[n] = dead[m]) => Tree(n) = Tree(m)

\* Right after a move the folder is shown where the person put it.
INV_MovedWhereAsked == placed

\* A move or a removal changes the place of no other folder.
INV_NothingElseMoves == still

\* A removal takes the folder and what is shown below it, and nothing else.
INV_NothingElseGoes == spared
=============================================================================
