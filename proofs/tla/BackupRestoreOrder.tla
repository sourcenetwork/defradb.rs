---- MODULE BackupRestoreOrder ----
\* The story: a node restores a CAR block backup. The exporter wrote the
\* document's IPLD blocks into one stream in a fixed order, and the restore
\* replays that stream through the merge handler: it takes each block, puts it
\* in place (stored in the blockstore, or, for a key, installed where the node's
\* decryption reads it), and merges it.
\*
\* Who acts: one restorer, which reads the stream in the order the exporter
\* wrote it and takes the next block only when it is done with the last.
\*
\* What happens: a block's turn comes, and the merge handler merges it when
\* everything it needs is in place, or cannot:
\*   - a block whose collection definition is not merged yet cannot resolve its
\*     collection (MissingMetadata, which is retryable);
\*   - a collection definition whose predecessor version is not merged yet
\*     cannot resolve the version it patches ("collection predecessor
\*     definition is not yet available", which is retryable too);
\*   - a composite whose linked field block is not stored cannot read the block
\*     it links ("Linked block ... not found in blockstore", retryable);
\*   - a composite whose linked field block is encrypted needs the key that
\*     decrypts it: see the next paragraph, because what a missing key costs
\*     depends on how the node looks for it;
\*   - a signed block whose signature block is not stored cannot verify its
\*     signature: SignatureVerificationFailed is a terminal disposition, so the
\*     block is rejected for good, never retried, and never merges;
\*   - a chunk's delete waits while its parent's delete has not merged.
\* Save for the key, the restore stops on such a block, takes nothing after it,
\* and never reaches the rest of the stream.
\*
\* A missing key is different, and it is where a field's data goes missing.
\* This node has no KMS, so a composite that decrypts a linked field block
\* reads the key the legacy way: decrypt_block_data_from looks the encryption
\* block up in the encryption store, then in the blockstore, and a miss is
\* MergeError::EncryptionBlockNotFound, a storage error. handle_encryption
\* keeps NeedsDecryptionKey and KMS errors, but that miss (outside the
\* history merge) falls into its catch-all and becomes SkipField: the linked-field loop in
\* process_linked_field_blocks continues without that field's delta, the
\* composite persists, publishes its head and is marked merged. So a composite
\* that meets its key too late does not stall: it merges and silently drops the
\* linked field's delta. (With a KMS the same block would answer
\* NeedsDecryptionKey, which is retryable, but this node has none.) That is
\* what a peer's merge still does, and it is the bug Red_DataBeforeKey plants.
\* The restore of #4114 fixes it for restores only, in the merge handler under
\* `BlockMetadata::is_restore`: composite_fields.rs handle_encryption answers
\* that miss, and only that miss, with MergeError::RestoreKeyMissing instead
\* of SkipField (any other decryption failure keeps its own error), and the restore stops
\* with `backup is missing the encryption key for document <docID>` (the
\* model's stuck take, which fails INV_NoStall), never a silent skip whose
\* data is lost. The constant RestoreRejectsMissingKey picks which of the two
\* a run is: FALSE is a merge without the guard, TRUE is the code's restore.
\* Either way, a key-first order applies every field: that is what
\* INV_AllApplied checks.
\*
\* A standalone encrypted field block is NOT one of these. On a node with no
\* KMS and no owner registered for it, the merge handler answers a terminal
\* skip before it decrypts anything ("field block has no unambiguous owner;
\* merged via its composite"), so it needs no key of its own and its delta is
\* never applied by itself. Its delta is applied by the composite that links
\* it, which decrypts the linked field block and therefore needs the key. So a
\* field block before its key is harmless, and a composite before its key is
\* where the delta is lost (today) or the import stops (with the guard). This
\* node has no KMS, so the backup's key blocks are the only DEKs it gets, and
\* the skip's key is never fetched from anywhere: in the code the gate also
\* spawns a detached DEK prefetch (spawn_dek_prefetch), and a restore must not
\* inherit that, since it fetches nothing remote (#4114).
\*
\* A parent commit that has not arrived is NOT one of these. The walk skips a
\* parent it cannot load from the blockstore ("Parent block not in blockstore,
\* skipping") and the child merges anyway. The child's merge ends the heads it
\* names that are live and holds the others "ahead": a parent that merges later
\* is swallowed by that hold instead of becoming a head of its own. So a
\* parent's position in the stream changes nothing about the document's live
\* head set, and the export's parent-before-child rule is not a guard: it only
\* spares the restore a parent that never comes. The ahead hold is the
\* mechanism that makes that true, and it is a guard of its own: with it off,
\* a late parent is added as a head and stays live (Red_NoAheadHold).
\*
\* What must never happen:
\*   1. a block is taken while something it needs is missing - INV_NoStall;
\*   2. a stream that was exhausted left a block unmerged - INV_AllMerged;
\*   3. a stream that was exhausted left the document's head set different from
\*      the source's - INV_SameHeads;
\*   4. a stream that was exhausted left a field delta unapplied - INV_AllApplied.
\*      A skipped field block is discharged (the ownership gate answers a
\*      terminal skip), so INV_AllMerged does not see this: the block is merged
\*      and its data is gone.
\*
\* The one thing a run changes is the stream order, which is the export's
\* ordering rule, and the two mechanism toggles the restore's own code has.
\* The module holds the blocks and what each one needs; each cfg holds the
\* order and the toggles. GREEN is the contract's order (section "Stream
\* order"). Each RED cfg breaks exactly one of that rule's guards, by moving the
\* blocks the guard orders or by switching off the mechanism the guard stands
\* for:
\*   Red_DataBeforeDefinition  the blocks before the definitions that define
\*     them (guard: definitions first)
\*   Red_NewerVersionFirst  a collection version before the predecessor
\*     version it patches (guard: definitions oldest first: a version's
\*     predecessor is merged before the version that names it, or the version
\*     retries "collection predecessor definition is not yet available"
\*     forever)
\*   Red_FieldDefAfterCollection  a collection definition before the field
\*     definition it links (guard: a field definition before the collection
\*     definition that links it)
\*   Red_DataBeforeKey  the key after the encrypted field block and after the
\*     composite that links and decrypts it, with the restore's missing-key
\*     refusal off (a merge without is_restore): the composite merges, skips the field and
\*     loses its delta (guard: keys come before the blocks that decrypt with
\*     them, and a restore refuses a missing key instead of skipping)
\*   Red_DataBeforeKeyGuarded  the same late key with the refusal on: the
\*     import stops on the composite instead of losing the field
\*   Red_CompositeBeforeField  a composite before the field block it links
\*     (guard: at one priority, field and immutable blocks come before the
\*     composite; the tie is not resolved by sorting CIDs, which put the
\*     composite first)
\*   Red_SignatureAfterBlock  a signed block before its signature block
\*     (guard: a signature block comes before the block it signs)
\*   Red_ChunkDeleteFirst  a chunk delete before its parent's delete (guard:
\*     chunk deletes come after the parent deletes)
\*   Red_NoAheadHold  a child before its parent with the head set's ahead hold
\*     off, so the late parent stays live (guard: a merged child holds an
\*     unseen parent ahead, where that parent's own add is swallowed)
\* The parent order is not one of these guards: Green_ChildFirst has a composite
\* before the parent commit it heads and passes every invariant.
\*
\* What is abstracted: the block payloads (priority numbers, deltas, CIDs);
\* two collection definitions: the first version of the document's collection,
\* which stands for the chunk collection's single version too, and a later
\* version of the document's collection, which links no new field definition of
\* its own (a version bump) and needs the first version merged before it can
\* resolve the predecessor it patches; one encrypted field of one document
\* created and updated twice, so its blocks run over priorities 1..3 with the
\* field block at the same priority as its composite; one chunk document,
\* created in the chunk step and deleted after its parent; one signature block,
\* on the first composite; one key installation, standing for the DEKs of the
\* document's encrypted fields, which the node can only get from the stream
\* because it has no KMS; a field block's merge outcome counted as discharged
\* whether it was applied or skipped, with the field's delta tracked on its own
\* (applied), because a composite that cannot decrypt its linked block skips
\* the field - its delta is never applied - and merges anyway; the head set
\* tracked by its composite names ("C"), because a field's name is published
\* and ended by the same composite merge and moves the same way; one set of
\* parents held ahead, standing for the head set's ahead names; a merge either
\* happens or cannot, so every merge succeeds once its prerequisites hold; no
\* crash (BackupRestoreResume models resume).
\*
\* Code it models:
\*   crates/database/db/src/merge/merge_handler/composite.rs
\*     process_composite_delta_merge, which refuses a block until its
\*     collection resolves (observation_collection_id's MissingMetadata) and
\*     its linked field blocks are stored (process_linked_field_blocks'
\*     "Linked block ... not found in blockstore"); has_merged_composite, the
\*     marker that makes a second merge of the same block a skip;
\*   crates/database/db/src/merge/merge_handler/frame_source.rs frame_block,
\*     which skips a parent that is not in the blockstore ("Parent block not in
\*     blockstore, skipping") and lets the child merge without it;
\*   crates/database/db/src/merge/merge_handler/signature.rs
\*     verify_block_signature_merge, which reads the block's signature block
\*     from the blockstore and refuses a block whose signature block is not
\*     there ("signature block ... not found in blockstore");
\*   crates/database/db/src/merge/merge_handler/encryption.rs
\*     decrypt_block_data_from, which with a KMS answers NeedsDecryptionKey
\*     until the key is where it reads it, and without one (this node) reads
\*     the encryption store and then the blockstore and answers
\*     MergeError::Storage on a miss;
\*   crates/database/db/src/merge/merge_handler/definition.rs
\*     process_collection_definition_delta_merge, which loads each linked field
\*     definition block from the blockstore ("Field block not found") and
\*     refuses a patched version whose predecessor version is not registered
\*     yet ("collection predecessor definition is not yet available",
\*     retryable);
\*   crates/database/db/src/chunk/peer_delete.rs delete_verdict, whose Wait
\*     verdicts hold a chunk's delete until its parent's commit has merged and
\*     the parent is deleted;
\*   crates/database/db/src/merge/merge_handler/batch.rs try_batch_merge, the
\*     per-frame merge the restore calls in stream order; its ownership gate in
\*     process_block_in_txn, where a standalone encrypted field block that no
\*     single owner names answers a terminal skip ("field block has no
\*     unambiguous owner; merged via its composite") before any decryption,
\*     and its sibling gate above the dispatch, which is the same skip for a
\*     block whose delta resolves to no field owner;
\*   crates/database/db/src/merge/merge_handler/composite_fields.rs
\*     process_linked_field_blocks and handle_encryption, where the linking
\*     composite reads each linked field block and applies the delta of a field
\*     block the standalone pass skipped; without a key it answers
\*     NeedsDecryptionKey with a KMS, but with no KMS the Storage miss falls
\*     into its catch-all, becomes SkipField, and the loop continues: that
\*     field's delta is never applied and the composite merges anyway;
\*   crates/database/db/src/block/heads/document.rs publish with
\*     crates/engine/storage/src/backends/regolith/merge/head_set.rs
\*     Write::{supersede, supersede_ahead, add}, the head set a merge writes: a
\*     merged block adds its own name, ends each parent name it heads that is
\*     live, and holds every other parent ahead, where that parent's own later
\*     add is swallowed (the test a_child_before_its_parent_hides_the_late_parent
\*     in crates/database/db/tests/block/document_heads.rs);
\*   crates/engine/blockstore/src/traits.rs put (store a block, mark it
\*     unmerged) and mark_as_merged (the completion mark).
\* The restore driver that replays this stream is
\* crates/database/db/src/backup/car_import/restore.rs Restore: Restore::block
\* holds each block for its stage, Restore::flush writes the encryption
\* blocks (the keys) and then the blocks held, and Restore::merge_pending
\* (restore/batch.rs) then merges a batch of documents' heads through the
\* merge handler (BackupRestoreBatch), and
\* Restore::merge stops the import on any outcome but a merge or a skip of a
\* block the node already holds. It installs the keys before any head that
\* needs them, so the export's key-first order holds, and a file whose key
\* has not come when the document that needs it merges stops the import:
\* the merge handler's retry loop (dispatch.rs merge_with_retries) hands
\* MergeError::RestoreKeyMissing back as itself rather than as a rejection,
\* and Restore::merge reports it as the backup's own error, `backup is
\* missing the encryption key for document <docID>`. The code is
\* RestoreRejectsMissingKey = TRUE. A document merges when its batch
\* settles, at or after this model's take of its blocks, so what the model
\* finds in place at a take is in place for the code's merge too; a key late
\* by less than a batch is found there instead of stopping the import. A
\* head the file holds only after its
\* document's span ended (a chunk's delete, written after every document)
\* is merged as it arrives, and Restore::merge_awaited first settles the
\* documents still pending, merging their heads: so when a chunk's delete
\* is taken its parent's commit has merged, as this model's take of a block
\* only after the one before it is done assumes. The export that writes this
\* order is #4113's.
EXTENDS Naturals, Sequences, FiniteSets

\* The writer's ordering rule: which of the runs below this cfg checks.
CONSTANTS
  Stream,                  \* which of the runs below this cfg replays
  RestoreRejectsMissingKey,\* TRUE: the restore refuses a block whose key is missing, as the code's does
  AheadHold                \* TRUE: a merged child holds an unseen parent ahead

\* The blocks of one backup, in the contract's stream order: the field
\* definition, the collection definition that links it, the later version of
\* that collection definition, the chunk's create, the document's keys, then the
\* document's blocks in ascending priority with each block's signature block
\* before it and each field block before the composite that shares its priority,
\* then the parent's delete and the chunk's delete after it.
GreenOrder ==
  <<"FieldDef", "CollectionDef", "CollectionDef2", "ChunkCreate", "Keys",
    "F1", "Sig1", "C1", "F2", "C2", "F3", "C3",
    "ParentDelete", "ChunkDelete">>

\* The same blocks as the contract's order with one thing out of it: the second
\* composite C2 comes before the first composite C1 it heads. Nothing stalls -
\* the merge never waits for a head - and the late C1 is swallowed, so the
\* document still ends with the source's heads.
GreenChildFirstOrder ==
  <<"FieldDef", "CollectionDef", "CollectionDef2", "ChunkCreate", "Keys",
    "F1", "Sig1", "F2", "C2", "C1", "F3", "C3",
    "ParentDelete", "ChunkDelete">>

\* The same blocks with the definitions moved behind the blocks that need
\* them, everything else in place: the only thing out of the contract's order is
\* that the definitions come after their users.
DataBeforeDefinitionOrder ==
  <<"ChunkCreate", "Keys", "F1", "Sig1", "C1", "F2", "C2", "F3", "C3",
    "FieldDef", "CollectionDef", "CollectionDef2",
    "ParentDelete", "ChunkDelete">>

\* The same blocks with the later collection version before the first version
\* it patches, everything else in place: a version's predecessor is merged
\* after it, so its merge cannot resolve the version it continues.
NewerVersionFirstOrder ==
  <<"FieldDef", "CollectionDef2", "CollectionDef", "ChunkCreate", "Keys",
    "F1", "Sig1", "C1", "F2", "C2", "F3", "C3",
    "ParentDelete", "ChunkDelete">>

\* The same blocks with the first collection definition before the field
\* definition it links, everything else in place.
FieldDefAfterCollectionOrder ==
  <<"CollectionDef", "CollectionDef2", "FieldDef", "ChunkCreate", "Keys",
    "F1", "Sig1", "C1", "F2", "C2", "F3", "C3",
    "ParentDelete", "ChunkDelete">>

\* The same blocks with the key installation moved behind the encrypted field
\* block and behind the composite C1 that links and decrypts it, everything
\* else in place. The field block itself is unharmed: a standalone encrypted
\* field block with no registered owner is a terminal skip. C1 is the block
\* that decrypts, so C1 is where the missing key bites: without the guard it
\* merges without the field's delta, and with the restore's guard the import
\* stops on it.
DataBeforeKeyOrder ==
  <<"FieldDef", "CollectionDef", "CollectionDef2", "ChunkCreate",
    "F1", "Sig1", "C1", "Keys",
    "F2", "C2", "F3", "C3",
    "ParentDelete", "ChunkDelete">>

\* The same blocks with the one priority that ties sorted by CID, which puts
\* the composite C1 before the field block F1 it links, everything else in
\* place.
CompositeBeforeFieldOrder ==
  <<"FieldDef", "CollectionDef", "CollectionDef2", "ChunkCreate", "Keys",
    "Sig1", "C1", "F1", "F2", "C2", "F3", "C3",
    "ParentDelete", "ChunkDelete">>

\* The same blocks with the first composite before the signature block that
\* signs it, everything else in place.
SignatureAfterBlockOrder ==
  <<"FieldDef", "CollectionDef", "CollectionDef2", "ChunkCreate", "Keys",
    "F1", "C1", "Sig1", "F2", "C2", "F3", "C3",
    "ParentDelete", "ChunkDelete">>

\* The same blocks with the chunk's delete before its parent's delete.
ChunkDeleteFirstOrder ==
  <<"FieldDef", "CollectionDef", "CollectionDef2", "ChunkCreate", "Keys",
    "F1", "Sig1", "C1", "F2", "C2", "F3", "C3",
    "ChunkDelete", "ParentDelete">>

\* The runs: one per cfg, named by the cfg's Stream. Red_NoAheadHold replays
\* the child-first run with AheadHold off instead of adding an order of its own:
\* the blocks are the child-first order's, only the mechanism changes.
Orders ==
  [green |-> GreenOrder,
   greenChildFirst |-> GreenChildFirstOrder,
   dataBeforeDefinition |-> DataBeforeDefinitionOrder,
   newerVersionFirst |-> NewerVersionFirstOrder,
   fieldDefAfterCollection |-> FieldDefAfterCollectionOrder,
   dataBeforeKey |-> DataBeforeKeyOrder,
   compositeBeforeField |-> CompositeBeforeFieldOrder,
   signatureAfterBlock |-> SignatureAfterBlockOrder,
   chunkDeleteFirst |-> ChunkDeleteFirstOrder]

\* The order the exporter wrote: the block names, one per stream position.
Order == Orders[Stream]

\* The blocks of one backup: a field definition, the first collection
\* definition that links it, a later version of that collection definition, a
\* chunk create, one key installation, three priorities of a document (its field
\* block and its composite, the field block sharing its composite's priority),
\* the first composite's signature block, and two deletes.
Blocks == {"FieldDef", "CollectionDef", "CollectionDef2", "ChunkCreate", "Keys",
           "F1", "Sig1", "C1", "F2", "C2", "F3", "C3",
           "ParentDelete", "ChunkDelete"}

\* The leaf blocks: the keys are installed and never merged, and a signature
\* block is stored and never merged.
Leaf == {"Keys", "Sig1"}

\* The standalone encrypted field blocks. A restore meets each one with no
\* ownership registered yet, so the batch's ownership gate answers a terminal
\* skip without reading a key; the composite that links it applies its delta
\* and decrypts the linked block. Were one to come after its composite, its
\* delta is already applied and the composite's APPLIED key makes it a no-op
\* skip; a key is never read there either way. They are not Leaf: a terminal
\* skip discharges the block (it is never retried), so the run counts it as
\* merged.
SkippedByComposite == {"F1", "F2", "F3"}

\* The field deltas a restore can apply. Each is applied by the composite that
\* links it, and by nothing else: the standalone field block is skipped before
\* it decrypts, so taking it applies nothing.
FieldBlocks == {"F1", "F2", "F3"}

\* The composites that decrypt a linked field block. Each needs the document's
\* key before it can apply that field's delta.
KeyedComposites == {"C1", "C2", "C3"}

\* The field block each composite links: C1 links F1, C2 links F2, C3 links F3.
\* Only a keyed composite is ever asked, so OTHER is never reached.
LinkedField(b) ==
  CASE b = "C1" -> "F1"
    [] b = "C2" -> "F2"
    [] b = "C3" -> "F3"
    [] OTHER    -> "F1"

\* The blocks that carry a name in the parent document's head set: its composite
\* chain, from the genesis C1 to the delete. (The chunk document has a head set
\* of its own, made and ended by the same rule; its delete is the delete guard's
\* subject and is left out here.)
HeadBlocks == {"C1", "C2", "C3", "ParentDelete"}

\* The heads each composite names: the previous composite it continues.
Parents(b) ==
  CASE b = "C2"           -> {"C1"}
    [] b = "C3"           -> {"C2"}
    [] b = "ParentDelete" -> {"C3"}
    [] OTHER              -> {}

\* The cfg picked one of the runs known above.
ASSUME Stream \in DOMAIN Orders

\* A run's order is a permutation of the universe: every block is named once.
ASSUME Len(Order) = Cardinality(Blocks)
ASSUME \A i \in 1..Len(Order) : Order[i] \in Blocks
ASSUME \A i, j \in 1..Len(Order) : i # j => Order[i] # Order[j]

\* What each block needs merged first. The first definitions need nothing; a
\* later collection version needs the version it patches merged, because its
\* merge resolves the predecessor version from the systemstore and, finding
\* none, answers "collection predecessor definition is not yet available",
\* which is retryable: the restore would retry it forever; a document block
\* needs its collection definition merged; the chunk's delete needs its parent's
\* delete and the chunk's own create merged. A standalone encrypted field block
\* is not here: the ownership gate skips it before it resolves its collection,
\* and its delta is applied by the composite that links it. A block does not
\* need its heads merged either: the merge skips a parent it cannot load and
\* merges the child anyway, and the head set swallows the late parent. That is
\* what INV_SameHeads pins down.
RequiredMerged(b) ==
  CASE b = "FieldDef"       -> {}
    [] b = "CollectionDef"  -> {}
    [] b = "CollectionDef2" -> {"CollectionDef"}
    [] b = "Keys"           -> {}
    [] b = "Sig1"           -> {}
    [] b = "ChunkCreate"   -> {"CollectionDef"}
    [] b = "C1"            -> {"CollectionDef"}
    [] b = "C2"            -> {"CollectionDef"}
    [] b = "C3"            -> {"CollectionDef"}
    [] b = "ParentDelete"  -> {"CollectionDef"}
    [] b = "ChunkDelete"   -> {"ParentDelete", "ChunkCreate"}
    [] OTHER               -> {}

\* What each block needs in place (not necessarily merged) before the merge
\* handler can even read it: the collection definition needs the field
\* definition block it links stored (the later version links none), a composite
\* needs the field blocks it
\* links stored, and a signed composite needs its signature block stored. The
\* key is NOT here: with a key missing the handler still reads the linked
\* block, it just cannot decrypt it, and what it does then is the business of
\* RestoreRejectsMissingKey below. A standalone field block needs nothing: one
\* with no registered owner is a terminal skip, and its delta is applied by the
\* composite that links it.
RequiredInPlace(b) ==
  CASE b = "CollectionDef" -> {"FieldDef"}
    [] b = "C1" -> {"F1", "Sig1"}
    [] b = "C2" -> {"F2"}
    [] b = "C3" -> {"F3"}
    [] OTHER    -> {}

\* The source's head set: the composite chain's tips, the blocks no other block
\* heads. A restore that replays the DAG must end with exactly these names live.
SourceHeads ==
  {b \in HeadBlocks : \A c \in HeadBlocks : b \notin Parents(c)}

\* How far the restore got: how many blocks it took, which it put in place,
\* which it merged, which field deltas it applied, the document's live heads,
\* the parents held ahead, and the blocks it took without their prerequisites
\* (a stuck restore).
VARIABLES
  pos,      \* the number of blocks taken from the stream
  stored,   \* the blocks put in place: stored, or installed for a key
  merged,   \* the blocks the merge handler discharged: applied, or skipped for good
  applied,  \* the field deltas written: a linked field block's, when its composite decrypted it
  heads,    \* the document's live composite heads, as block names
  ahead,    \* the parents a merged child held ahead, waiting for their add
  stalled   \* the blocks taken while something they need was missing

\* Every variable, for the clauses that keep them unchanged.
vars == <<pos, stored, merged, applied, heads, ahead, stalled>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ pos \in 0..Len(Order)
  /\ stored \subseteq Blocks
  /\ merged \subseteq stored
  /\ applied \subseteq FieldBlocks
  /\ heads \subseteq HeadBlocks
  /\ ahead \subseteq HeadBlocks
  /\ heads \cap ahead = {}
  /\ stalled \subseteq Blocks

\* Nothing has been read yet.
Init ==
  /\ pos = 0
  /\ stored = {}
  /\ merged = {}
  /\ applied = {}
  /\ heads = {}
  /\ ahead = {}
  /\ stalled = {}

\* The key is where the node's decryption reads it: the backup's key block has
\* been installed. Without a KMS there is nowhere else to find it.
KeyInstalled == "Keys" \in stored

\* Everything the block needs merged is merged, and everything it needs in place
\* is, the key aside. A standalone encrypted field block is ready at once: the
\* ownership gate answers a terminal skip before it resolves a collection or
\* reads a key.
StructurallyReady(b) ==
  IF b \in SkippedByComposite
    THEN TRUE
    ELSE /\ RequiredMerged(b) \subseteq merged
         /\ RequiredInPlace(b) \subseteq stored

\* The merge happens now. With the #4114 restore guard, a composite whose key
\* is not installed is refused: the import stops instead of skipping the field.
\* Without it (a merge that is no restore) the composite merges anyway, and
\* the missing key costs the field's delta instead.
Ready(b) ==
  /\ StructurallyReady(b)
  /\ (RestoreRejectsMissingKey => (b \notin KeyedComposites \/ KeyInstalled))

\* The restorer takes the stream's next block: it puts it in place, and merges
\* it when what it needs is there and it is not a leaf. A standalone encrypted
\* field block has nothing to wait for: it is discharged by the terminal skip
\* (no owner names it, so no key is read), and its delta is left to the
\* composite that links it. A merged composite applies the delta of the field
\* block it links, but only if it could decrypt it: when its key is missing and
\* the guard lets the merge through, the delta is skipped and never applied. A
\* merged composite adds its name to the document's live heads and ends each
\* parent name it heads that is live already; with AheadHold on, a parent that
\* is no live head is held ahead, and its own merge later is swallowed by that
\* hold, as `supersede_ahead` then `add` does in the head set; with AheadHold
\* off nothing is held, so the late parent adds itself and becomes a head. When
\* what it needs is missing, the merge cannot happen and the restore is stuck
\* on this block: that is what a composite without its key does with the guard.
Take ==
  /\ pos < Len(Order)      \* a block is left in the stream
  /\ stalled = {}          \* and the restore is not already stuck
  /\ LET b == Order[pos + 1] IN
     LET merges == b \notin Leaf /\ Ready(b)      \* the merge happens now
         names == merges /\ b \in HeadBlocks       \* and it publishes a head name
         decrypts == merges /\ b \in KeyedComposites /\ KeyInstalled
                                                   \* and it had the key to apply its field
     IN
     /\ stored' = stored \cup {b}
     /\ merged' = IF merges THEN merged \cup {b} ELSE merged
     /\ applied' = IF decrypts
                   THEN applied \cup {LinkedField(b)}
                   ELSE applied
     /\ heads' = IF names
                  THEN (heads \ Parents(b)) \cup (IF b \in ahead THEN {} ELSE {b})
                  ELSE heads
     /\ ahead' = IF names /\ AheadHold
                  THEN (ahead \ {b}) \cup (Parents(b) \ heads)
                  ELSE ahead
     /\ stalled' = IF b \notin Leaf /\ ~Ready(b) THEN {b} ELSE {}
  /\ pos' = pos + 1

\* Nothing is left to do: the stream is exhausted, or the restore is stuck
\* (and a stuck restore never gets past its block, so it stays stuck).
Done ==
  /\ pos = Len(Order) \/ stalled # {}
  /\ UNCHANGED vars

\* One block is taken at a time; the run ends exhausted or stuck.
Spec == Init /\ [][Take \/ Done]_vars

\* No block was taken while something it needs was missing: the merge handler
\* never meets a block it must refuse and the restore never stops on one
\* (whether the handler retries it forever or rejects it for good, nothing
\* after it is taken). A missing key counts here when the #4114 guard is on,
\* because the import then stops with an error.
INV_NoStall == stalled = {}

\* When the stream is exhausted, every block is in place and every block that
\* can merge was merged.
INV_AllMerged ==
  pos = Len(Order) =>
    /\ Blocks \subseteq stored
    /\ (Blocks \ Leaf) \subseteq merged

\* When the stream is exhausted, every field delta was applied: no composite
\* merged without decrypting its linked field block and its data is not lost.
INV_AllApplied ==
  pos = Len(Order) => applied = FieldBlocks

\* When the stream is exhausted, the document's live heads are exactly the
\* source's: a run that reaches the end restored the same head set, whatever
\* order the parent commits came in.
INV_SameHeads ==
  pos = Len(Order) => heads = SourceHeads

====
