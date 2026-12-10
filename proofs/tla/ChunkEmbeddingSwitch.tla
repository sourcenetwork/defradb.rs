---- MODULE ChunkEmbeddingSwitch ----
\* The story, in plain words. Two nodes ("p1" and "p2") start on generation 0
\* holding a shared article with chunk "cA". An operator switches the chunk
\* collection to generation 1 (a new embedding model and vector dimensions).
\* Either node may switch first, and the two nodes' models may answer slightly
\* different vectors for the same text (1 on p1, 2 on p2).
\*
\* Before switching, a peer still on generation 0 ("late switcher") may write a
\* new article with chunk "cB" at generation 0 and replicate it to the peer
\* already on generation 1. The generation-1 peer cannot store a generation-0
\* chunk directly, so it prepares the generation-1 embedding outside its
\* transaction and writes the generation-1 replacement where the late chunk
\* arrived. Later the slow peer activates generation 1 and switches its own
\* local chunks ("cA" and "cB") too.
\*
\* Because a chunk's DocID comes from (collection, generation, parent, source,
\* text hash) and never from its vector:
\*   - generation-1 replacements never collide with deleted generation-0 DocIDs;
\*   - two nodes that both re-embed "cA" or "cB" into generation 1 derive the
\*     exact same DocID, merge their second first block through the vector LWW
\*     register (greater value wins), and end up with ONE chunk document per
\*     paragraph and the exact same vector on both nodes.
\*
\* What must never happen:
\*   - a node prepares vectors for a protected source without read authority
\*     (INV_AuthorizedPreparation);
\*   - a node activates generation 1 before its vectors are prepared
\*     (INV_Prepared);
\*   - a node holds live chunks from a generation other than its active one
\*     (INV_SingleGeneration);
\*   - a node still on generation 0 loses its live chunk to a switched peer's
\*     generation-0 delete before switching (INV_ActiveChunksPresent);
\*   - a node holds two live documents for the same chunk text
\*     (INV_OneChunkPerText);
\*   - a generation-1 node handles a late generation-0 chunk without writing its
\*     generation-1 replacement immediately (INV_LateChunkReplacedOnArrival);
\*   - once both nodes have switched to generation 1 and delivered every
\*     message, they disagree on their chunks, DocIDs or vectors, or miss "cA"
\*     or any late-written "cB" (INV_SettledConvergence).
\*
\* The Rust this models:
\*   crates/database/db/src/chunk/id.rs                              chunk_doc_id, of_document
\*   crates/database/db/src/chunk/guard.rs                           check_chunk_merge
\*   crates/database/db/src/chunk/peer_delete.rs                     delete_verdict
\*   crates/database/db/src/chunk/replace_late.rs                    replace_late_old_gen_chunk
\*   crates/database/db/src/definition/patch/embedding_switch.rs     DB::switch_chunk_embeddings, DB::authorize_embedding_switch
\*   crates/database/db/src/collection/ops/version.rs                DB::set_active_collection_version_as
\*   crates/database/db/src/merge/merge_handler/chunk_identity.rs    DbMergeHandler::genesis_doc_id
\*   crates/database/db/src/merge/merge_handler/composite_persist.rs DbMergeHandler::persist_merged_document
\*   crates/database/db/src/merge/merge_handler/dispatch.rs          DbMergeHandler::merge_with_retries
\*   crates/building-blocks/crdt/src/field/lww.rs                    LwwField::merge

EXTENDS Integers, FiniteSets, TLC \* numbers, finite sets, and TLC function operators

CONSTANTS             \* each constant enables one guard (TRUE) or plants its bug (FALSE)
  Authorized,         \* TRUE when the caller has read authority on the protected source
  CheckAccess,        \* TRUE: authorize before preparing vectors
  NeedVectors,        \* TRUE: prepare vectors before switching to generation 1
  RemoveOld,          \* TRUE: delete generation-0 chunks atomically on switch
  IdWithoutVector,    \* TRUE: chunk DocID leaves the vector out
  GenInId,            \* TRUE: chunk DocID includes the embedding generation
  ReplaceLateOnMerge, \* TRUE: a gen-1 node replaces an arriving late gen-0 chunk
  FenceOldOnMerge,    \* TRUE: a gen-1 node never stores an arriving gen-0 chunk as gen-0
  TakeSecondFirst,    \* TRUE: merge guard accepts a second first block's vector via LWW
  HoldActiveDelete,   \* TRUE: delete guard holds a gen-0 delete while still on gen-0
  DeferFutureGen      \* TRUE: a gen-0 node defers an arriving gen-1 chunk until it switches

VARIABLES             \* state of both nodes and every replicated message between them
  gen,                \* gen[p]: active embedding generation on node p (0 or 1)
  ready,              \* ready[p]: whether node p has prepared vectors for its switch
  docs,               \* docs[p]: live chunk documents on p, map DocID -> [chunk, gen, vec]
  tombstones,         \* tombstones[p]: deleted DocIDs on p (a deleted DocID can never return)
  wroteLate,          \* whether a gen-0 peer has written the late article "cB"
  creates,            \* set of create messages: [from, chunk, gen, vec, id]
  deletes,            \* set of delete messages: [from, chunk, gen, id]
  handled             \* handled[p]: messages node p has finished processing

vars == <<gen, ready, docs, tombstones, wroteLate, creates, deletes, handled>> \* all state variables for stuttering

Peers == {"p1", "p2"} \* the two nodes in the cluster

Chunks == {"cA", "cB"} \* "cA" starts on both nodes; "cB" may be written late at gen 0

Vec(p) == IF p = "p1" THEN 1 ELSE 2 \* each node's model answers a different vector (1 vs 2)

AllVectors == {1, 2} \* every vector any model in this spec can answer

AllGens == {0, 1} \* both embedding generations: old (0) and new (1)

Max(a, b) == IF a >= b THEN a ELSE b \* deterministic LWW tie-break: greater value wins

DocId(c, g, v) == \* DocID derived for chunk c in generation g with vector v
  <<c, IF GenInId THEN g ELSE 0, IF IdWithoutVector THEN 0 ELSE v>> \* keep gen, omit vector in GREEN

AllIds == \* every DocID that can ever be constructed in this model
  {DocId(c, g, v) : c \in Chunks, g \in AllGens, v \in AllVectors} \* all combinations of chunk, gen, vector

DocRecord == [chunk : Chunks, gen : AllGens, vec : AllVectors] \* shape of each live chunk document

InitId(p) == DocId("cA", 0, Vec(p)) \* initial generation-0 DocID of "cA" on node p

Init == \* both nodes start on gen 0 holding the shared article "cA"
  /\ gen = [p \in Peers |-> 0]                                         \* both start at gen 0
  /\ ready = [p \in Peers |-> FALSE]                                   \* neither prepared yet
  /\ docs = [p \in Peers |-> (InitId(p) :> [chunk |-> "cA", gen |-> 0, vec |-> 1])] \* shared gen-0 chunk
  /\ tombstones = [p \in Peers |-> {}]                                 \* nothing deleted yet
  /\ wroteLate = FALSE                                                 \* late article not written yet
  /\ creates = {}                                                      \* no create messages yet
  /\ deletes = {}                                                      \* no delete messages yet
  /\ handled = [p \in Peers |-> {}]                                    \* no messages processed yet

Prepare(p) == \* node p authorizes and prepares gen-1 vectors outside its transaction
  /\ gen[p] = 0                                      \* only before switching
  /\ ~ready[p]                                       \* prepare once
  /\ (~CheckAccess \/ Authorized)                    \* bulk-read authority gate
  /\ ready' = [ready EXCEPT ![p] = TRUE]             \* vectors are now memoized locally
  /\ UNCHANGED <<gen, docs, tombstones, wroteLate, creates, deletes, handled>> \* only readiness changes

WriteLate(p) == \* a peer still on gen 0 writes a new article "cB" after the other switched
  /\ ~wroteLate                                      \* write the late article at most once
  /\ gen[p] = 0                                      \* writer is still on generation 0
  /\ \E other \in Peers \ {p} : gen[other] = 1       \* the other peer already switched
  /\ LET id == DocId("cB", 0, Vec(p))                \* gen-0 DocID of the new chunk
         rec == [chunk |-> "cB", gen |-> 0, vec |-> Vec(p)] \* the gen-0 chunk document
         msg == [kind |-> "create", from |-> p, chunk |-> "cB", gen |-> 0, vec |-> Vec(p), id |-> id] \* replicated create
     IN /\ id \notin tombstones[p]                   \* never resurrect a tombstone
        /\ docs' = [docs EXCEPT ![p] = (id :> rec) @@ @] \* store gen-0 chunk locally
        /\ creates' = creates \cup {msg}             \* replicate it to peers
        /\ wroteLate' = TRUE                         \* mark late article written
  /\ UNCHANGED <<gen, ready, tombstones, deletes, handled>> \* gen, readiness, tombstones, deletes, handled stay put

RemoveKeys(f, ks) == [k \in (DOMAIN f \ ks) |-> f[k]] \* helper: drop a set of keys from map f

PutDoc(m, tombs, id, rec) == \* helper: merge entry (id -> rec) into map m if not tombstoned
  IF id \in tombs THEN m \* tombstoned DocIDs can never be resurrected
  ELSE IF id \notin DOMAIN m THEN (id :> rec) @@ m \* brand-new DocID is inserted directly
  ELSE IF TakeSecondFirst THEN \* concurrent first block for the same DocID merges via LWW
    [m EXCEPT ![id] = [chunk |-> @.chunk, gen |-> @.gen, vec |-> Max(@.vec, rec.vec)]] \* greater vector wins
  ELSE m \* bug mode: refuse the second first block and keep only the local vector

Switch(p) == \* node p atomically switches from gen 0 to gen 1 in one transaction
  /\ gen[p] = 0                                      \* switch once from gen 0 to gen 1
  /\ (~NeedVectors \/ ready[p])                      \* vectors must be prepared first
  /\ LET oldIds == {i \in DOMAIN docs[p] : docs[p][i].gen = 0} \* local gen-0 DocIDs
         liveChunks == {docs[p][i].chunk : i \in oldIds}       \* chunk texts being replaced
         newTombs == IF RemoveOld THEN tombstones[p] \cup oldIds ELSE tombstones[p] \* tombstoned old IDs
         baseDocs == IF RemoveOld THEN RemoveKeys(docs[p], oldIds) ELSE docs[p]     \* docs after old deletes
         newEntries == [id \in {DocId(c, 1, Vec(p)) : c \in liveChunks} \ newTombs |-> \* skip IDs blocked by tombstones
                          [chunk |-> (CHOOSE c \in liveChunks : DocId(c, 1, Vec(p)) = id), \* matching chunk text
                           gen |-> 1,                \* belongs to the new generation 1
                           vec |-> Vec(p)]]          \* vector answered by node p's new model
         delMsgs == {[kind |-> "delete", from |-> p, chunk |-> docs[p][i].chunk, gen |-> 0, id |-> i] : i \in oldIds} \* gen-0 deletes to replicate
         creMsgs == {[kind |-> "create", from |-> p, chunk |-> newEntries[id].chunk, gen |-> 1, vec |-> Vec(p), id |-> id] : \* gen-1 creates to replicate
                       id \in DOMAIN newEntries}     \* one replicated create per new gen-1 chunk
     IN /\ gen' = [gen EXCEPT ![p] = 1]              \* activate generation 1
        /\ tombstones' = [tombstones EXCEPT ![p] = newTombs] \* record deleted gen-0 DocIDs
        /\ docs' = [docs EXCEPT ![p] =               \* replace gen-0 chunks with gen-1 chunks atomically
              [id \in (DOMAIN baseDocs \cup DOMAIN newEntries) |-> \* union of surviving and replacement docs
                IF id \in DOMAIN baseDocs /\ id \in DOMAIN newEntries THEN \* same DocID already present
                  IF TakeSecondFirst                 \* LWW merge when second first blocks are accepted
                  THEN [chunk |-> baseDocs[id].chunk, gen |-> baseDocs[id].gen, vec |-> Max(baseDocs[id].vec, newEntries[id].vec)] \* greater vector wins
                  ELSE baseDocs[id]                  \* bug mode: ignore the second vector
                ELSE IF id \in DOMAIN newEntries THEN newEntries[id] \* brand-new replacement entry
                ELSE baseDocs[id]]]                  \* unchanged surviving entry
        /\ deletes' = deletes \cup (IF RemoveOld THEN delMsgs ELSE {}) \* broadcast gen-0 deletes
        /\ creates' = creates \cup creMsgs           \* broadcast gen-1 replacements
  /\ UNCHANGED <<ready, wroteLate, handled>>         \* readiness, late flag, and handled set stay put

ReceiveCreate(p, m) == \* node p receives a replicated chunk create message m from the other peer
  /\ m \in creates                                   \* message was sent
  /\ m.from # p                                      \* delivered to the other node
  /\ m \notin handled[p]                             \* not already completed here
  /\ CASE m.gen = gen[p] ->                          \* same generation as node p's active generation
            /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], m.id, \* merge into local docs via LWW
                          [chunk |-> m.chunk, gen |-> m.gen, vec |-> m.vec])] \* incoming chunk record
            /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark create message processed
            /\ UNCHANGED <<creates>>                 \* no new create messages emitted
       [] m.gen < gen[p] ->                          \* late old-gen chunk arriving on a gen-1 node
            /\ IF ~FenceOldOnMerge THEN              \* bug mode: store old-gen chunk directly in gen-1
                 /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], m.id, \* bypass old-gen fence
                               [chunk |-> m.chunk, gen |-> m.gen, vec |-> m.vec])] \* stale gen-0 record
                 /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark processed without replacing
                 /\ UNCHANGED <<creates>>            \* no replacement emitted
               ELSE IF ReplaceLateOnMerge THEN       \* fix: prepare gen-1 embedding and write replacement
                 LET repId == DocId(m.chunk, 1, Vec(p)) \* deterministic gen-1 DocID
                     repRec == [chunk |-> m.chunk, gen |-> 1, vec |-> Vec(p)] \* gen-1 replacement doc
                     repMsg == [kind |-> "create", from |-> p, chunk |-> m.chunk, gen |-> 1, vec |-> Vec(p), id |-> repId] \* replicate gen-1 replacement
                 IN /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], repId, repRec)] \* store replacement locally
                    /\ creates' = creates \cup {repMsg} \* broadcast replacement to peer
                    /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark late gen-0 create handled
               ELSE                                  \* bug mode: drop late old-gen chunk without replacing
                 /\ UNCHANGED <<docs, creates>>      \* nothing written or broadcast
                 /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* late chunk silently dropped
       [] m.gen > gen[p] ->                          \* newer gen-1 chunk arriving while p is still on gen 0
            /\ IF DeferFutureGen THEN                \* fix: defer until p activates generation 1
                 FALSE                               \* stays unhandled until gen[p] = 1
               ELSE                                  \* bug mode: store future-gen chunk into gen-0 state
                 /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], m.id, \* mix gen-1 into gen-0
                               [chunk |-> m.chunk, gen |-> m.gen, vec |-> m.vec])] \* future-gen record
                 /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark processed early
                 /\ UNCHANGED <<creates>>            \* no new create emitted
  /\ UNCHANGED <<gen, ready, tombstones, wroteLate, deletes>> \* gen, readiness, tombstones, late flag, deletes stay put

ReceiveDelete(p, m) == \* node p receives a replicated chunk delete message m from the other peer
  /\ m \in deletes                                   \* delete message was sent
  /\ m.from # p                                      \* delivered to the other node
  /\ m \notin handled[p]                             \* not already completed here
  /\ IF m.gen = gen[p] /\ HoldActiveDelete THEN      \* while p is still on gen 0 and parent uses chunk, hold
       FALSE                                         \* wait until p switches to generation 1
     ELSE                                            \* either p is on gen 1 (superseded) or delete guard is off
       /\ docs' = [docs EXCEPT ![p] = RemoveKeys(@, {m.id})] \* remove DocID if present
       /\ tombstones' = [tombstones EXCEPT ![p] =    \* record tombstone if DocID was live
            IF m.id \in DOMAIN docs[p] THEN @ \cup {m.id} ELSE @] \* leave tombstones unchanged if already gone
       /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark delete message handled
  /\ UNCHANGED <<gen, ready, wroteLate, creates, deletes>> \* gen, readiness, late flag, creates, deletes stay put

Next == \* any enabled action on either peer may step next
  \/ \E p \in Peers : Prepare(p)                     \* authorize and prepare vectors
  \/ \E p \in Peers : WriteLate(p)                   \* late switcher writes new gen-0 article
  \/ \E p \in Peers : Switch(p)                      \* atomically switch to generation 1
  \/ \E p \in Peers, m \in creates : ReceiveCreate(p, m) \* deliver a replicated chunk create
  \/ \E p \in Peers, m \in deletes : ReceiveDelete(p, m) \* deliver a replicated chunk delete

Spec == Init /\ [][Next]_vars \* full temporal specification starting from Init

Settled == \* both nodes switched to gen 1 and finished processing every message from each other
  /\ \A p \in Peers : gen[p] = 1                     \* every node is on generation 1
  /\ \A p \in Peers : \A m \in creates : m.from # p => m \in handled[p] \* every create delivered
  /\ \A p \in Peers : \A m \in deletes : m.from # p => m \in handled[p] \* every delete delivered

ExpectedChunks == IF wroteLate THEN {"cA", "cB"} ELSE {"cA"} \* chunks that must exist once settled

INV_AuthorizedPreparation == \* only callers authorized to read the source ever prepare vectors
  \A p \in Peers : ready[p] => Authorized \* readiness implies caller authorization

INV_Prepared == \* every node that activates generation 1 prepared its vectors first
  \A p \in Peers : gen[p] = 1 => ready[p] \* gen 1 implies prepared

INV_SingleGeneration == \* every live chunk on a node belongs to that node's active generation
  \A p \in Peers : \A id \in DOMAIN docs[p] : docs[p][id].gen = gen[p] \* no mixed generations

INV_ActiveChunksPresent == \* a node still on gen 0 never loses its shared chunk "cA" before switching
  \A p \in Peers : gen[p] = 0 => \E id \in DOMAIN docs[p] : docs[p][id].chunk = "cA" \* "cA" stays live on gen 0

INV_OneChunkPerText == \* a node holds at most one live chunk document per chunk text (no duplicates)
  \A p \in Peers : \A c \in Chunks : \* check every node and every chunk text
    Cardinality({id \in DOMAIN docs[p] : docs[p][id].chunk = c}) <= 1 \* at most one live DocID per text

INV_LateChunkReplacedOnArrival == \* a gen-1 node handling a late gen-0 chunk holds its gen-1 replacement immediately
  \A p \in Peers : \* check every node
    gen[p] = 1 => \* once the node is on generation 1
      \A m \in handled[p] : \* for every message it finished processing
        (m.kind = "create" /\ m.gen = 0) => \* if it was a late gen-0 chunk create
          \E id \in DOMAIN docs[p] : docs[p][id].chunk = m.chunk /\ docs[p][id].gen = 1 \* a gen-1 replacement is live now

INV_SettledConvergence == \* once settled, both nodes agree on all DocIDs, vectors, and expected chunks
  Settled => \* after both switch and process all messages
    /\ docs["p1"] = docs["p2"] \* identical live chunk maps (DocIDs and vectors)
    /\ {docs["p1"][id].chunk : id \in DOMAIN docs["p1"]} = ExpectedChunks \* every expected chunk is present

TypeOK == \* every state variable stays inside its declared domain
  /\ gen \in [Peers -> AllGens] \* each peer's generation is 0 or 1
  /\ ready \in [Peers -> BOOLEAN] \* each peer's readiness is boolean
  /\ \A p \in Peers : DOMAIN docs[p] \subseteq AllIds \* every live key is a valid DocID
  /\ \A p \in Peers : \A id \in DOMAIN docs[p] : docs[p][id] \in DocRecord \* every live value is a valid record
  /\ \A p \in Peers : tombstones[p] \subseteq AllIds \* every tombstone is a valid DocID
  /\ wroteLate \in BOOLEAN \* late-write flag is boolean

====
