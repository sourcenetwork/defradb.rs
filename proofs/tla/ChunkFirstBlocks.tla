---- MODULE ChunkFirstBlocks ----
\* The story: two nodes hold the same article and both write the same commit
\* of its text on their own, so both cut the same chunk from it. Each node
\* asks its own model for the chunk's vector, and the two models may answer
\* different numbers. Each node writes the chunk, and its vector in a block of
\* its own: the update its drain writes after the commit, or the chunk's first
\* block when a backup brought the vector along. Either way it is the first
\* block of the chunk that carries that node's vector, which is what "first
\* block" means below. Later the nodes swap their first blocks, in any order,
\* and a block can arrive more than once.
\*
\* A chunk's DocID is made from what both nodes agree on: the article, the
\* commit and the text. The vector is no part of it. So both first blocks
\* name the same document, and a node that receives the other's first block
\* merges it into the chunk it already holds. The two vectors meet in the
\* vector's register, which keeps the one with the greater bytes, the same
\* way on every node.
\*
\* A node merges a long history in turns: it stops after each block and goes
\* on later. A first block that merges in such a turn must name the same
\* document as one that merges at once, worked out from the same fields.
\*
\* What must never happen:
\*   - a node holds two documents for the one chunk (INV_OneDocPerChunk);
\*   - a document gets another DocID than the one its fields give
\*     (INV_NamedByFields);
\*   - once both nodes hold both first blocks, they show different vectors
\*     for the chunk (INV_SettledPeersAgree).
\*
\* The guards, and the RED configuration that breaks each one:
\*   - IdWithoutVector: the DocID leaves the vector out. Without it each
\*     vector names a document of its own (MC_ChunkFirstBlocks_Red_IdWithVector).
\*   - TakeSecondFirst: the merge guard lets another node's first block of a
\*     stored chunk carry another vector. Without it each node refuses the other's
\*     block and keeps its own vector (MC_ChunkFirstBlocks_Red_RefuseSecondFirst).
\*     The guard has no first-block parameter: it permits any later block to
\*     change a vector, so it permits a second first block's too, and the FALSE
\*     mode models the older guard that refused every change to a stored chunk.
\*   - Register: the vector's register keeps the greater value. Without it the
\*     block that arrived last wins, so each node ends on the other's vector
\*     (MC_ChunkFirstBlocks_Red_LastWins).
\*   - TurnsByFields: a first block that merges in turns names its document
\*     from its fields too. Without it that block's own hash names the
\*     document (MC_ChunkFirstBlocks_Red_TurnsByBlock).
\*
\* The Rust this models:
\*   crates/database/db/src/chunk/id.rs        chunk_doc_id (the DocID leaves the vector out)
\*   crates/database/db/src/chunk/sync/write.rs ChunkWrites::create (the writer names its chunk)
\*   crates/database/db/src/merge/merge_handler/chunk_identity.rs  DbMergeHandler::genesis_doc_id
\*                                              (the receiver names it the same way)
\*   crates/database/db/src/merge/merge_handler/history_walk.rs  DbMergeHandler::history_page
\*                                              (a first block that merges in turns, named the same way)
\*   crates/database/db/src/chunk/guard.rs     check_chunk_merge (a block may carry another vector)
\*   crates/building-blocks/crdt/src/field/lww.rs  LwwField::merge (the greater bytes win a tie)
\* Numbers, finite sets and TLC's function operators are all this model needs.
EXTENDS Integers, FiniteSets, TLC

CONSTANTS
  IdWithoutVector,  \* TRUE: the DocID leaves the vector out (the fix)
  TakeSecondFirst,  \* TRUE: a second first block of a stored chunk may carry another vector (the fix)
  Register,         \* TRUE: the vector's register keeps the greater value (the fix)
  TurnsByFields     \* TRUE: a first block that merges in turns is named by its fields too (the fix)

VARIABLES
  made,     \* made[p]: the vector of the first block p wrote, 0 before p writes, -1 if p wrote none
  docs,     \* docs[p]: p's chunk documents, a function from DocID to the vector it shows
  got       \* got[p]: the first blocks p has merged or refused, as the vectors they carry

vars == <<made, docs, got>>

\* The two nodes.
Peers == {"p1", "p2"}

\* The vector each node's model gives the chunk: the models disagree.
Vec(p) == IF p = "p1" THEN 1 ELSE 2

\* Every vector a model gives.
AllVectors == {Vec(p) : p \in Peers}

\* The chunk both nodes cut. Its article, commit and text are the same everywhere.
Chunk == "c"

\* The DocID a first block names: the chunk alone, or with the vector too (the bug).
Id(v) == IF IdWithoutVector THEN <<Chunk, 0>> ELSE <<Chunk, v>>

\* The DocID a block that merges in turns names: the same one, or the one its
\* own hash gives, which depends on the vector the block carries (the bug).
IdInTurns(v) == IF TurnsByFields THEN Id(v) ELSE <<Chunk, v>>

\* Every DocID there can be.
AllIds == {<<Chunk, 0>>} \cup {<<Chunk, v>> : v \in AllVectors}

\* The greater of two numbers.
Max(a, b) == IF a >= b THEN a ELSE b

\* The vector a document shows after a block with vector v merges into it,
\* when it showed old: the register keeps the greater, or the bug keeps the last.
Kept(old, v) == IF Register THEN Max(old, v) ELSE v

\* At the start nothing is written, stored or received.
Init ==
  /\ made = [p \in Peers |-> 0]                  \* no node has written yet
  /\ docs = [p \in Peers |-> [i \in {} |-> 0]]   \* no node holds a document
  /\ got = [p \in Peers |-> {}]                  \* no node has received a block

\* Node p writes the commit. A node that already holds the chunk, because the
\* other node's block came first, keeps it and writes no block. Otherwise it
\* writes the chunk's first block with its own model's vector, and stores the
\* document that block names.
Write(p) ==
  /\ made[p] = 0                                         \* p has not written yet
  /\ IF DOMAIN docs[p] = {}
     THEN /\ made' = [made EXCEPT ![p] = Vec(p)]         \* p's block carries p's vector
          /\ docs' = [docs EXCEPT ![p] = (Id(Vec(p)) :> Vec(p)) @@ @]   \* p stores the chunk
     ELSE /\ made' = [made EXCEPT ![p] = -1]             \* p keeps the chunk it holds
          /\ UNCHANGED docs                              \* and writes nothing
  /\ UNCHANGED got                                       \* nothing is received

\* Node q receives the first block node p wrote. A block for a DocID q does not
\* hold makes a new document. One for a DocID q holds is a second first block:
\* with the fix it merges into the register, without it the guard refuses it.
\* `turns` says whether q merges the block in turns or at once.
Receive(p, q, turns) ==
  /\ p # q                                          \* a block goes to the other node
  /\ made[p] > 0                                    \* p wrote a block
  /\ LET v == made[p]                               \* the vector p's block carries
         i == IF turns THEN IdInTurns(v) ELSE Id(v) \* the DocID q works out from the block
     IN /\ docs' = [docs EXCEPT ![q] =
              IF i \notin DOMAIN @ THEN (i :> v) @@ @                  \* a new document
              ELSE IF TakeSecondFirst THEN [@ EXCEPT ![i] = Kept(@, v)] \* merged into the register
              ELSE @]                                                   \* refused
        /\ got' = [got EXCEPT ![q] = @ \cup {v}]   \* q has seen the block
  /\ UNCHANGED made                                 \* nobody writes

Next ==
  \/ \E p \in Peers : Write(p)                     \* a node writes the commit
  \/ \E p, q \in Peers, turns \in BOOLEAN : Receive(p, q, turns)   \* a node receives the other's block

Spec == Init /\ [][Next]_vars

\* Every node has written, and has received every block the other node wrote.
Settled ==
  \A p \in Peers :
    /\ made[p] # 0                                             \* p has written
    /\ \A q \in Peers \ {p} : made[q] > 0 => made[q] \in got[p] \* and got q's block

\* A node holds at most one document for the chunk.
INV_OneDocPerChunk == \A p \in Peers : Cardinality(DOMAIN docs[p]) <= 1

\* Every document has the DocID some first block's fields give.
INV_NamedByFields == \A p \in Peers : DOMAIN docs[p] \subseteq {Id(v) : v \in AllVectors}

\* Once both nodes hold both first blocks, they show the same documents with
\* the same vectors.
INV_SettledPeersAgree == Settled => \A p, q \in Peers : docs[p] = docs[q]

\* The variables only take the values the story allows.
TypeOK ==
  /\ made \in [Peers -> {0, -1} \cup AllVectors]           \* a node's vector, or not or never written
  /\ \A p \in Peers : DOMAIN docs[p] \subseteq AllIds      \* documents are named by DocIDs
  /\ \A p \in Peers : \A i \in DOMAIN docs[p] : docs[p][i] \in AllVectors   \* and show a model's vector
  /\ got \in [Peers -> SUBSET AllVectors]                  \* received blocks carry vectors

====
