---- MODULE ChunkParentDelete ----
\* The story: an article with a `@chunk` text lives on two peers. Its body is
\* cut into small chunk documents, and each chunk document names the article's
\* commit its text was cut from, so a peer that adds the same article itself
\* makes chunk documents under IDs of its own. The chunks travel as documents
\* of their own, in any order.
\*
\* A peer deletes the article. With the fix, the delete writes and ships one
\* block — the article's own delete block — and no block for any chunk. A peer
\* that merges that delete removes every chunk document of that article it
\* holds, the ones it made itself too, in the same transaction that removes the
\* article. A chunk block that arrives after the article's delete is stored as
\* a block but never becomes a chunk document, and the article stays gone. So a
\* peer that got the chunks first and one that got the article's delete first
\* end the same: no article and no chunk documents.
\*
\* The chunk deletes an edit of the text writes are not this model's: an edit's
\* deleted chunks are the ones the new text no longer uses, which
\* ChunkCleanup.tla and ChunkMerge.tla model. Here the article is created and
\* deleted, never edited. Whether a receiver's pending-DAG map holds a block
\* back is not modelled either: with the fix the delete sends no per-chunk
\* delete block for the map to fill with.
\*
\* What must never happen:
\*   - a peer that holds the article's delete holds a chunk document of it
\*     (INV_NoChunkOfDeletedParent);
\*   - a chunk block that arrives after the article's delete becomes a chunk
\*     document, or the article comes back (INV_LateChunkHidden);
\*   - the article's delete writes or ships a delete block for a chunk, so its
\*     blocks grow with the number of chunks (INV_DeleteWritesOneBlock);
\*   - once every sent block has arrived the peers disagree on the article
\*     (INV_SettledAgree).
\*
\* The bugs are kept as switches to show what the fix prevents: shipping a
\* delete block per chunk (ShipParentOnly off), a local delete that removes only
\* the article (LocalRemoves off), a merge of the article's delete that removes
\* no chunk (RemoveAll off), one that removes only the chunk documents the
\* delete's chunk blocks name — the deleter's own, so a peer's own documents
\* stay (RemoveAll off with the chunk blocks shipped), removing them in a
\* follow-up transaction (SameStep off), and making a document of a chunk block
\* that arrives after the article's delete (Hidden off).
\*
\* Code it models:
\*   crates/database/db/src/chunk/sync/remove.rs       purge (the block-free removal of one chunk's state)
\*   crates/database/db/src/chunk/sync/mod.rs         ChunkWrites::delete_all, ChunkWrites::delete_field (a parent delete's chunks go)
\*   crates/database/db/src/chunk/rebuild.rs          remove_all, remove_all_of (the merge of a parent delete removes the parent's chunks)
\*   crates/database/db/src/merge/merge_handler/composite_persist.rs  DbMergeHandler::persist_merged_document, DbMergeHandler::handle_deletion (where the merge removes them)
\*   crates/database/db/src/chunk/peer_create.rs      parent_deleted (a late chunk of a deleted parent stays hidden)
\*   crates/database/db/src/write/doc.rs              DbDocMutator (the local delete calls the hook)
\*   crates/database/db/src/write/autocommit/batch.rs BatchMutator::delete_as (the same on a batch delete)
\* Numbers and finite sets are all this model needs.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Peers,          \* the peers, for example {"p1", "p2"}
  ShipParentOnly, \* TRUE: the article's delete writes and ships only its own block (the fix)
  LocalRemoves,   \* TRUE: a local delete removes the article's chunk documents with it (the fix)
  RemoveAll,      \* TRUE: the merge of the article's delete removes every chunk document of it the peer holds (the fix)
  SameStep,       \* TRUE: the merge removes them in the same step, not in a follow-up one (the fix)
  Hidden          \* TRUE: a chunk block that arrives after the article's delete is never made a document (the fix)

\* There are exactly two peers, so each one has one other to send to.
ASSUME Cardinality(Peers) = 2
\* Every switch is yes-or-no.
ASSUME ShipParentOnly \in BOOLEAN /\ LocalRemoves \in BOOLEAN
\* So are the merge's removal, its timing, and hiding a late chunk.
ASSUME RemoveAll \in BOOLEAN /\ SameStep \in BOOLEAN /\ Hidden \in BOOLEAN

\* The chunk hashes the article's body is cut into.
Chunks == {"a", "b"}

\* A chunk document: the hash of its chunk and the peer whose commit its text
\* was cut from. A peer that adds the article itself makes its own documents,
\* which name it; a peer that merges another's article makes none here, since
\* the chunks arrive as documents.
Docs == Chunks \X Peers

\* The chunk documents peer p makes when it adds the article itself.
OwnDocs(p) == {<<h, p>> : h \in Chunks}

\* The states of the article on a peer: not here, live, or deleted.
States == {"none", "live", "deleted"}

\* A message in flight to one peer: the article's create block, a chunk's
\* create block, or the article's delete block with the chunk delete blocks its
\* writer sent with it. Every message carries every field, so a field is never
\* read off a message of another kind.
Messages ==
  {[to |-> q, kind |-> "parent", from |-> p, doc |-> <<"a", p>>, names |-> {}] : q, p \in Peers}
  \cup {[to |-> q, kind |-> "chunk", from |-> p, doc |-> d, names |-> {}] : q, p \in Peers, d \in Docs}
  \cup {[to |-> q, kind |-> "delete", from |-> p, doc |-> <<"a", p>>, names |-> ns] : q, p \in Peers, ns \in SUBSET Docs}

\* A delete block a peer's delete wrote: the article's own (second field
\* "parent"), or, with the bug, one for a chunk document (second field is
\* the chunk's hash). The second field is always a string so TLC compares
\* delete blocks without a type mismatch.
DeleteBlocks == {<<p, "parent">> : p \in Peers} \cup {<<p, h>> : p \in Peers, h \in Chunks}

VARIABLES
  parent,    \* parent[p]: the article's state on peer p
  docs,      \* docs[p]: the chunk documents of the article materialized on peer p
  blocks,    \* blocks[p]: the chunk blocks stored on peer p (a late one is stored, not made a document)
  wire,      \* the blocks sent and not yet delivered, each to one peer
  shipped,   \* the delete blocks a peer's delete of the article wrote
  late,      \* late[p]: the chunks whose block reached p after its article's delete merged
  toRemove   \* toRemove[p]: the chunk documents a follow-up step still has to remove on p

\* All the variables, for stuttering steps.
vars == <<parent, docs, blocks, wire, shipped, late, toRemove>>

\* The type of every variable.
TypeOK ==
  /\ parent \in [Peers -> States]                     \* the article is not here, live or deleted
  /\ docs \in [Peers -> SUBSET Docs]                  \* chunk documents are documents
  /\ blocks \in [Peers -> SUBSET Chunks]              \* stored blocks are chunk blocks
  /\ wire \subseteq Messages                          \* messages in flight are well formed
  /\ shipped \subseteq DeleteBlocks                   \* delete blocks are only real ones
  /\ late \in [Peers -> SUBSET Chunks]                \* late chunks are chunk hashes
  /\ toRemove \in [Peers -> SUBSET Docs]              \* pending removals are chunk documents

\* At the start the article is nowhere, no chunk exists and nothing is in flight.
Init ==
  /\ parent = [p \in Peers |-> "none"]                \* the article is nowhere yet
  /\ docs = [p \in Peers |-> {}]                      \* no chunk document exists
  /\ blocks = [p \in Peers |-> {}]                    \* no chunk block is stored
  /\ wire = {}                                        \* nothing is in flight
  /\ shipped = {}                                     \* no delete block was written
  /\ late = [p \in Peers |-> {}]                      \* no chunk arrived late
  /\ toRemove = [p \in Peers |-> {}]                  \* nothing waits for a follow-up removal

\* Peer p adds the article and its chunks in one transaction: it makes the
\* article's own chunk documents, stores their blocks, and sends its create
\* blocks to the other peer.
Create(p) ==
  /\ parent[p] = "none"                                          \* p has not the article yet
  /\ parent' = [parent EXCEPT ![p] = "live"]                     \* the article is live on p
  /\ docs' = [docs EXCEPT ![p] = OwnDocs(p)]                     \* with p's own chunk documents
  /\ blocks' = [blocks EXCEPT ![p] = Chunks]                     \* and their blocks stored
  /\ wire' = wire
       \cup {[to |-> q, kind |-> "parent", from |-> p, doc |-> <<"a", p>>, names |-> {}] : q \in Peers \ {p}}  \* the article's block goes
       \cup {[to |-> q, kind |-> "chunk", from |-> p, doc |-> d, names |-> {}] : q \in Peers \ {p}, d \in OwnDocs(p)}  \* and each chunk's
  /\ UNCHANGED <<shipped, late, toRemove>>                       \* nothing was deleted or arrived

\* A peer receives the article's create block. The article becomes live there
\* if it was not there; a peer that made its own copy keeps it. The merge makes
\* no chunk document here: the chunks arrive as their own blocks, and a merge's
\* rebuild of the chunks it lacks is ChunkCleanup.tla's.
DeliverParent(m) ==
  /\ m \in wire                                                  \* the block was sent
  /\ m.kind = "parent"                                           \* it is the article's create block
  /\ parent' = [parent EXCEPT ![m.to] =
       IF parent[m.to] = "none" THEN "live" ELSE parent[m.to]]   \* the article is live there
  /\ wire' = wire \ {m}                                          \* it is no longer in flight
  /\ UNCHANGED <<docs, blocks, shipped, late, toRemove>>         \* no chunk or delete is involved

\* A peer receives a chunk's create block. The block is stored. When the
\* article was already deleted at the receiving peer the chunk is remembered as
\* late, and with the fix no chunk document is made of it: the block stays
\* stored and hidden. Otherwise the block becomes a chunk document.
DeliverChunk(m) ==
  /\ m \in wire                                                  \* the block was sent
  /\ m.kind = "chunk"                                            \* it is a chunk's create block
  /\ blocks' = [blocks EXCEPT ![m.to] = @ \cup {m.doc[1]}]        \* its block is stored
  /\ IF parent[m.to] = "deleted"                                 \* the article is already deleted there:
     THEN /\ late' = [late EXCEPT ![m.to] = @ \cup {m.doc[1]}]    \* the chunk is remembered as late
          /\ docs' = [docs EXCEPT ![m.to] =
               IF Hidden THEN docs[m.to] ELSE @ \cup {m.doc}]     \* and with the fix no document is made
     ELSE /\ late' = late                                        \* otherwise the chunk is not late
          /\ docs' = [docs EXCEPT ![m.to] = @ \cup {m.doc}]       \* and its block is a live document
  /\ wire' = wire \ {m}                                          \* it is no longer in flight
  /\ UNCHANGED <<parent, shipped, toRemove>>                     \* the article and its delete stay

\* Peer p deletes the article in one transaction: the article is deleted, its
\* chunk documents go on p, and the delete writes only the article's own delete
\* block and sends it to the other peer. With the bug, p writes and ships a
\* chunk delete block for every chunk document it holds too.
Delete(p) ==
  /\ parent[p] = "live"                                          \* p holds a live article
  /\ parent' = [parent EXCEPT ![p] = "deleted"]                  \* it is deleted on p
  /\ docs' = [docs EXCEPT ![p] = IF LocalRemoves THEN {} ELSE docs[p]]  \* its chunk documents go with it
  /\ shipped' = shipped
       \cup {<<p, "parent">>}                                    \* the article's own delete block
       \cup (IF ShipParentOnly THEN {} ELSE {<<p, d[1]>> : d \in docs[p]})  \* and, with the bug, one per chunk
  /\ wire' = wire
       \cup {[to |-> q, kind |-> "delete", from |-> p, doc |-> <<"a", p>>,
              names |-> IF ShipParentOnly THEN {} ELSE docs[p]] : q \in Peers \ {p}}  \* sent to the other peer
  /\ UNCHANGED <<blocks, late, toRemove>>                        \* no chunk block is written or arrives

\* A peer receives the article's delete block. The article's history is behind
\* that block, so the article is not absent there first. The article is deleted
\* and, with the fix, every chunk document the peer holds for it goes in the
\* same step, the ones it made itself too. Without the fix only the chunk
\* documents the delete's chunk blocks name go — none at all when the delete
\* ships only its own block. With SameStep off they go in a follow-up step
\* instead. Merging the delete of an article already deleted here is a no-op.
DeliverDelete(m) ==
  /\ m \in wire                                                  \* the block was sent
  /\ m.kind = "delete"                                           \* it is the article's delete block
  /\ parent[m.to] # "none"                                       \* the article's history is there
  /\ parent' = [parent EXCEPT ![m.to] = "deleted"]               \* the article is deleted there
  /\ LET going == IF RemoveAll THEN docs[m.to] ELSE docs[m.to] \cap m.names  \* the documents to remove
     IN IF SameStep
        THEN /\ docs' = [docs EXCEPT ![m.to] = docs[m.to] \ going]  \* they go in the same step
             /\ toRemove' = toRemove                                \* nothing is left pending
        ELSE /\ docs' = docs                                        \* bug: they stay for now
             /\ toRemove' = [toRemove EXCEPT ![m.to] = going]       \* and are removed in a follow-up step
  /\ wire' = wire \ {m}                                          \* it is no longer in flight
  /\ UNCHANGED <<blocks, shipped, late>>                         \* no chunk block or delete is written

\* Without SameStep, peer p removes the chunk documents its merge of the
\* article's delete left for a follow-up transaction.
RemoveLater(p) ==
  /\ toRemove[p] # {}                                            \* p has removals pending
  /\ docs' = [docs EXCEPT ![p] = docs[p] \ toRemove[p]]           \* they go
  /\ toRemove' = [toRemove EXCEPT ![p] = {}]                      \* and nothing is left to remove
  /\ UNCHANGED <<parent, blocks, wire, shipped, late>>            \* nothing else changes

\* Every step the peers or a block in flight can take.
Next ==
  \E p \in Peers :
    \/ Create(p)                                                \* p adds the article itself
    \/ Delete(p)                                                \* p deletes the article
    \/ RemoveLater(p)                                           \* or p runs its follow-up removal
  \/ \E m \in wire :
    \/ DeliverParent(m)                                         \* the article's create block arrives
    \/ DeliverChunk(m)                                          \* a chunk's create block arrives
    \/ DeliverDelete(m)                                         \* or the article's delete block arrives

\* Start from Init and take any steps.
Spec == Init /\ [][Next]_vars

\* A peer that holds the article's delete holds no chunk document of it: the
\* delete removed every one in the same step, the ones the peer made itself
\* too.
INV_NoChunkOfDeletedParent ==
  \A p \in Peers : parent[p] = "deleted" => docs[p] = {}

\* A chunk block that arrives after its article's delete is stored and never
\* becomes a chunk document, and the article stays absent.
INV_LateChunkHidden ==
  \A p \in Peers : \A h \in late[p] :
    /\ h \in blocks[p]                                           \* its block is stored
    /\ parent[p] = "deleted"                                    \* the article stays absent
    /\ {d \in docs[p] : d[1] = h} = {}                           \* and the chunk is no document

\* The article's delete writes and ships only its own delete block: no delete
\* block is written for any chunk, so the delete's blocks do not grow with the
\* number of chunks.
INV_DeleteWritesOneBlock ==
  \A b \in shipped : b[2] = "parent"

\* Once every sent block has arrived, the peers agree on the article: both hold
\* it, both lost it, or neither has it. A peer that got the chunks first and
\* one that got the article's delete first end the same.
INV_SettledAgree ==
  wire = {} => \A p, q \in Peers :
    /\ parent[p] = parent[q]                                    \* they agree on the article
    /\ (parent[p] = "deleted" => docs[p] = {} /\ docs[q] = {})   \* and on its chunk documents being gone
====
