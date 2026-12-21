---- MODULE BackupRestoreResume ----
\* The story: a node restores a CAR block backup that is cut into independent
\* zstd frames. A frame holds blocks and records. Within a frame the restorer
\* stores the frame's blocks (a put, idempotent, which marks each block
\* unmerged and, for a block the node did not hold, writes its pending mark),
\* walks the blocks in order, then applies the frame's state
\* records. Walking a block is two steps, and only the first one is in an
\* engine transaction:
\*   - apply: the block's counter delta is written and an APPLIED key is
\*     claimed in the merge transaction, so a second pass finds the key and
\*     applies nothing; the transaction commits;
\*   - finalize: after the commit, the blockstore's merged mark is set and
\*     the pending mark cleared, in a write that can fail on its own, so the
\*     mark can be missing while the delta is durable.
\*
\* Relationships are records, not blocks, and are restored by reconciling a
\* set, not by replaying edges. A backup holds the complete relationship set
\* as of its snapshot - an incremental's state records are not a change list -
\* so the archive is compared with the destination's own relationship set,
\* dest, which is modelled apart from the archive's records:
\*   - every relationship the backup holds (This) is installed;
\*   - every relationship its parent chain held that it does not (Parent \
\*     This) is removed, because the source revoked it since the parent;
\*   - a relationship no backup in the chain held - a local grant, L, made on
\*     the importing node itself - is never touched.
\* Installing one is a tuple put and removing one is a tuple delete; both are
\* idempotent (a tuple stored twice is stored once) and each is a step of its
\* own, so the crash can come between any two of them.
\*
\* The chain this model imports: the parent backup (a full one) held r1 and
\* r2, the source then revoked r2, and this incremental holds r1 alone. Its
\* parent's import already ran on this node, so dest starts as {r1, r2, L}:
\* what the parent installed, plus a grant the node made itself. The record
\* frame's reconciliation therefore installs nothing (r1 is in dest already)
\* and has exactly one relationship to remove (r2); the block frames hold no
\* records at all, so they reconcile nothing.
\*
\* Who acts: one restorer, the crash that kills it between any two of its steps
\* and the refusal that stops it there (at most MaxCrashes times together),
\* the markstore's write failing on its own - that is not a crash: the run
\* carries on and retries it - a user, who may grant r2 on the node again
\* after the first import finishes, the node's governance sweep, a peer
\* that offers the source's history, each block of it once, and the orphan
\* sweep, which deletes a block that waits unmerged and no document owns.
\*
\* What happens: the restorer works on the frame its cursor is on, one block at
\* a time: it visits the next block (applying its delta unless the APPLIED key
\* is already there), then finalizes the block it just visited (or loses that
\* mark write and carries on), then moves to the next block; once a frame's
\* blocks are walked, it retries any mark of the frame that is still missing
\* (the retry only sets the mark, never re-applies the delta: the APPLIED key
\* is what guarantees that), reconciles the frame's relationships - installing
\* each one the backup holds that dest lacks, then removing each one the frame
\* must drop that dest still has - and then advances. A crash saves what
\* committed: the stored blocks, the blocks whose delta and APPLIED key
\* committed, the merged marks that were set, the relationships installed and
\* removed; the in-flight position (the block visited but not yet finalized)
\* is lost, and the cursor is not saved, so a re-run starts at frame one and
\* walks forward again.
\*
\* Where a re-run starts, it decides per frame, once, at the frame's first
\* block: a frame whose every effect is durable - every block finalized and
\* its relationships reconciled (everything it holds installed, everything it
\* must drop gone) - is skipped without being stored, walked or applied; a
\* frame with any effect left is walked from its first block (and a walk
\* re-visits blocks already finalized, which applies nothing because their
\* APPLIED key is there). The two are exclusive: a frame that is skipped is
\* never also walked, and a frame that is walked is never skipped.
\*
\* An import that already completed can be run again (a reimport). The node
\* recorded its backup's trailer CID when it finished, and importing a backup
\* the node has recorded is a no-op entirely: it starts nothing, changes
\* nothing, and leaves even a relationship the user re-granted locally after
\* the first import in place, though the archive does not hold it. At most one
\* reimport is modelled.
\*
\* The node may hold some of the backup's blocks before the run starts: an
\* import of a later backup, taken after a document was purged from a
\* `@branchable` collection, stored that document's history, unmerged and
\* pending, and never applied it. The blockstore's merged mark is set only on
\* a block whose delta is applied, by this import's finalize or by a peer's
\* merge, so it is the mark a re-run skips by. Two other readers depend on
\* it. Peer-to-peer sync merges a block the node holds unmerged and
\* passes over a merged one, so a block a refused or crashed run left must
\* never carry the mark unapplied: the peer's offer of it would be dropped
\* and the source's history never applied. And the governance sweep, which
\* runs beside the import, takes a block waiting there, merges it as a peer's
\* and forwards it to the node's peers: it passes over a block with a
\* pending mark, which an import stored, and the import keeps that mark
\* until the block is merged, through a refusal too.
\*
\* What must never happen:
\*   1. a block's counter delta is applied twice - INV_ExactlyOnce. The
\*      APPLIED key is what prevents it: merge skips a block whose key is
\*      already claimed, so a block whose delta committed before a crash is
\*      applied once even though its merged mark never got set;
\*   2. a run that finished left an archived block unfinalized, or a
\*      relationship unreconciled - INV_Complete. A frame may be skipped only
\*      when its blocks are finalized and its relationships reconciled, never
\*      merely when its blocks are stored or its relationships installed: a
\*      grant the source revoked must be gone when the run reports success;
\*   3. a relationship no backup in the chain held is removed - INV_LocalKept.
\*      A local grant is not the import's to delete;
\*   4. a frame whose effects are all durable is walked again - INV_NoRewalk.
\*      Walking it would re-read and re-mark every one of its blocks, which is
\*      the work the skip exists to save;
\*   5. the reimport changes anything - INV_ReimportNoOp. It starts from a
\*      finished run whose backup the node recorded, so it has nothing to do,
\*      and re-removing a locally re-granted relationship would be a change;
\*   6. a block the import stored is forwarded to the node's peers -
\*      INV_StaysLocal. An import is not replication;
\*   7. a block a peer offered is left unapplied - INV_PeerHeals. Whatever a
\*      refused or crashed run left, the source's history still applies when
\*      a peer offers it;
\*   8. a pending mark outlives its block's merge - INV_NoStalePending;
\*   9. the orphan sweep deletes a block a running import needs - one it
\*      stored, or one the node held unmerged that it tagged, and has not
\*      merged - INV_ImportKeepsBlocks. An import of a large file runs for
\*      longer than the sweep's TTL, and one that lost a block would stop;
\*  10. (liveness) the run stops making progress forever with work left, or a
\*      run that finishes later changes - PROP_Finishes.
\* What must happen: under weak fairness on the restore's own steps and on the
\* successful mark retry, and with a bounded number of crashes, the run
\* finishes with every block applied once and finalized, every relationship
\* reconciled, and a reimport, if one happens, finished and harmless -
\* PROP_Finishes.
\*
\* The things a run changes are the frame-entry (skip or walk) check, the
\* mark that check reads, the APPLIED guard, the mark retry, the record part
\* of the skip check, the rule that the entry may not walk a frame it should
\* skip, the removal of a revoked relationship, the removal part of the skip
\* check, the limit that keeps a removal to what the parent chain held, the
\* recorded-CID check that makes a reimport a no-op, storing blocks unmerged,
\* the sweep's pending check, keeping pending marks on a refusal, the
\* orphan sweep leaving a pending block while an import runs, the pending
\* mark being the to-merge mark, a peer's deferred merge leaving the tag
\* while an import runs, the import tagging a block the node held unmerged,
\* the orphan sweep deciding again once an import took its turn, and the
\* import that ends releasing what a peer deferred while it ran. GREEN
\* has all of them; it is checked in two configs, one without the orphan
\* sweep and one without a peer's offer (GcRuns, PeerOffers), so each
\* finishes in the suite's time. Each RED cfg removes exactly one:
\*   Red_SkipStored  a re-run skips a frame whose blocks are stored but not
\*     finalized (the skip check reads the blockstore for presence instead of
\*     the merged mark): the crash caught the frame before it walked a block,
\*     the re-run skips it, and the run finishes with those blocks never
\*     applied or finalized (INV_Complete).
\*   Red_StoreMerged  blocks are stored with the blockstore's merged mark
\*     before they are applied, as #4176 first did: a run stops before it
\*     applies one, a peer offers it, peer-to-peer sync passes over a block
\*     marked merged, and the source's history is never applied
\*     (INV_PeerHeals).
\*   Red_NoPendingGuard  the sweep does not read the pending mark: it takes
\*     a block the import stored and has not merged yet from the unmerged set
\*     and forwards it to the node's peers (INV_StaysLocal).
\*   Red_DropPendingOnRefusal  a refused run clears the pending marks of the
\*     blocks it stored and did not merge: the sweep then takes one and
\*     forwards it (INV_StaysLocal).
\*   Red_PendingKeyOutlivesMerge  the pending mark is a key of its own that
\*     only the import's merge clears: a peer that merges a block a refused
\*     import left leaves it behind (INV_NoStalePending).
\*   Red_GcIgnoresPending  the orphan sweep deletes a block a running import
\*     stored and has not merged: its mark is older than the sweep's TTL,
\*     as every block of a large import's first hours is, and the import
\*     loses history its head needs (INV_ImportKeepsBlocks).
\*   Red_ReleaseWhileImporting  a peer's deferred merge drops the import's
\*     tag of a block a running import stored, and the orphan sweep deletes
\*     it (INV_ImportKeepsBlocks).
\*   Red_NoRetagHeld  the import leaves untagged a block the node held
\*     unmerged, a peer's fetch, and the orphan sweep deletes it while the
\*     import needs it (INV_ImportKeepsBlocks).
\*   Red_NoTurnGuard  an orphan sweep decision that read no import running
\*     commits after an import took its turn and found a block a refused run
\*     left still tagged, so wrote nothing to it: the block goes while the
\*     import needs it (INV_ImportKeepsBlocks).
\*   Red_NoReleaseAtEnd  the node does not remember the blocks a peer's
\*     merge deferred while the import ran, so a refused import leaves
\*     them tagged as its own for good, and the governance sweep never
\*     takes them up (INV_DeferredIsPeers).
\*   Red_NoMergeGuard  apply does not read the APPLIED key: the crash caught a
\*     frame after a block's delta committed and before its merged mark, the
\*     re-run walks the frame again, and that block's delta is applied a
\*     second time (INV_ExactlyOnce).
\*   Red_NoMarkRetry  a merged mark whose write failed is never retried: the
\*     delta is durable and the mark is not, and the only thing that can set
\*     it again is a later crash and re-run (which walks the frame only
\*     because it is not done), so once the crash bound is spent the
\*     restorer never leaves the frame and never finishes (PROP_Finishes).
\*   Red_SkipIgnoresRecords  the skip check looks at the frame's blocks only:
\*     the crash caught the record frame before its relationships were
\*     reconciled, the re-run skips the frame because it holds no blocks to
\*     finalize, and the run finishes with the revoked relationship still
\*     there (INV_Complete).
\*   Red_WalkFinishedFrame  the frame-entry decision can walk a frame whose
\*     effects are all durable instead of skipping it: the run applies and
\*     finalizes nothing new, but it walks a completed frame again
\*     (INV_NoRewalk).
\*   Red_InsertOnly  an import installs the relationships a backup holds and
\*     removes none, so the grant the source revoked between the parent and
\*     this backup stays on the restored node though the archive does not hold
\*     it: anyone the source revoked can still act (INV_Complete).
\*   Red_SkipBeforeRemoval  the skip check of the record frame asks only that
\*     the backup's own relationships are in dest, not that the ones it must
\*     drop are gone: the crash caught the frame before it removed r2, the
\*     re-run calls the frame done and skips it, and the run finishes with the
\*     revoked grant still there (INV_Complete).
\*   Red_RemoveLocal  the removal drops everything in dest the backup does not
\*     hold, instead of only what its parent chain held: the local grant L is
\*     deleted, so an identity the node granted itself loses access
\*     (INV_LocalKept).
\*   Red_ReimportReconciles  the reimport ignores the trailer CID the node
\*     recorded and reconciles again: the user re-granted r2 after the import,
\*     and the reimport deletes it though a recorded backup changes nothing
\*     (INV_ReimportNoOp).
\*   Red_PeerRecheckMissing  a peer's release remembers the block its check
\*     left the import's and returns without releasing it: the last import's
\*     end took an empty list between the check and the remember, so the
\*     block stays tagged with no import left, and the governance sweep never
\*     takes it up (INV_DeferredIsPeers).
\*   Red_NoRecheckAfterRefusal  the release whose write found an import
\*     running puts its block back and returns without re-checking: the
\*     import that refused the write ends before the block is back, and no
\*     end is left to release it (INV_DeferredIsPeers).
\*
\* What is abstracted: a block is its counter delta (+1); apply is one
\* atomic step that writes the delta and claims the APPLIED key, because the
\* key and the CRDT write share the engine transaction, and finalize is a
\* separate step after it, because the merged mark is set after commit; the
\* in-flight position lost by a crash is one box, the block visited and not
\* yet finalized; storing puts a block in unmerged (with the blockstore's
\* merged mark under StoreMerged) and never clears a merged mark (a put of a
\* block already stored is a no-op); a refusal is a crash that keeps or
\* drops the pending marks, as the run's error leaves them; a peer's offer
\* is one step that stores, applies and marks the block, or passes over it
\* when it is marked merged; the orphan sweep's check of the import's turn
\* and its delete are one step, since a sweep transaction that read no
\* import running and commits after one took its turn decides again; the
\* sweep deletes only a block whose delta is not applied, as a document
\* owns any other; the counter is clipped
\* at MaxApplies, which any value above one already breaks; the mark write
\* failing is a step of its own, after which the run keeps going exactly as
\* the code's callback does; a relationship is one tuple and dest is the set
\* of tuples the destination holds, so an install or a removal that finds the
\* tuple already in the state it wants is a no-op; the user's re-grant is one
\* tuple added to dest after the first import; three frames - one of two
\* blocks, one of one, and one of no blocks and the relationship records;
\* one reimport;
\* every re-run starts at frame one and walks each frame in order.
\*
\* Code it models:
\*   crates/database/db/src/merge/merge_handler/field_ops.rs
\*     apply_field_op_once, which reads the block's APPLIED key from the
\*     headstore, applies the delta only when the key is absent, and sets the
\*     key with the delta in the same transaction; and
\*     best_effort_finalize_linked_field_blocks, which calls
\*     mark_batch_as_merged after that transaction commits and, when the call
\*     fails, logs a warning and returns - the delta stays durable and the
\*     block stays unmerged;
\*   crates/database/db/src/merge/merge_handler/batch.rs
\*     process_block_in_txn and try_batch_merge, where the apply pushes a
\*     PendingFieldBlockFinalization that runs as a post-commit action, so a
\*     crash between commit and callback leaves the delta durable and the
\*     block unmerged;
\*   crates/engine/blockstore/src/traits.rs put, which stores a block and
\*     marks it unmerged, is_merged, the merged mark the skip check reads,
\*     mark_as_merged, which removes the unmerged marker, and
\*     mark_batch_as_merged, the call whose error the callback swallows;
\*   crates/engine/storage/src/stores/blockstore.rs write_blocks, where a put
\*     of a block already stored changes nothing and a merged mark of a
\*     missing block changes nothing;
\*   crates/engine/acp/src/zanzibar/acp/document_acp.rs add_relationship, the
\*     DocumentACP implementation on ZanzibarDocumentACP, which asks
\*     has_relationship first and answers Ok(false) for a tuple that is
\*     already there, so installing a relationship is idempotent; and
\*     delete_relationship, which checks the requestor's manage relation and
\*     removes the tuple, and is the revoke the reconciliation replays;
\*     crates/engine/acp/src/zanzibar/store/persistent.rs store_relationship,
\*     which writes the tuple under a key derived from the tuple itself, and
\*     delete_relationship, which deletes that key and its index entry only
\*     when the tuple exists, so removing a relationship is idempotent.
\* The restore of #4114 is crates/database/db/src/backup/car_import/restore.rs
\* Restore: in one transaction it stores each block the node does not hold
\* unmerged, with a to-merge mark that names the import, the pending mark
\* (Restore::flush, crates/engine/storage/src/stores/blockstore.rs
\* import_marker_value; the store), merges each head through the merge
\* handler and then marks merged the head and every block it links that is
\* unmerged, which removes the mark and so its pending tag
\* (Restore::merge_head, Restore::settle, Restore::mark_merged; the
\* finalize; a batch of documents' heads at a time in restore/batch.rs
\* Restore::merge_pending, which BackupRestoreBatch models). Run again, it
\* reads every block again and merges every
\* head again (Restore::merge_head): the APPLIED guard applies nothing of a
\* head applied before, and the settle walk stops at a head marked merged, so
\* a frame the model skips (the skip check) is one whose every head the code
\* merges as a no-op, at a finer grain than this model's frame-entry check.
\* A refused run returns
\* its error and leaves its pending marks (Refuse). The governance sweep is
\* crates/database/db/src/merge/governance/sweep.rs sweep_unmerged_governed,
\* which reads the blockstore's get_unmerged and passes over a block
\* crates/database/db/src/backup/pending.rs awaits_import finds
\* (sweep_candidate), and dispatch.rs redrive_deferred, which forwards what
\* it merges (Sweep). A peer's offer is
\* crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs
\* handle_doc_sync_reply_with_expectation, which merges a block the node holds
\* unmerged and passes over a merged one, marks merged what it merges, and
\* through crates/database/db/src/merge/merge_handler/dispatch.rs
\* release_from_import takes a block its merge left unmerged from the import
\* (PeerOffer). An import takes its
\* turn as it starts and holds it until it ends
\* (crates/database/db/src/backup/car_import/run.rs import,
\* crates/database/db/src/backup/pending.rs ImportTurn::take; Resume, Stop);
\* the orphan sweep is crates/database/db/src/block/orphan_gc.rs
\* decide_orphans and decide_in, which read the turn, then whether an import
\* runs, leave a pending block while one does and delete any other expired
\* unowned block with its pending mark, in a transaction an import's turn
\* or a write of what it read makes run again (GcDecide, GcCommit). The
\* import tags a block it needs the node held unmerged in the transaction
\* that stores the others (Restore::flush; Store), and a peer's merge leaves
\* the tag while an import runs (crates/database/db/src/backup/pending.rs
\* release; PeerCheck, PeerRemember, and its release loop's ReleaseTake,
\* WriteStep, RefuseStep and PutBackStep). A
\* finished import records its trailer CID (car_import/record.rs record), and
\* a recorded backup is skipped whole (car_import/record.rs imported), the
\* reimport. Relationships are installed, never removed
\* (car_import/state.rs store_relationships): the code restores full backups
\* only and refuses an incremental one, so the removal of what a parent held
\* is #4116's.
\* The frames themselves are the compression cut of #4113, and the records are
\* the state records of defra.backup.car.format.records.
EXTENDS Naturals, Sequences

\* How the archive was cut into frames: two block frames, one of two blocks
\* and one of one, and a last frame that holds this backup's relationship
\* records and no blocks. Three blocks are enough to witness every bug the
\* model checks, and keep each config well under a minute.
Frames == << <<"b1", "b2">>, <<"b3">>, <<>> >>

\* The relationships this backup holds: r1. An incremental's state records are
\* the complete set as of its snapshot, not a change list, so this is every
\* relationship the covered documents have now.
This == {"r1"}

\* The relationships the backup's parent chain held: the full backup held r1
\* and r2, and the source revoked r2 before this incremental was written.
Parent == {"r1", "r2"}

\* A relationship granted on the importing node itself that no backup in the
\* chain holds. The import must leave it alone.
Local == {"L"}

\* The relationship the user grants again on the node after the first import:
\* r2, which that import removed because the chain no longer holds it.
Regranted == "r2"

\* Every relationship name the model talks about: the shape of dest and
\* granted, and the set the removal step is quantified over.
Relationships == This \cup Parent \cup Local

\* The block the node holds before the run: the history a later backup's
\* import stored for a document it purged, unmerged and pending, and never
\* applied here. It is this backup's first frame.
PlainHeld == {"b1"}

\* A block the node fetched from a peer before the run and never merged:
\* stored unmerged, with a to-merge mark that names no import. It is this
\* backup's first frame. Frame two's b3 is what the backup brings and the
\* node does not hold yet, so storing a new block is reachable.
PeerFetched == {"b2"}

\* A block a peer fetched for a document outside this backup: stored
\* unmerged with a to-merge mark, and pending because an import tagged it
\* while it ran. No head of this backup finalizes it, so its tag stays until
\* the last import ends and releases what a peer deferred while it ran.
PeerPending == {"p"}

CONSTANTS
  MergeGuard,          \* whether apply reads the APPLIED key (the apply guard)
  MarkRetry,           \* whether a missing merged mark is retried (#4114)
  SkipStored,          \* whether the skip check reads stored blocks (the bug)
  StoreMerged,         \* whether blocks are stored with the blockstore's merged mark (the bug)
  PendingGuard,        \* whether the sweep passes over a pending block (the guard)
  DropPendingOnRefusal,\* whether a refusal clears the pending marks (the bug)
  SkipIgnoresRecords,  \* whether the skip check ignores the frame's records (the bug)
  WalkDone,            \* whether the entry may walk a frame already durable (the bug)
  Reconcile,           \* whether the import removes what its parent held (the guard; FALSE is insert-only)
  SkipNeedsRemoval,    \* whether the skip check asks that the removals are done (FALSE is the bug)
  KeepLocal,           \* whether a removal is limited to Parent \ This (FALSE removes local grants, the bug)
  RecordedCheck,       \* whether a recorded trailer CID makes a reimport a no-op (FALSE is the bug)
  GcPendingGuard,      \* whether the orphan sweep leaves a pending block while an import runs (the guard)
  PendingInMark,       \* whether the pending mark is the to-merge mark, gone with it (FALSE: a key of its own, the bug)
  ReleaseGuard,        \* whether a peer's deferred merge leaves the import's tag while an import runs (the guard)
  RetagHeld,           \* whether the import tags a block it needs that the node held unmerged (the guard)
  TurnGuard,           \* whether an orphan sweep decision an import's turn overtook runs again (the guard)
  ReleaseAtEnd,        \* whether an import that ends releases what a peer deferred while it ran (the guard)
  PeerRecheck,         \* whether a release that remembered goes on to release what it remembered (the guard)
  PeerRecheckAwait,    \* whether a release whose write was refused goes on to release after the put-back (the guard)
  GcRuns,              \* whether the orphan sweep runs: GREEN checks it in one config, the rest in another
  PeerOffers,          \* whether a peer offers the source's history: off where the orphan sweep is checked
  MaxCrashes           \* how often the node may crash; a bound, so the run can finish

\* The counter is clipped here; a block applied more than once already breaks
\* INV_ExactlyOnce, so the clip never hides a violation.
MaxApplies == 2

\* How many times the import can be started: the first run and one reimport.
\* Bounding it keeps the property about a finite number of invocations.
MaxInvocations == 2

\* A bound that is a number, so the crash count has a shape.
ASSUME MaxCrashes \in Nat

\* The blocks of frame i, as a set (the frame itself is ordered for the walk).
FrameSet(i) == {Frames[i][j] : j \in 1..Len(Frames[i])}

\* The relationship records of frame i: the last frame holds this backup's
\* relationships, the block frames hold none.
FrameRecords(i) == IF i = Len(Frames) THEN This ELSE {}

\* The relationships an import must remove while it processes frame i: those
\* its parent chain held and this backup does not, in the last frame, the one
\* for relationship records. The frame is picked by its position, not by
\* whether it holds records: a backup whose documents have no relationship
\* left (This empty) must still remove every one its parent held. With
\* KeepLocal (the guard) that is Parent \ This; without it (the bug) the
\* removal drops everything dest has that this backup does not hold, the
\* local grant too.
FrameDrop(i) ==
  IF i # Len(Frames)
    THEN {}
    ELSE IF KeepLocal THEN Parent \ This ELSE Relationships \ This

\* Every block the archive holds: the two block frames' contents (the record
\* frame holds none, so it adds nothing). Init leaves b3 out of stored, so
\* Store must put it in; only then can it be visited and finalized.
Blocks == FrameSet(1) \cup FrameSet(2) \cup FrameSet(3)

\* Every block the model's stored state may hold: the archive's and the
\* peer-pending one outside it.
Domain == Blocks \cup PeerPending

\* Every record the archive holds: the relationships whose installation and
\* removal are effects of the run.
Records == This

\* No block waiting to be finalized: the in-flight position before any visit.
Nobody == "none"

\* Where the restorer is: the frame it works on (Len(Frames) + 1 once the run
\* finished), the index of the next block of that frame to visit, the block it
\* visited and has not yet finalized, whether this invocation started with
\* durable state from an earlier one, which invocation this is, the blocks
\* stored, the blocks whose delta and APPLIED key committed, the blocks with
\* the blockstore's merged mark, the blocks with a pending mark, the
\* destination's relationship set, the relationships the user granted since
\* the first import, how many times each block's delta was applied, whether a
\* durable frame was walked, whether the second invocation changed anything,
\* whether the sweep forwarded a stored block, the blocks a peer offered, and
\* how often the node crashed or refused the run.
VARIABLES
  pos,        \* the frame the restorer is on, Len(Frames) + 1 when finished
  at,         \* the index of the next block of that frame to visit
  pending,    \* the block visited and not yet finalized, or Nobody
  rerun,      \* this invocation started with durable state from an earlier one
  invocations,\* 1 for the first run, 2 for the one reimport
  stored,     \* the blocks in the blockstore, merged or not
  applied,    \* the blocks whose delta and APPLIED key committed
  finalized,  \* the blocks with the blockstore's merged mark
  pendingKeys,\* the blocks with an import's pending mark
  dest,       \* the relationships the destination holds
  granted,    \* the relationships the user granted on the node after the import
  count,      \* count[b]: how many times block b's counter delta was applied
  rewalked,   \* a frame whose effects were all durable was walked (the bug's mark)
  changed,    \* the second invocation made a durable change
  forwarded,  \* the sweep forwarded a block the import stored
  offered,    \* the blocks a peer offered the node
  crashes,    \* how often the node crashed or refused the run so far
  running,    \* the import runs: it holds its turn until it crashes or is refused
  lost,       \* the orphan sweep deleted a block a running import needs
  needed,     \* the blocks this run stored or tagged and needs until it merges them
  deferred,   \* the blocks a peer sent whose merge was deferred, left unmerged
  gcRead,     \* the block an open orphan sweep decision will delete, or Nobody
  gcTagged,   \* whether that block was pending when the decision read it
  gcStale,    \* an import took its turn since the decision read the turn
  held,       \* the blocks a peer deferred while an import ran, remembered to release
  taken,      \* the block a release's loop took, in flight in its write, or Nobody
  checking,   \* the block a peer's deferral is in flight for: checked, not yet remembered
  recheck,    \* whether a release's loop has a pass to make: after a remember, or a refusal
  inflight,   \* whether a release's write is in flight for what it took
  refused,    \* whether that write refused and the list is still to go back
  stuck       \* an import ended and left a block a peer deferred tagged as its own

\* Every variable, for the clauses that keep them unchanged.
vars == <<pos, at, pending, rerun, invocations, stored, applied, finalized,
          pendingKeys, dest, granted, count, rewalked, changed, forwarded,
          offered, crashes, running, lost, needed, deferred, gcRead, gcTagged,
          gcStale, held, taken, checking, recheck, inflight, refused, stuck>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ pos \in 1..Len(Frames) + 1
  /\ at \in 1..3
  /\ pending \in Blocks \cup {Nobody}
  /\ pending = Nobody \/ pending \in applied  \* a visit always applied or found its key
  /\ rerun \in BOOLEAN
  /\ invocations \in 1..MaxInvocations
  /\ stored \subseteq Domain
  /\ applied \subseteq stored
  /\ finalized \subseteq stored
  /\ pendingKeys \subseteq stored
  /\ dest \subseteq Relationships
  /\ granted \subseteq Relationships
  /\ count \in [Domain -> 0..MaxApplies]
  /\ rewalked \in BOOLEAN
  /\ changed \in BOOLEAN
  /\ forwarded \in BOOLEAN
  /\ offered \subseteq Blocks
  /\ crashes \in 0..MaxCrashes
  /\ running \in BOOLEAN
  /\ lost \in BOOLEAN
  /\ needed \subseteq Blocks
  /\ deferred \subseteq Domain
  /\ gcRead \in Blocks \cup {Nobody}
  /\ gcTagged \in BOOLEAN
  /\ gcStale \in BOOLEAN
  /\ held \subseteq deferred
  /\ taken \in Domain \cup {Nobody}
  /\ taken = Nobody \/ taken \in deferred
  /\ taken = Nobody \/ taken \notin held
  /\ inflight => taken # Nobody
  \* A release's taken block and its write's in-flight or refused state go
  \* together: one is taken exactly while a step still holds it. A sanity
  \* check of the model's shape, not a property of the code.
  /\ (taken # Nobody) <=> (inflight \/ refused)
  /\ checking \in Domain \cup {Nobody}
  /\ checking = Nobody \/ checking \in deferred
  /\ recheck \in BOOLEAN
  /\ inflight \in BOOLEAN
  /\ refused \in BOOLEAN
  /\ stuck \in BOOLEAN

\* The frame's blocks all have the blockstore's merged mark.
FrameMarksDone(i) == FrameSet(i) \subseteq finalized

\* The frame's relationship work is done: every relationship the backup holds
\* is in dest, and every relationship the frame must drop is gone. That is the
\* rule the requirements state - This \subseteq dest and (Parent \ This) \cap
\* dest empty - and it is what the import's own advance waits for. Without the
\* removal (the bug) there is nothing to wait for, so the restorer calls the
\* frame done with the revoked relationship still in dest.
FrameRecordsDone(i) ==
  /\ FrameRecords(i) \subseteq dest
  /\ (Reconcile => FrameDrop(i) \cap dest = {})

\* The frame's effects are all durable: every block finalized and its
\* relationships reconciled. This is what the restorer's own advance waits
\* for, and it is what a re-run's skip check asks, correctly.
FrameDone(i) == FrameMarksDone(i) /\ FrameRecordsDone(i)

\* The record part of a re-run's skip check: the frame's relationship work is
\* done. With SkipNeedsRemoval (the guard) the check asks the whole rule above,
\* removals included; without it (the bug) it asks only that the relationships
\* the frame holds are in dest, so the record frame looks done before the
\* relationship it must remove is gone.
SkipRecordsDone(i) ==
  IF SkipNeedsRemoval THEN FrameRecordsDone(i) ELSE FrameRecords(i) \subseteq dest

\* Whether a re-run may skip frame i: its effects are durable. With SkipStored
\* (the bug) the check asks the blockstore whether the blocks are there
\* instead of whether they are marked merged, so a frame the crash caught
\* before its walk looks done; with SkipIgnoresRecords (the bug) the check leaves the records out, so the
\* record frame looks done before its relationships are reconciled.
FrameSkippable(i) ==
  /\ FrameSet(i) \subseteq (IF SkipStored THEN stored ELSE finalized)
  /\ (SkipIgnoresRecords \/ SkipRecordsDone(i))

\* Whether visiting block b writes its counter delta: it does unless the
\* APPLIED key is already there and the guard reads it.
Applies(b) == ~(b \in applied /\ MergeGuard)

\* Whether a durable effect taken now belongs to the reimport: only the second
\* invocation can change what the first one finished with.
OnReimport == invocations = MaxInvocations

\* A fresh run of this backup on a node that already imported its parent: frame
\* one, its first block, nothing in flight, only the purged history stored,
\* unmerged and pending (merged under StoreMerged, the bug), no delta
\* applied, the destination holding what the parent installed and the node's
\* own grant, the user having granted nothing since, a counter at zero, no
\* rewalk, no reimport change, nothing forwarded or offered, one invocation,
\* no crash.
Init ==
  /\ pos = 1
  /\ at = 1
  /\ pending = Nobody
  /\ rerun = FALSE
  /\ invocations = 1
  /\ stored = PlainHeld \cup PeerFetched \cup PeerPending  \* b3 is brought by the backup, not yet stored
  /\ applied = {}
  /\ finalized = IF StoreMerged THEN PlainHeld ELSE {}
  /\ pendingKeys = PlainHeld \cup PeerPending
  /\ dest = Parent \cup Local
  /\ granted = {}
  /\ count = [b \in Domain |-> 0]
  /\ rewalked = FALSE
  /\ changed = FALSE
  /\ forwarded = FALSE
  /\ offered = {}
  /\ crashes = 0
  /\ running = TRUE
  /\ lost = FALSE
  /\ needed = {}
  /\ deferred = {}
  /\ gcRead = Nobody
  /\ gcTagged = FALSE
  /\ gcStale = FALSE
  /\ held = {}
  /\ taken = Nobody
  /\ checking = Nobody
  /\ recheck = FALSE
  /\ inflight = FALSE
  /\ refused = FALSE
  /\ stuck = FALSE

\* The restorer stores its frame's blocks. A block already stored is left as
\* it is (a put is idempotent, so a merged mark is never cleared). The frame
\* entry decides once: on a re-run a frame the skip would skip is not stored
\* either, unless WalkDone (the bug) walks it.
Store ==
  /\ pos <= Len(Frames)
  /\ \/ ~rerun                              \* a first run stores every frame
     \/ ~FrameSkippable(pos)                 \* the frame has work left
     \/ WalkDone                              \* the bug: walk a durable frame
  /\ stored' = stored \cup FrameSet(pos)
  \* A block the node did not hold gets a pending mark, written with the
  \* block, so no block of the import waits unmerged without one; with
  \* RetagHeld (the guard) so does one the node held unmerged untagged, a
  \* peer's fetch, since the run needs it as much.
  /\ pendingKeys' = pendingKeys \cup (FrameSet(pos) \ stored)
                     \cup (IF RetagHeld THEN (FrameSet(pos) \cap stored) \ finalized
                                         ELSE {})
  \* The run needs every block of its frame not yet merged until it merges it.
  /\ needed' = needed \cup (FrameSet(pos) \ finalized)
  \* Without StoreMerged (the guard) a block first stored here waits unmerged
  \* until it is finalized; with it (the bug) it goes in merged, unapplied.
  /\ finalized' = IF StoreMerged THEN finalized \cup (FrameSet(pos) \ stored)
                                  ELSE finalized
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, applied, dest, granted,
                 count, rewalked, changed, crashes, forwarded, offered,
                 inflight, taken, refused>>

\* The restorer visits the next block of its frame: it applies the block's
\* counter delta and claims its APPLIED key, in one step, unless the key is
\* already claimed and the guard reads it. A block already applied is visited
\* all the same - it is left in flight so it can be finalized - and its delta
\* is left alone. Without the guard (the bug) the delta is applied again.
\* A visit may not start a frame the skip would skip: at a frame's first block
\* on a re-run, a frame whose effects are all durable is only ever skipped,
\* unless WalkDone (the bug) lets the walk start on it.
ApplyAt ==
  /\ pos <= Len(Frames)                      \* the run has a frame to work on
  /\ at <= Len(Frames[pos])                  \* and a block of it left to visit
  /\ pending = Nobody                        \* the last visit was finalized
  /\ \/ at > 1                               \* mid-frame: always a walk
     \/ ~rerun                               \* a first run walks every frame
     \/ ~FrameSkippable(pos)                 \* the frame has work left
     \/ WalkDone                              \* the bug: walk a durable frame
  /\ LET b == Frames[pos][at] IN
     /\ b \in stored                         \* the block was stored
     /\ IF Applies(b)
          THEN \* Write the delta and claim the key, one transaction.
               /\ count[b] < MaxApplies      \* the clip, not a bound on the model
               /\ count' = [count EXCEPT ![b] = @ + 1]
               /\ applied' = applied \cup {b}
          ELSE \* The APPLIED key is already claimed: apply nothing.
               UNCHANGED <<applied, count>>
     /\ pending' = b                         \* left for the finalize step
     /\ at' = at + 1
     \* A visit at a re-run's first block of a frame whose effects are all
     \* durable is exactly the walk a skip should have replaced. A first run
     \* walks every frame, one a peer's history completed included.
     /\ rewalked' = (rewalked \/ (at = 1 /\ rerun /\ FrameDone(pos)))
     \* An apply the reimport makes would change what the first run left.
     /\ changed' = (changed \/ (OnReimport /\ Applies(b)))
  /\ UNCHANGED <<pos, stored, finalized, dest, granted, rerun, invocations,
                 crashes, pendingKeys, forwarded, offered, inflight, taken,
                 refused>>

\* The transaction has committed: the restorer sets the visited block's
\* blockstore merged mark and clears its pending mark, in one write. This is
\* the step a crash can come between.
FinalizeAt ==
  /\ pos <= Len(Frames)
  /\ pending # Nobody                        \* a visited block is waiting
  /\ finalized' = finalized \cup {pending}   \* its merged mark is set
  /\ pendingKeys' = pendingKeys \ {pending}  \* and its pending mark cleared
  /\ pending' = Nobody
  \* A finalize the reimport makes would change what the first run left, even
  \* a second mark on a block it already marked: the reimport is meant to
  \* finalize nothing.
  /\ changed' = (changed \/ OnReimport)
  /\ UNCHANGED <<pos, at, stored, applied, dest, granted, rerun, invocations,
                 count, rewalked, crashes, forwarded, offered, inflight,
                 taken, refused>>

\* The merged mark's write fails. This is not a crash: mark_batch_as_merged
\* returns an error, the callback logs it and returns, and the run goes on. The
\* block keeps its delta and its APPLIED key; only its mark is missing, so a
\* retry before the frame is left can set it.
FinalizeLost ==
  /\ pos <= Len(Frames)
  /\ pending # Nobody                        \* a visited block was waiting
  /\ pending' = Nobody                       \* the write failed; the run moves on
  /\ UNCHANGED <<pos, at, finalized, stored, applied, dest, granted, rerun,
                 invocations, count, rewalked, changed, crashes, pendingKeys,
                 forwarded, offered, inflight, taken, refused>>

\* Before leaving a frame, the restorer re-reads the frame's merged marks and
\* retries one that is missing. The retry only sets the mark: it never applies
\* the delta again, because the block's APPLIED key is what made it durable in
\* the first place. Without the retry (the bug) nothing ever sets the mark.
RetryMarks(b) ==
  /\ MarkRetry
  /\ pos <= Len(Frames)
  /\ pending = Nobody                        \* nothing is in flight
  /\ at > Len(Frames[pos])                   \* the frame's blocks were walked
  /\ b \in FrameSet(pos) \ finalized         \* this block's mark is missing
  /\ b \in applied                           \* its delta committed, so no re-apply
  /\ finalized' = finalized \cup {b}         \* only the mark is set
  /\ pendingKeys' = pendingKeys \ {b}        \* and the pending mark cleared
  /\ changed' = (changed \/ OnReimport)      \* a mark set on the reimport is a change
  /\ UNCHANGED <<pos, at, pending, stored, applied, dest, granted, rerun,
                 invocations, count, rewalked, crashes, forwarded, offered,
                 inflight, taken, refused>>

\* The frame's relationships are reconciled once its blocks are walked: every
\* relationship the backup holds that dest lacks is installed. A relationship
\* is a tuple: installing one that is already there changes nothing, which is
\* why this step is only needed for a tuple that is missing.
InstallRecord(r) ==
  /\ pos <= Len(Frames)
  /\ pending = Nobody                        \* the last visit was finalized
  /\ at > Len(Frames[pos])                   \* the frame's blocks were walked
  /\ r \in FrameRecords(pos)                 \* a record of this frame
  /\ r \notin dest                           \* whose tuple is not there yet
  /\ dest' = dest \cup {r}                   \* the install is a set insert
  /\ changed' = (changed \/ OnReimport)      \* an install on the reimport is a change
  /\ UNCHANGED <<pos, at, pending, stored, applied, finalized, granted, rerun,
                 invocations, count, rewalked, crashes, pendingKeys,
                 forwarded, offered, inflight, taken,
                 refused>>

\* The frame's relationships are reconciled once its blocks are walked: every
\* relationship this frame must drop - one its parent chain held and the
\* backup does not, revoked at the source since the parent - is removed from
\* dest. Without Reconcile (the bug) nothing ever removes one; with KeepLocal
\* false (the bug) the candidates are everything dest holds that the backup
\* does not, so the removal reaches a local grant. A relationship is a tuple:
\* removing one that is already gone changes nothing, which is why this step
\* is only needed for a tuple that is there.
RemoveRevoked(r) ==
  /\ Reconcile                               \* the removal is implemented
  /\ pos <= Len(Frames)
  /\ pending = Nobody                        \* the last visit was finalized
  /\ at > Len(Frames[pos])                   \* the frame's blocks were walked
  /\ r \in FrameDrop(pos)                    \* a relationship this frame must drop
  /\ r \in dest                              \* which the destination still holds
  /\ dest' = dest \ {r}                      \* the removal is a set delete
  /\ changed' = (changed \/ OnReimport)      \* a removal on the reimport is a change
  /\ UNCHANGED <<pos, at, pending, stored, applied, finalized, granted, rerun,
                 invocations, count, rewalked, crashes, pendingKeys,
                 forwarded, offered, inflight, taken,
                 refused>>

\* On a re-run, a frame whose effects are all durable is skipped: it is not
\* stored, walked or finalized, and the cursor moves to the next frame. With
\* SkipStored, SkipIgnoresRecords or SkipNeedsRemoval (the bugs) the check
\* can call a frame done that still has work, and the skip loses that work.
SkipFrame ==
  /\ pos <= Len(Frames)
  /\ rerun                                   \* only a re-run skips
  /\ at = 1                                  \* at the frame's entry, once
  /\ pending = Nobody                        \* nothing is in flight
  /\ FrameSkippable(pos)                     \* every effect is durable
  /\ pos' = pos + 1                          \* the whole frame is skipped
  /\ at' = 1
  /\ UNCHANGED <<pending, stored, applied, finalized, dest, granted, count,
                 rewalked, changed, rerun, invocations, crashes, pendingKeys,
                 forwarded, offered, inflight, taken, refused>>

\* The restorer moves on once it has walked its whole frame, finalized its last
\* block, retried every missing mark, and reconciled its relationships.
Advance ==
  /\ pos <= Len(Frames)
  /\ at > Len(Frames[pos])                   \* every block of the frame was visited
  /\ pending = Nobody                        \* and the last one finalized
  /\ FrameDone(pos)                          \* no missing mark, no unreconciled relationship
  /\ pos' = pos + 1
  /\ at' = 1
  /\ UNCHANGED <<pending, stored, applied, finalized, dest, granted, count,
                 rewalked, changed, rerun, invocations, crashes, pendingKeys,
                 forwarded, offered, inflight, taken, refused>>

\* The node crashes. The re-run starts at frame one; what committed - the
\* stored blocks, the applied blocks with their deltas and keys, the finalized
\* blocks with their marks, the relationships installed and removed, the
\* counts and the crash count - stays. The visited block that had not been
\* finalized is lost, so the re-run visits it again.
Crash ==
  /\ pos <= Len(Frames)                     \* a finished run has nothing to crash in
  /\ crashes < MaxCrashes                   \* bounded, so the run can finish
  /\ crashes' = crashes + 1
  /\ rerun' = TRUE                          \* the next attempt starts on durable state
  /\ pos' = 1
  /\ at' = 1
  /\ pending' = Nobody                      \* in-flight work is lost
  /\ UNCHANGED <<stored, applied, finalized, pendingKeys, dest, granted,
                 count, rewalked, changed, invocations, forwarded, offered,
                 taken, inflight, stuck, refused>>

\* The import is refused part way - a damaged block, a head a check refuses,
\* a file cut short - and is run again later, from frame one, on what it
\* left. It shares the crash bound. The run returns its error and leaves the
\* pending marks of what it stored and did not merge; with
\* DropPendingOnRefusal (the bug) it clears them on the way out. Its end
\* releases the blocks a peer deferred while it ran (ReleaseAtEnd): their
\* tags go, so the governance sweep takes them up. Without it (the bug) they
\* stay the import's though no import runs to merge them.
Refuse ==
  /\ pos <= Len(Frames)                     \* only a running import is refused
  /\ crashes < MaxCrashes                   \* bounded with the crashes
  /\ crashes' = crashes + 1
  /\ rerun' = TRUE                          \* the next attempt starts on durable state
  /\ pos' = 1
  /\ at' = 1
  /\ pending' = Nobody                      \* in-flight work is lost
  /\ pendingKeys' = (IF DropPendingOnRefusal THEN {} ELSE pendingKeys)  \* the marks it leaves
                    \ (IF ReleaseAtEnd THEN held ELSE {})            \* less what a peer deferred
  \* A block a peer deferred that is still tagged once the import ended is
  \* the import's for good: the bug's mark.
  /\ stuck' = (stuck \/ held \cap pendingKeys' # {})
  /\ UNCHANGED <<stored, applied, finalized, dest, granted, count, rewalked,
                 changed, invocations, forwarded, offered, inflight, taken,
                 refused>>

\* The node's governance sweep, which runs beside the import whenever it
\* likes, takes a block from the blockstore's unmerged set, merges it as a
\* peer's and forwards it to the node's peers. With PendingGuard it passes
\* over a block with a pending mark: a block the import stored is the
\* import's alone, and forwarding one is the leak.
Sweep ==
  /\ \E b \in stored \ finalized :           \* a stored block waits unmerged
       /\ ~(PendingGuard /\ b \in pendingKeys) \* and is not the import's
       \* The sweep merges and forwards it: the leak, unless a peer sent the
       \* node that block too.
       /\ forwarded' = (forwarded \/ (b \in Blocks /\ b \notin PeerFetched \cup offered \cup deferred))
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, pendingKeys, dest, granted, count, rewalked,
                 changed, crashes, offered, inflight, taken, refused>>

\* A peer that holds the source's history offers the node block b, once:
\* the node passes over a block it marks merged, as peer-to-peer sync does;
\* any other it stores, merges - applying its delta unless its APPLIED key
\* is claimed - and marks merged. It may come at any time, after a refusal
\* or a crash included. The pending mark is the block's to-merge mark, so
\* marking it merged removes it; with PendingInMark FALSE (the bug) it is a
\* key of its own that only the import clears, and it outlives the merge.
\* A peer's merge that leaves the block unmerged (a deferred verdict)
\* clears it too in the code, so the governance sweep takes the block up;
\* the model's peer always merges.
PeerOffer(b) ==
  /\ PeerOffers                             \* this config has a peer offering
  /\ b \notin offered                       \* each block is offered once
  /\ offered' = offered \cup {b}
  /\ IF b \in finalized
       THEN \* Marked merged: the node takes nothing.
            UNCHANGED <<stored, applied, finalized, count, pendingKeys>>
       ELSE \* Unmerged or missing: stored, applied once, marked merged.
            /\ stored' = stored \cup {b}
            /\ finalized' = finalized \cup {b}
            /\ pendingKeys' = IF PendingInMark THEN pendingKeys \ {b}
                                               ELSE pendingKeys
            /\ IF Applies(b)
                 THEN /\ count[b] < MaxApplies  \* the clip
                      /\ count' = [count EXCEPT ![b] = @ + 1]
                      /\ applied' = applied \cup {b}
                 ELSE UNCHANGED <<applied, count>>
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, dest, granted,
                 rewalked, changed, forwarded, crashes, inflight,
                 taken, refused>>

\* The user grants r2 on the restored node again, after the first import
\* finished and before the reimport: the source had revoked it, so the import
\* removed it, and the node's user may grant it afresh. It is the node's own
\* grant, not the import's change, so it does not set changed.
UserRegrant ==
  /\ pos = Len(Frames) + 1                  \* the first import finished
  /\ invocations = 1                        \* and was never run again
  /\ Regranted \notin dest                  \* the import removed it
  /\ dest' = dest \cup {Regranted}          \* the user's grant is a set insert
  /\ granted' = granted \cup {Regranted}    \* remembered as the node's, not the archive's
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, count, rewalked, changed, crashes, pendingKeys,
                 forwarded, offered, inflight, taken, refused>>

\* The import is run again after it completed. The node recorded its backup's
\* trailer CID, so with RecordedCheck nothing starts and nothing changes: no
\* frame is stored, walked, skipped or reconciled, and the re-granted r2 stays.
\* Without the check (the bug) it starts over at frame one on the durable
\* state the first run left and reconciles again - which finds r2 in dest, no
\* longer held by the chain, and removes it. Only one reimport is modelled.
Reimport ==
  /\ pos = Len(Frames) + 1                  \* the first invocation finished
  /\ invocations = 1                        \* and was never run again
  /\ invocations' = 2
  /\ IF RecordedCheck
       THEN \* The recorded trailer CID makes this a no-op: nothing starts.
            UNCHANGED <<pos, at, pending, rerun, running>>
       ELSE \* The bug: a re-run from frame one on the durable state.
            /\ pos' = 1
            /\ at' = 1
            /\ pending' = Nobody
            /\ rerun' = TRUE
            /\ running' = TRUE
  /\ UNCHANGED <<stored, applied, finalized, dest, granted, count, rewalked,
                 changed, crashes, pendingKeys, forwarded, offered, inflight,
                 taken, refused>>

\* Nothing is left to do: the run finished. Its success ends the import's
\* turn like a refusal does (ImportTurn::end runs after both outcomes).
\* With ReleaseAtEnd the blocks a peer deferred while it ran lose their tags,
\* including a peer-pending block outside this backup that no head here
\* finalizes; without it (the bug) it stays the import's and is stuck once
\* no import runs, exactly as on the refusal path.
Done ==
  /\ running
  /\ pos = Len(Frames) + 1
  /\ running' = FALSE
  /\ held' = {}
  /\ pendingKeys' = pendingKeys \ (IF ReleaseAtEnd THEN held ELSE {})
  /\ stuck' = (stuck \/ held \cap pendingKeys' # {})
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, dest, granted, count, rewalked, changed,
                 forwarded, offered, crashes, lost, needed, deferred, gcRead,
                 gcTagged, gcStale, taken, checking, recheck, inflight,
                 refused>>

\* An import runs while it holds its turn: from its start until a crash, a
\* refusal or a successful finish stops it, and again once it is run again.
Importing == running /\ pos <= Len(Frames)

\* A step of the running import, which leaves its turn, what it needs and
\* the orphan sweep as they are.
Run(A) == running /\ A /\ UNCHANGED <<running, lost, needed, deferred, gcRead, gcTagged, gcStale,
                 held, taken, checking, recheck, inflight, stuck, refused>>

\* The import stores its frame, and from then on needs its blocks.
RunStore == running /\ Store /\ UNCHANGED <<running, lost, deferred, gcRead, gcTagged, gcStale, held,
                 taken, checking, recheck, inflight, stuck, refused>>

\* A crash or a refusal: the run stops, and with it its turn; it needs
\* nothing until it runs again, and the node holds no list of what a peer
\* deferred (a refusal released it, a crash forgot it).
Stop(A) == running /\ A /\ running' = FALSE /\ needed' = {} /\ held' = {}
           /\ recheck' = FALSE
           /\ UNCHANGED <<lost, deferred, gcRead, gcTagged, gcStale, taken,
                           inflight, refused, checking>>

\* A step of someone else's - the user, a peer, the governance sweep, a run
\* of the import again - which leaves the turn and the orphan sweep as they are.
Aside(A) == A /\ UNCHANGED <<running, lost, needed, deferred, gcRead, gcTagged, gcStale,
                 held, taken, checking, recheck, inflight, stuck,
                 refused>>

\* The import stopped is run again from frame one, on what it left. It takes
\* its turn, writing the key an open orphan sweep decision read.
Resume ==
  /\ ~running
  /\ pos <= Len(Frames)                  \* a finished run is not resumed; a reimport is
  /\ running' = TRUE
  /\ gcStale' = TRUE
  /\ checking' = Nobody                    \* a stopped peer's deferral is gone
  /\ recheck' = FALSE
  /\ held' = {}
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, pendingKeys, dest, granted, count, rewalked,
                 changed, forwarded, offered, crashes, lost, needed, deferred,
                 gcRead, gcTagged, stuck, refused, taken, inflight>>

\* A peer sends block b, which the node holds unmerged, and its merge is
\* deferred: b stays unmerged, and the peer's merge hands it over from the
\* import, its tag dropped, so the governance sweep takes it up. With
\* ReleaseGuard it leaves the tag while an import runs, which may need b;
\* without it (the bug) a running import's block loses its tag, and the
\* orphan sweep may delete it. A block it leaves tagged the node remembers,
\* in two steps (PeerCheck, then PeerRemember): the check reads whether an
\* import runs before the write, and the last import's end may run and take
\* an empty list in between, so the release goes on to its loop
\* (ReleaseTake) and releases what it remembered. The list's bound and its
\* eviction, which leaves a dropped block to a peer's resend, are not
\* modelled, nor is the list's holding more than one block in flight: a
\* release takes one at a time.
\*
\* The check leaves the block's tag while an import runs (ReleaseGuard) and
\* remembers it; with none running it drops the tag.
PeerCheck(b) ==
  /\ b \in pendingKeys                      \* the release only reads pending blocks
  /\ b \notin deferred                      \* each block is deferred once
  /\ checking = Nobody
  /\ deferred' = deferred \cup {b}
  /\ IF ReleaseGuard /\ running
       THEN /\ pendingKeys' = pendingKeys      \* the import keeps its tag
            /\ checking' = b
       ELSE /\ pendingKeys' = pendingKeys \ {b} \* b is the peer's now
            /\ checking' = Nobody               \* nothing is left to remember
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, dest, granted, count, rewalked, changed,
                 forwarded, offered, crashes, running, lost, needed, gcRead,
                 gcTagged, gcStale, held, taken, recheck, inflight, refused,
                 stuck>>

\* The peer's deferral is remembered: the block is held for the last import
\* to end, and the release goes on to its loop (recheck). Without that
\* (PeerRecheck FALSE, the bug) it returns: the last import's end may have
\* taken an empty list in the gap since the check, and the block is held,
\* tagged, with no end to come.
PeerRemember ==
  /\ checking # Nobody
  /\ held' = held \cup (IF checking \in pendingKeys THEN {checking} ELSE {})
  /\ checking' = Nobody
  /\ recheck' = PeerRecheck
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, pendingKeys, dest, granted, count, rewalked,
                 changed, forwarded, offered, crashes, running, lost, needed,
                 deferred, gcRead, gcTagged, gcStale, taken, inflight,
                 refused, stuck>>

\* A pass of the release's loop takes the list to write it. With an import
\* running the loop returns instead, and the list stays for its end; with
\* the list empty it returns too.
ReleaseTake ==
  /\ ~inflight
  /\ ~refused
  /\ recheck
  /\ IF running \/ held = {}
       THEN /\ recheck' = FALSE             \* back for an end, or done
            /\ taken' = taken
            /\ held' = held
            /\ inflight' = FALSE
       ELSE \E b \in held :                 \* the loop took one of them
            /\ taken' = b
            /\ held' = held \ {b}
            /\ recheck' = FALSE
            /\ inflight' = TRUE
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, pendingKeys, dest, granted, count, rewalked,
                 changed, forwarded, offered, crashes, running, lost, needed,
                 deferred, gcRead, gcTagged, gcStale, checking, refused,
                 stuck>>

\* The write found no import running and commits: the tags go, the blocks
\* are the peer's, and the governance sweep takes them up. The loop goes on
\* to its next pass.
WriteStep ==
  /\ inflight
  /\ ~running
  /\ inflight' = FALSE
  /\ pendingKeys' = pendingKeys \ {taken}
  /\ taken' = Nobody
  /\ recheck' = TRUE
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, dest, granted, count, rewalked, changed,
                 forwarded, offered, crashes, running, lost, needed, deferred,
                 gcRead, gcTagged, gcStale, held, checking, refused, stuck>>

\* An import began under the write: it writes nothing, and the list it took
\* is to go back - in a later step, so the import can end before it does.
\* Without PeerRecheckAwait (the fix of release_left's return) the release
\* returns instead of re-checking after the put-back.
RefuseStep ==
  /\ inflight
  /\ running
  /\ inflight' = FALSE
  /\ refused' = TRUE
    /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, pendingKeys, dest, granted, count, rewalked,
                 changed, forwarded, offered, crashes, running, lost, needed,
                 deferred, gcRead, gcTagged, gcStale, held, taken, checking,
                 recheck, stuck>>

\* The refused list goes back. With PeerRecheckAwait the release re-checks
\* it and takes it again once no import runs; without it nothing does, and
\* if the import that refused the write has ended no end is left to release
\* the block - the bug of release_left's return.
PutBackStep ==
  /\ refused
  /\ refused' = FALSE
  /\ held' = held \cup {taken}
  /\ taken' = Nobody
  /\ recheck' = PeerRecheckAwait
    /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, pendingKeys, dest, granted, count, rewalked,
                 changed, forwarded, offered, crashes, running, lost, needed,
                 deferred, gcRead, gcTagged, gcStale, checking, inflight,
                 stuck>>

\* The orphan sweep opens a decision on block b: stored, never merged, owned
\* by no document (a block whose delta is applied is owned), past its TTL.
\* It reads the import's turn, then whether an import runs: with
\* GcPendingGuard it leaves a pending block while one does. It decides to
\* delete b, and remembers whether b was pending.
GcDecide(b) ==
  /\ GcRuns                                 \* this config runs the orphan sweep
  /\ gcRead = Nobody
  /\ b \in stored \ finalized                 \* waits unmerged
  /\ b \notin applied                         \* and no document owns it
  /\ ~(GcPendingGuard /\ Importing /\ b \in pendingKeys)
  /\ gcRead' = b
  /\ gcTagged' = (b \in pendingKeys)
  /\ gcStale' = FALSE
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, pendingKeys, dest, granted, count, rewalked,
                 changed, forwarded, offered, crashes, running, lost, needed,
                 deferred, held, checking, recheck, stuck, inflight,
                 taken, refused>>

\* The decision commits. It conflicts, and is dropped to run again, when
\* what it read changed: the block merged, owned, gone or its mark
\* rewritten (tagged or untagged), or - with TurnGuard - an import took its
\* turn since. Otherwise the block goes, with its pending mark. Without
\* TurnGuard (the bug) a decision that read no import running deletes a
\* block the import, started since, found tagged and so left as it was, and
\* needs: that import loses history, and a large one, running longer than
\* the sweep's TTL, would never finish.
GcCommit ==
  /\ gcRead # Nobody
  /\ gcRead' = Nobody
  /\ IF \/ gcRead \notin stored \ finalized
        \/ gcRead \in applied
        \/ gcTagged # (gcRead \in pendingKeys)
        \/ TurnGuard /\ gcStale
       THEN UNCHANGED <<stored, pendingKeys, lost>>
       ELSE /\ stored' = stored \ {gcRead}           \* the block goes
            /\ pendingKeys' = pendingKeys \ {gcRead} \* with its pending mark
            /\ lost' = (lost \/ (Importing /\ gcRead \in needed))
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, applied, finalized,
                 dest, granted, count, rewalked, changed, forwarded, offered,
                 crashes, running, needed, deferred, gcTagged, gcStale, held,
                 checking, recheck, stuck, inflight, taken, refused>>

\* One step at a time: store, visit a block, finalize it or lose its mark,
\* retry a missing mark, install or remove a relationship, skip a durable
\* frame, advance, crash, be refused, run again, grant a relationship again,
\* run the import again, let the governance sweep forward a block waiting
\* unmerged, take a peer's offer of a block or defer it, or let the orphan
\* sweep decide on a block and commit.
Spec == Init /\ [][RunStore \/ Run(ApplyAt) \/ Run(FinalizeAt) \/ Run(FinalizeLost)
                 \/ (\E b \in Blocks : Run(RetryMarks(b)))
                 \/ (\E r \in Records : Run(InstallRecord(r)))
                 \/ (\E r \in Relationships : Run(RemoveRevoked(r)))
                 \/ Run(SkipFrame) \/ Run(Advance) \/ Stop(Crash) \/ Stop(Refuse)
                 \/ Resume \/ Aside(UserRegrant) \/ Aside(Sweep)
                 \/ (\E b \in Blocks : Aside(PeerOffer(b)))
                 \/ (\E b \in Domain : PeerCheck(b))
                 \/ PeerRemember
                 \/ ReleaseTake \/ WriteStep \/ RefuseStep \/ PutBackStep
                 \/ (\E b \in Blocks : GcDecide(b)) \/ GcCommit
                 \/ Aside(Reimport) \/ Done]_vars

\* Liveness adds what is promised: the restore's own steps - storing a frame,
\* visiting and finalizing its blocks, retrying a mark whose write failed,
\* installing and removing a frame's relationships, skipping a frame already
\* done, advancing - are taken whenever they can be. A mark write failing is
\* not promised away; what is promised is that the successful retry is taken
\* whenever a mark is missing, which is the assumption that mark writes
\* eventually succeed. The reimport is promised too: a completed import is run
\* again, and so is an import a crash or a refusal stopped. The user's
\* re-grant, a peer's offer and the sweeps are not promised - they may happen
\* or not - and crashes are promised nothing beyond their bound.
SpecLive ==
  /\ Spec
  /\ WF_vars(RunStore)                      \* a frame's blocks are stored
  /\ WF_vars(Run(ApplyAt))                  \* each block is visited
  /\ WF_vars(Run(FinalizeAt))               \* and finalized
  /\ WF_vars(Run(SkipFrame))                \* a done frame is skipped
  /\ WF_vars(Run(Advance))                  \* and the run moves on
  /\ \A b \in Blocks : WF_vars(Run(RetryMarks(b)))     \* a missing mark is set, per block
  /\ \A r \in Records : WF_vars(Run(InstallRecord(r))) \* a missing tuple is installed
  /\ \A r \in Relationships : WF_vars(Run(RemoveRevoked(r))) \* a revoked tuple is removed
  /\ WF_vars(Resume)                        \* a stopped import is run again
  /\ WF_vars(Aside(Reimport))               \* a completed import is run again

\* No counter delta was applied twice at any time, and every block marked
\* applied or finalized had its delta applied exactly once; a finished run
\* applied every delta exactly once.
INV_ExactlyOnce ==
  /\ \A b \in Blocks : count[b] <= 1
  /\ \A b \in Blocks : b \in applied => count[b] = 1
  /\ \A b \in Blocks : b \in finalized => count[b] = 1
  /\ pos = Len(Frames) + 1 => \A b \in Blocks : count[b] = 1

\* A run that finishes leaves every archived block finalized and the
\* destination's relationships reconciled: the backup's own relationship (r1)
\* is there, the one its parent chain held and it revoked (r2) is gone, and
\* the local grant (L) survives. The only relationship it may have left that
\* it should have removed is one the user granted again after it finished,
\* which is the user's and not the archive's.
INV_Complete ==
  pos = Len(Frames) + 1 =>
    /\ Blocks \subseteq finalized
    /\ This \subseteq dest
    /\ (Parent \ This) \cap dest \subseteq granted
    /\ Local \subseteq dest

\* A relationship no backup in the chain held is never removed: the local
\* grant L is in the destination in every state, the first one included.
INV_LocalKept == Local \subseteq dest

\* No visit ever fell on a frame whose effects were already all durable: a
\* frame that is skipped is never walked as well.
INV_NoRewalk == ~rewalked

\* The reimport changes nothing: it starts from a finished run whose backup
\* the node recorded, so no counter is applied, no block finalized and no
\* relationship installed or removed while it runs - r2 re-granted locally in
\* between included, which stays because the backup is recorded.
INV_ReimportNoOp == ~changed

\* No block the import stored ever reached the node's peers: the sweep never
\* found one of them it could take from the blockstore's unmerged set.
INV_StaysLocal == ~forwarded

\* Every block a peer offered is applied: whatever a refused or crashed run
\* left, the node never passes over the source's history as merged when its
\* delta was never applied.
INV_PeerHeals == offered \subseteq applied

\* The orphan sweep never deleted a block a running import needs - one it
\* stored or tagged and has not merged: an import that lost one stops,
\* refused for want of the head's history.
INV_ImportKeepsBlocks == ~lost

\* No block marked merged keeps a pending mark: whoever merges it, the
\* import or a peer, the mark goes, so none is left behind for good and
\* none keeps the governance sweep off a block that is unmerged again.
INV_NoStalePending == pendingKeys \cap finalized = {}

\* No import ended leaving a block a peer deferred while it ran tagged as
\* its own: once no import runs the block is the peer's, and the governance
\* sweep takes it up. A peer's release that remembered a block after the
\* last end took an empty list is the same bug: with no import running, and
\* no re-check of the release left to run, a block the list holds must not
\* be import-tagged.
INV_DeferredIsPeers ==
  ~stuck
  \* With no import running and no release step left to make - no re-check,
  \* no refusal to put back, no write in flight - no block the list holds may
  \* be import-tagged. That is the stranding of both bugs: a remember after
  \* the last end took an empty list, and a refused write whose put-back
  \* returns without re-checking.
  /\ ~(held \cap pendingKeys # {} /\ ~running /\ ~recheck /\ ~refused
       /\ ~inflight)

\* The run finishes: every frame is walked or skipped to the end, every block
\* is applied once and finalized, every relationship is reconciled, and no
\* reimport changed anything.
Finished ==
  /\ pos = Len(Frames) + 1
  /\ Blocks \subseteq finalized
  /\ This \subseteq dest
  /\ (Parent \ This) \cap dest \subseteq granted
  /\ Local \subseteq dest
  /\ \A b \in Blocks : count[b] = 1
  /\ ~changed

\* The import eventually finishes with every block applied and finalized,
\* every relationship reconciled, and a reimport, if one happened, harmless:
\* after some point, the run is finished and stays so. That needs the promise
\* above: a merged mark whose write failed is retried until it succeeds.
PROP_Finishes == <>[](Finished)

====
