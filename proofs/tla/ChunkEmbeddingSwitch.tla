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
\* A late chunk can arrive as two blocks of ONE batch: first the write's create,
\* which carries the chunk's text, and then the vector write that follows that
\* write's commit, which carries only the vector. A node already on generation
\* 1 must judge each block by the chunk it belongs to, never on its own: the
\* vector-only block is superseded and merges as a no-op, because the
\* generation-1 replacement already carries that chunk's text and vector. The
\* same rule lets the block arrive first: judged by the chunk's earlier
\* revisions, it stores the very same replacement.
\*
\* Because a chunk's DocID comes from (collection, generation, parent, source,
\* text hash) and never from its vector:
\*   - generation-1 replacements never collide with deleted generation-0 DocIDs;
\*   - two nodes that both re-embed "cA" or "cB" into generation 1 derive the
\*     exact same DocID, merge their second first block through the vector LWW
\*     register (greater value wins), and end up with ONE chunk document per
\*     paragraph and the exact same vector on both nodes.
\*
\* A protected source's switch also decides node access: the caller must be
\* the node identity or hold NAC `bypass-dac`, and NAC must be enabled. That
\* decision reads the NAC status and the grant from the switch transaction's
\* own snapshot, and the commit validates those reads, so a status change or
\* a grant or revoke that commits first fails the commit and the switch runs
\* again and decides on what committed. A snapshot without an active NAC
\* answers no `bypass-dac`, so the switch is refused there, as Go's DAC bypass
\* is off whenever NAC is off.
\*
\* What must never happen:
\*   - a node prepares vectors for a protected source without read authority
\*     (INV_AuthorizedPreparation);
\*   - a protected source's switch commits on a NAC status the switch
\*     transaction did not read (INV_SnapshotAuthority);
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
\*   - a node refuses a block of a late generation-0 chunk because that one
\*     block does not restate the chunk's text, and so takes down the batch that
\*     carried its sibling's replacement (INV_LateBlockNotRefused);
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
\*                                                                    (NacManagerApi::decide_bound_in_txn, require_active)
\*   crates/database/db/src/collection/ops/version.rs                DB::set_active_collection_version_as
\*   crates/database/db/src/merge/merge_handler/chunk_identity.rs    DbMergeHandler::genesis_doc_id
\*   crates/database/db/src/merge/merge_handler/composite_persist.rs DbMergeHandler::persist_merged_document
\*   crates/database/db/src/merge/merge_handler/dispatch.rs          DbMergeHandler::merge_with_retries
\*   crates/building-blocks/crdt/src/field/lww.rs                    LwwField::merge

EXTENDS Integers, FiniteSets, TLC \* numbers, finite sets, and TLC function operators

CONSTANTS             \* each constant enables one guard (TRUE) or plants its bug (FALSE)
  Authorized,         \* TRUE when the caller has read authority on the protected source
  CheckAccess,        \* TRUE: authorize before preparing vectors
  ReadInSnapshot,     \* TRUE: the decision reads NAC's status in the switch transaction;
                      \* FALSE: the status gate reads the manager's copy outside it
  ValidateRead,       \* TRUE: the commit validates the status and grant the decision read,
                      \* so a change that commits first aborts the switch
  NeedVectors,        \* TRUE: prepare vectors before switching to generation 1
  RemoveOld,          \* TRUE: delete generation-0 chunks atomically on switch
  IdWithoutVector,    \* TRUE: chunk DocID leaves the vector out
  GenInId,            \* TRUE: chunk DocID includes the embedding generation
  ReplaceLateOnMerge, \* TRUE: a gen-1 node replaces an arriving late gen-0 chunk
  FenceOldOnMerge,    \* TRUE: a gen-1 node never stores an arriving gen-0 chunk as gen-0
  TakeSecondFirst,    \* TRUE: merge guard accepts a later block's vector (a second first block's included) via LWW
  HoldActiveDelete,   \* TRUE: delete guard holds a gen-0 delete while still on gen-0
  DeferFutureGen,     \* TRUE: a gen-0 node defers an arriving gen-1 chunk until it switches
  JudgeLateBlockMerged \* TRUE: a late chunk's later block is judged by the chunk, not on its own

VARIABLES             \* state of both nodes and every replicated message between them
  gen,                \* gen[p]: active embedding generation on node p (0 or 1)
  ready,              \* ready[p]: whether node p has prepared vectors for its switch
  docs,               \* docs[p]: live chunk documents on p, map DocID -> [chunk, gen, vec]
  tombstones,         \* tombstones[p]: deleted DocIDs on p (a deleted DocID can never return)
  wroteLate,          \* whether a gen-0 peer has written the late article "cB"
  creates,            \* set of create messages: [from, chunk, gen, vec, id]
  deletes,            \* set of delete messages: [from, chunk, gen, id]
  handled,            \* handled[p]: messages node p has finished processing
  enabled,            \* whether NAC is enabled in the committed store
  cached,             \* the status the manager's in-memory copy answers (may lag `enabled`)
  granted,            \* whether the caller holds `bypass-dac` in the committed store
  flips,              \* how many storeside NAC changes have committed, to keep the model finite
  read_grant,         \* read_grant[p]: the authority node p's decision established
  decided,            \* decided[p]: the NAC status node p's switch decision read
  leak,               \* TRUE once a protected switch committed on a status or grant its transaction did not read
  refused             \* refused[p]: blocks node p refused to merge (a refused block fails its batch)

vars == <<gen, ready, docs, tombstones, wroteLate, creates, deletes, handled,
          enabled, cached, granted, flips, read_grant, decided, leak, refused>> \* all state variables for stuttering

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

LateCreateOf(q) == \* the late chunk's create block as q's write sends it: it restates the chunk's text
  [kind |-> "create", restates |-> "text", from |-> q, chunk |-> "cB", gen |-> 0, vec |-> Vec(q), id |-> DocId("cB", 0, Vec(q))]

LateVectorOf(q) == \* the vector write that follows that commit: it restates only the chunk's vector
  [kind |-> "create", restates |-> "vector", from |-> q, chunk |-> "cB", gen |-> 0, vec |-> Vec(q), id |-> DocId("cB", 0, Vec(q))]

RepCreate(p, c) == \* the active-generation replacement node p broadcasts for chunk c
  [kind |-> "create", restates |-> "text", from |-> p, chunk |-> c, gen |-> 1, vec |-> Vec(p), id |-> DocId(c, 1, Vec(p))]

Init == \* both nodes start on gen 0 holding the shared article "cA"
  /\ gen = [p \in Peers |-> 0]                                         \* both start at gen 0
  /\ ready = [p \in Peers |-> FALSE]                                   \* neither prepared yet
  /\ docs = [p \in Peers |-> (InitId(p) :> [chunk |-> "cA", gen |-> 0, vec |-> 1])] \* shared gen-0 chunk
  /\ tombstones = [p \in Peers |-> {}]                                 \* nothing deleted yet
  /\ wroteLate = FALSE                                                 \* late article not written yet
  /\ creates = {}                                                      \* no create messages yet
  /\ deletes = {}                                                      \* no delete messages yet
  /\ handled = [p \in Peers |-> {}]                                    \* no messages processed yet
  /\ enabled = TRUE                                                   \* NAC is on
  /\ cached = TRUE                                                    \* the manager read it as on
  /\ granted = Authorized                                             \* the caller's `bypass-dac`
  /\ flips = 0                                                        \* nothing changed store-side yet
  /\ read_grant = [p \in Peers |-> TRUE]                              \* no decision yet
  /\ decided = [p \in Peers |-> TRUE]                                 \* no decision yet: the status it would read
  /\ leak = FALSE                                                     \* nothing committed on an unread status
  /\ refused = [p \in Peers |-> {}]                                    \* no block refused yet

\* The NAC status gate p's decision passes: the transaction's snapshot when the
\* decision is bound to it, else the manager's copy, which can lag the store.
StatusGate == IF ReadInSnapshot THEN enabled ELSE cached

\* The authority p's decision establishes for the protected text: the caller's
\* `bypass-dac` while NAC is on, and anyone's while it is off (DAC is off with
\* it). Read in the transaction, the status decides first: an inactive NAC
\* establishes nothing, so the switch is refused there (Rust's
\* `require_active`); read outside it, the gate passes on the stale copy and
\* the transaction's own grant check answers.
Authority ==
  IF ReadInSnapshot THEN enabled /\ granted         \* the snapshot's status gates, then the grant
  ELSE IF enabled THEN granted ELSE TRUE            \* a stale gate, then the transaction's own check

\* Whether p may prepare: the gate passed and the decision established authority.
Allowed == StatusGate /\ Authority

Prepare(p) == \* node p authorizes and prepares gen-1 vectors outside its transaction
  /\ gen[p] = 0                                      \* only before switching
  /\ ~ready[p] \/ decided[p] # enabled               \* prepare once, or again after a NAC status change
  /\ (~CheckAccess \/ Allowed)                       \* node access gate
  /\ ready' = [ready EXCEPT ![p] = TRUE]             \* vectors are now memoized locally
  /\ read_grant' = [read_grant EXCEPT ![p] = Authority] \* the authority this attempt established
  /\ decided' = [decided EXCEPT ![p] = enabled]      \* the status the transaction's grant check read
  /\ UNCHANGED <<gen, docs, tombstones, wroteLate, creates, deletes, handled, enabled, cached, granted, flips, leak, refused>> \* only readiness changes

WriteLate(p) == \* a peer still on gen 0 writes a new article "cB" after the other switched
  /\ ~wroteLate                                      \* write the late article at most once
  /\ gen[p] = 0                                      \* writer is still on generation 0
  /\ \E other \in Peers \ {p} : gen[other] = 1       \* the other peer already switched
  /\ LET id == DocId("cB", 0, Vec(p))                \* gen-0 DocID of the new chunk
         rec == [chunk |-> "cB", gen |-> 0, vec |-> Vec(p)] \* the gen-0 chunk document
         msg == LateCreateOf(p)                    \* the write's create block, replicated to the peer
     IN /\ id \notin tombstones[p]                   \* never resurrect a tombstone
        /\ docs' = [docs EXCEPT ![p] = (id :> rec) @@ @] \* store gen-0 chunk locally
        /\ creates' = creates \cup {msg}             \* replicate it to peers
        /\ wroteLate' = TRUE                         \* mark late article written
  /\ UNCHANGED <<gen, ready, tombstones, deletes, handled, enabled, cached, granted, flips, read_grant, decided, leak, refused>> \* gen, readiness, tombstones, deletes, handled, NAC and refused stay put

WriteLateVector(q) == \* the late writer's vector write commits right after its chunk's own write
  /\ LateCreateOf(q) \in creates            \* only after the chunk's create committed
  /\ LateVectorOf(q) \notin creates         \* the vector write happens once
  /\ creates' = creates \cup {LateVectorOf(q)} \* its block replicates on its own commit
  /\ UNCHANGED <<gen, ready, docs, tombstones, wroteLate, deletes, handled, enabled, cached, granted, flips, read_grant, decided, leak, refused>> \* only the message set changes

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
  /\ (ValidateRead => decided[p] = enabled /\ granted) \* the commit validates the status and grant read
  /\ LET oldIds == {i \in DOMAIN docs[p] : docs[p][i].gen = 0} \* local gen-0 DocIDs
         liveChunks == {docs[p][i].chunk : i \in oldIds}       \* chunk texts being replaced
         newTombs == IF RemoveOld THEN tombstones[p] \cup oldIds ELSE tombstones[p] \* tombstoned old IDs
         baseDocs == IF RemoveOld THEN RemoveKeys(docs[p], oldIds) ELSE docs[p]     \* docs after old deletes
         newEntries == [id \in {DocId(c, 1, Vec(p)) : c \in liveChunks} \ newTombs |-> \* skip IDs blocked by tombstones
                          [chunk |-> (CHOOSE c \in liveChunks : DocId(c, 1, Vec(p)) = id), \* matching chunk text
                           gen |-> 1,                \* belongs to the new generation 1
                           vec |-> Vec(p)]]          \* vector answered by node p's new model
         delMsgs == {[kind |-> "delete", from |-> p, chunk |-> docs[p][i].chunk, gen |-> 0, id |-> i] : i \in oldIds} \* gen-0 deletes to replicate
         creMsgs == {[kind |-> "create", restates |-> "text", from |-> p, chunk |-> newEntries[id].chunk, gen |-> 1, vec |-> Vec(p), id |-> id] : \* gen-1 creates to replicate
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
        /\ leak' = (leak \/ ~(enabled /\ granted))  \* committed without the snapshot's authority
  /\ UNCHANGED <<ready, wroteLate, handled, enabled, cached, granted, flips, read_grant, decided, refused>> \* readiness, late flag, handled, NAC and refused stay put

ReceiveCreate(p, m) == \* node p receives a replicated chunk create message m from the other peer
  /\ m \in creates                                   \* message was sent
  /\ m.from # p                                      \* delivered to the other node
  /\ m \notin handled[p]                             \* not already completed here
  /\ CASE m.gen = gen[p] ->                          \* same generation as node p's active generation
            /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], m.id, \* merge into local docs via LWW
                          [chunk |-> m.chunk, gen |-> m.gen, vec |-> m.vec])] \* incoming chunk record
            /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark create message processed
            /\ UNCHANGED <<creates, refused>>        \* no new create emitted, nothing refused
       [] m.gen < gen[p] ->                          \* late old-gen chunk arriving on a gen-1 node
            /\ IF ~FenceOldOnMerge THEN              \* bug mode: store old-gen chunk directly in gen-1
                 /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], m.id, \* bypass old-gen fence
                               [chunk |-> m.chunk, gen |-> m.gen, vec |-> m.vec])] \* stale gen-0 record
                 /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark processed without replacing
                 /\ UNCHANGED <<creates, refused>>   \* no replacement emitted, nothing refused
               ELSE IF ReplaceLateOnMerge THEN       \* fix: prepare the gen-1 embedding and write the replacement
                  /\ IF JudgeLateBlockMerged THEN    \* fix: judge the block by the chunk it belongs to
                       LET repId == DocId(m.chunk, 1, Vec(p)) \* deterministic gen-1 DocID of that chunk
                           repRec == [chunk |-> m.chunk, gen |-> 1, vec |-> Vec(p)] \* gen-1 replacement doc
                           repMsg == RepCreate(p, m.chunk) \* replicate the gen-1 replacement
                       IN /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], repId, repRec)] \* store the chunk's replacement
                          /\ creates' = creates \cup {repMsg} \* broadcasting it twice adds nothing (a set)
                          /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* a vector-only block merges as a superseded no-op
                          /\ UNCHANGED <<refused>>       \* the block is never refused
                     ELSE                            \* bug mode: read the block alone, as if it were the whole chunk
                          /\ IF m.restates = "text" THEN \* this block carries everything the replacement needs
                               LET repId == DocId(m.chunk, 1, Vec(p)) \* deterministic gen-1 DocID
                                   repRec == [chunk |-> m.chunk, gen |-> 1, vec |-> Vec(p)] \* gen-1 replacement doc
                                   repMsg == RepCreate(p, m.chunk) \* replicate gen-1 replacement
                               IN /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], repId, repRec)] \* store replacement locally
                                  /\ creates' = creates \cup {repMsg} \* broadcast replacement to peer
                                  /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark late gen-0 create handled
                                  /\ UNCHANGED <<refused>>       \* a text-carrying block is never refused
                             ELSE                        \* a block that restates only the vector lacks the text
                                  /\ refused' = [refused EXCEPT ![p] = @ \cup {m}] \* so it is refused for the missing fields
                                  /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* and never retried
                                  /\ docs' = [docs EXCEPT ![p] = RemoveKeys(@, {DocId(m.chunk, 1, Vec(p))})] \* the refusal fails its batch, so a sibling's stored replacement goes with it
                                  /\ creates' = creates \ {RepCreate(p, m.chunk)} \* and its broadcast is withdrawn
               ELSE                                  \* bug mode: drop late old-gen chunk without replacing
                  /\ UNCHANGED <<docs, creates, refused>> \* nothing written, broadcast or refused
                  /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* late chunk silently dropped
       [] m.gen > gen[p] ->                          \* newer gen-1 chunk arriving while p is still on gen 0
            /\ IF DeferFutureGen THEN                \* fix: defer until p activates generation 1
                 FALSE                               \* stays unhandled until gen[p] = 1
               ELSE                                  \* bug mode: store future-gen chunk into gen-0 state
                 /\ docs' = [docs EXCEPT ![p] = PutDoc(@, tombstones[p], m.id, \* mix gen-1 into gen-0
                               [chunk |-> m.chunk, gen |-> m.gen, vec |-> m.vec])] \* future-gen record
                 /\ handled' = [handled EXCEPT ![p] = @ \cup {m}] \* mark processed early
                 /\ UNCHANGED <<creates, refused>>   \* no new create emitted, nothing refused
  /\ UNCHANGED <<gen, ready, tombstones, wroteLate, deletes, enabled, cached, granted, flips, read_grant, decided, leak>> \* gen, readiness, tombstones, late flag, deletes and NAC stay put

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
  /\ UNCHANGED <<gen, ready, wroteLate, creates, deletes, enabled, cached, granted, flips, read_grant, decided, leak, refused>> \* gen, readiness, late flag, creates, deletes, NAC and refused stay put

\* A NAC change commits in the store while a manager's copy may still lag it:
\* NAC is turned off or back on, and the caller's `bypass-dac` is revoked or
\* granted. Each keeps the model finite by counting its flips.
Disable ==
  /\ enabled /\ flips < 2                            \* from on, at most twice
  /\ enabled' = FALSE                               \* the store's status is off
  /\ flips' = flips + 1                             \* count the change
  /\ UNCHANGED <<gen, ready, docs, tombstones, wroteLate, creates, deletes, handled, cached, granted, read_grant, decided, leak, refused>> \* nothing else moves

Enable ==
  /\ ~enabled /\ flips < 2                          \* from off, at most twice
  /\ enabled' = TRUE                                \* the store's status is on again
  /\ flips' = flips + 1                             \* count the change
  /\ UNCHANGED <<gen, ready, docs, tombstones, wroteLate, creates, deletes, handled, cached, granted, read_grant, decided, leak, refused>> \* nothing else moves

Revoke ==
  /\ granted /\ flips < 2                           \* the caller holds it
  /\ granted' = FALSE                               \* a revoke commits
  /\ flips' = flips + 1                             \* count the change
  /\ UNCHANGED <<gen, ready, docs, tombstones, wroteLate, creates, deletes, handled, cached, enabled, read_grant, decided, leak, refused>> \* nothing else moves

Grant ==
  /\ ~granted /\ flips < 2                          \* the caller lacks it
  /\ granted' = TRUE                                \* a grant commits
  /\ flips' = flips + 1                             \* count the change
  /\ UNCHANGED <<gen, ready, docs, tombstones, wroteLate, creates, deletes, handled, cached, enabled, read_grant, decided, leak, refused>> \* nothing else moves

\* The manager finally reloads, and its copy matches the store.
Reload ==
  /\ cached # enabled                                \* a copy that lags
  /\ cached' = enabled                               \* the reload reads the store
  /\ UNCHANGED <<gen, ready, docs, tombstones, wroteLate, creates, deletes, handled, enabled, granted, flips, read_grant, decided, leak, refused>> \* nothing else moves

Next == \* any enabled action on either peer may step next
  \/ \E p \in Peers : Prepare(p)                     \* authorize and prepare vectors
  \/ \E p \in Peers : WriteLate(p)                   \* late switcher writes new gen-0 article
  \/ \E q \in Peers : WriteLateVector(q)             \* its chunk's vector write follows that commit
  \/ \E p \in Peers : Switch(p)                      \* atomically switch to generation 1
  \/ \E p \in Peers, m \in creates : ReceiveCreate(p, m) \* deliver a replicated chunk create
  \/ \E p \in Peers, m \in deletes : ReceiveDelete(p, m) \* deliver a replicated chunk delete
  \/ Disable \/ Enable \/ Revoke \/ Grant              \* a NAC change commits in the store
  \/ Reload                                           \* the manager's copy catches up

Spec == Init /\ [][Next]_vars \* full temporal specification starting from Init

Settled == \* both nodes switched to gen 1 and finished processing every message from each other
  /\ \A p \in Peers : gen[p] = 1                     \* every node is on generation 1
  /\ \A p \in Peers : \A m \in creates : m.from # p => m \in handled[p] \* every create delivered
  /\ \A p \in Peers : \A m \in deletes : m.from # p => m \in handled[p] \* every delete delivered

ExpectedChunks == IF wroteLate THEN {"cA", "cB"} ELSE {"cA"} \* chunks that must exist once settled

INV_AuthorizedPreparation == \* only callers authorized to read the source ever prepare vectors
  \A p \in Peers : ready[p] => read_grant[p] \* readiness implies the decision's authority

INV_SnapshotAuthority == \* a protected switch commits only on the status and grant its transaction read
  ~leak \* no switch committed with NAC off or the caller unauthorized in that snapshot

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

INV_LateBlockNotRefused == \* no node ever refuses a block of a late gen-0 chunk
  \A p \in Peers : refused[p] = {} \* a refusal would fail the whole batch, sibling's stored replacement included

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
  /\ enabled \in BOOLEAN \* the store's NAC status is a flag
  /\ cached \in BOOLEAN \* so is the manager's copy
  /\ granted \in BOOLEAN \* so is the caller's `bypass-dac`
  /\ flips \in 0..2 \* the store-side NAC changes are bounded
  /\ read_grant \in [Peers -> BOOLEAN] \* each decision's authority is a flag
  /\ decided \in [Peers -> BOOLEAN] \* each decision's status is a flag
  /\ leak \in BOOLEAN \* the unread-status flag
  /\ \A p \in Peers : refused[p] \subseteq creates \* every refused block was a real create message

====
