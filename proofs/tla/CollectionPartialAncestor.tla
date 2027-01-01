--------------------- MODULE CollectionPartialAncestor ---------------------
\* A node receives a collection block that names two documents. One is
\* complete. The other lacks a field, but the node may have applied that
\* exact document version before. The node checks before committing the
\* complete sibling, then checks again when it writes the collection head.
\* If the proof disappears between checks, the sibling stays committed but
\* the old head must stand. A missing field in an older block need not stop
\* the new root. Finishing that older block later must not replace the root.
\*
\* Rust: crates/database/db/src/merge/merge_handler/collection.rs.
\* judge_linked_priorities_in reads each frame before any sibling merges.
\* process_collection_delta_body calls unpublished_link before merging
\* standalone siblings and again in the transaction that publishes the head.
\* process_collection_delta_in_txn and process_collection_delta_in_txn_body
\* walk a batch in one transaction. append_merged_collection_head respects
\* a newer root that has already replaced a late ancestor.
\* A missing link covered by an installed checkpoint needs no fetch.

CONSTANT Mode  \* Run the correct walk or plant the bug named by a RED configuration.

VARIABLES frame, evidence, reserved  \* Which block, what we can prove, and which priorities are forbidden.
inputs == <<frame, evidence, reserved>>  \* These describe one delivery and stay fixed.
\* Only a prior commit or a publication in this transaction proves the exact
\* composite CID and priority. A mapping names an owner, otherCID names a
\* different version, and handled may only mean a replacement was processed.
Applied == evidence \in {"committed", "published"}  \* Proof the head transaction can see.
InitialDocuments == IF Applied THEN {"linked"} ELSE {}  \* Count only documents we can prove were applied.

\* BlockPriority.INV_Check covers the priority of each readable, decoded
\* block. The linked document has one readable field besides the missing
\* or unreadable one. A decode failure is not a missing read.
Readable == {"composite", "field", "sibling", "siblingField"}  \* Blocks the node can judge.
Judged == IF Applied /\ Mode = "SkipAppliedPriority"  \* Bug: assume a replay is safe.
          THEN Readable \ {"field"} ELSE Readable  \* Otherwise check even the replay's readable field.
Satisfied == (Applied /\ Mode # "RequireAppliedField")  \* A proven document needs no field again.
             \/ (evidence \in {"mapping", "otherCID", "handled"} /\ Mode = "TrustOther")  \* Bug: trust weaker clues.

VARIABLES phase, documents, recorded, head  \* Walk step, applied documents, finished blocks, and live tip.
vars == <<inputs, phase, documents, recorded, head>>  \* Everything a step can observe.

Init == /\ frame \in {"ancestor", "root"}  \* The partial block may be history or the delivery itself.
        /\ evidence \in {"none", "mapping", "otherCID", "handled", "committed", "published", "stale"}  \* Try every kind of proof.
        /\ evidence = "stale" => frame = "root"  \* Only a standalone root has two separate checks.
        /\ reserved \in SUBSET Readable  \* Any combination of readable blocks may be forbidden.
        /\ phase = "visit"  \* The walk has reached the partial block.
        /\ documents = InitialDocuments  \* No new document has merged yet.
        /\ recorded = {}  \* Neither block in this delivery is marked finished.
        /\ head = "original"  \* The live tip before this delivery.

\* Refuse a forbidden priority even if a missing field would otherwise cause a retry.
VisitFrame ==  \* Judge the partial block and decide whether any sibling can merge.
    /\ phase = "visit"  \* Check before doing any work on the block.
    /\ UNCHANGED inputs  \* The node cannot change what it received.
    /\ IF reserved \cap Judged # {}  \* Did any checked block use the forbidden priority?
       THEN /\ phase' = "refused"  \* Reject this delivery for good.
            /\ UNCHANGED <<documents, recorded, head>>  \* The refusal writes nothing.
       ELSE IF frame = "root"  \* A standalone root must pass preflight before any sibling commits.
       THEN /\ phase' = IF Satisfied \/ evidence = "stale" \/ Mode = "SkipPreflight"  \* Stale proof still exists here; the bug needs none.
                        THEN "merge" ELSE "blocked"  \* Start the sibling or wait for another delivery.
            /\ UNCHANGED <<documents, recorded, head>>  \* Preflight alone publishes nothing.
       ELSE /\ phase' = "root"  \* After processing an ancestor, visit the complete root.
            /\ documents' = documents  \* Keep any previously proven application.
                    \cup (IF Mode = "DropSibling" THEN {} ELSE {"complete"})  \* Keep the complete sibling unless the bug drops it.
                    \cup (IF Mode = "ApplyMissing" THEN {"linked"} ELSE {})  \* Only the bug applies a document without its required field.
            /\ IF Satisfied \/ Mode = "MarkIncomplete"  \* Can we finish the ancestor, or does the bug pretend we did?
               THEN /\ recorded' = {frame}  \* Remember this ancestor as finished.
                    /\ head' = frame  \* It leads until the root replaces it.
               ELSE UNCHANGED <<recorded, head>>  \* Leave the incomplete ancestor open for retry.

MergeSibling ==  \* A standalone document commits separately from the collection head.
    /\ phase = "merge"  \* The preliminary check let the sibling through.
    /\ phase' = "recheck"  \* Now open the collection head transaction.
    /\ documents' = documents \cup {"complete"}  \* This commit survives a later retryable skip.
    /\ UNCHANGED <<inputs, recorded, head>>  \* The collection block is not yet finished.

\* With stale evidence the earlier check saw a publication that this transaction
\* cannot see. SkipRecheck plants the bug of relying on the earlier answer.
RecheckHead ==  \* Judge publication in the transaction that would replace the original head.
    /\ phase = "recheck"  \* The complete sibling has committed.
    /\ UNCHANGED <<inputs, documents>>  \* Neither answer can undo that document.
    /\ IF Satisfied \/ Mode = "SkipRecheck"  \* Require proof here unless the bug bypasses the check.
       THEN /\ phase' = "done"  \* The root needs no retry.
            /\ recorded' = {"root"}  \* Mark the root finished.
            /\ head' = "root"  \* Replace the previous head.
       ELSE /\ phase' = "blocked"  \* Ask for redelivery instead.
            /\ UNCHANGED <<recorded, head>>  \* Keep the old head and leave the root retryable.

VisitRoot ==  \* Walk the complete root that names the partial ancestor as its parent.
    /\ phase = "root"  \* The ancestor's first visit has ended.
    /\ UNCHANGED inputs  \* The root belongs to the same delivery.
    /\ phase' = IF "ancestor" \in recorded THEN "done" ELSE "await-field"  \* Only unfinished history needs more data.
    /\ IF Mode = "StopAtAncestor"  \* Bug: let incomplete history stop the root.
       THEN UNCHANGED <<documents, recorded, head>>  \* The current document and head never arrive.
       ELSE /\ documents' = documents \cup {"current"}  \* Apply the root's document.
            /\ recorded' = recorded \cup {"root"}  \* Finish the root independently of history.
            /\ head' = "root"  \* The root supersedes even an unfinished ancestor.

ArriveField ==  \* The missing field arrives separately.
    /\ phase = "await-field"  \* An unfinished ancestor still needs data.
    /\ phase' = "await-redelivery"  \* The field alone does not restart the merge.
    /\ UNCHANGED <<inputs, documents, recorded, head>>  \* Arrival publishes nothing.

RedeliverAncestor ==  \* A peer sends the ancestor again.
    /\ phase = "await-redelivery"  \* The node now has the field.
    /\ phase' = "retry"  \* The worker can finish the ancestor.
    /\ UNCHANGED <<inputs, documents, recorded, head>>  \* Delivery alone does not apply it.

RetryAncestor ==  \* Process the now complete ancestor.
    /\ phase = "retry"  \* Both the field and the repeated delivery have arrived.
    /\ phase' = "done"  \* No more work remains.
    /\ UNCHANGED inputs  \* Keep the original case for the checks below.
    /\ IF Mode = "DropRetry"  \* Bug: treat the earlier partial visit as final.
       THEN UNCHANGED <<documents, recorded, head>>  \* The missing document stays missing.
       ELSE /\ documents' = documents \cup {"linked"}  \* Apply the remaining document.
            /\ recorded' = recorded \cup {"ancestor"}  \* Only now mark the ancestor finished.
            /\ head' = IF Mode = "PromoteAncestor" THEN "ancestor" ELSE head  \* Only the bug replaces the newer root.

Next == VisitFrame \/ MergeSibling \/ RecheckHead  \* Judge the frame or advance a standalone merge.
        \/ VisitRoot \/ ArriveField \/ RedeliverAncestor \/ RetryAncestor  \* Or advance the historical walk and its retry.
Spec == Init /\ [][Next]_vars  \* Start at the partial block; each turn may take a step or wait.
        /\ WF_vars(VisitRoot) /\ WF_vars(RetryAncestor)  \* A ready worker eventually acts, but a peer may never deliver.

\* A reserved priority in any readable block stops the walk before any write.
INV_JudgeReadable == phase # "visit" /\ reserved # {} =>  \* After checking a forbidden delivery,
    /\ phase = "refused"  \* the node has rejected it,
    /\ documents = InitialDocuments  \* no new document has merged,
    /\ recorded = {}  \* no block has been marked finished,
    /\ head = "original"  \* and the tip has not moved.

\* An exact publication lets the node finish the block without rereading a missing field.
INV_AppliedSatisfiesFrame == phase \notin {"visit", "merge", "recheck"} /\ reserved = {} /\ Applied =>  \* Once the safe frame has been processed,
    /\ frame \in recorded  \* the frame is finished,
    /\ "linked" \in documents  \* its previously applied document still counts,
    /\ head = (IF phase = "root" THEN "ancestor" ELSE "root")  \* and the newest finished block leads.

\* An incomplete root cannot replace the old head, even if preflight saw proof that later disappeared.
INV_IncompleteRootWaits ==  \* Check both the early and late decisions.
    frame = "root" /\ phase # "visit" /\ reserved = {} /\ ~Applied =>  \* No publication is visible to the head writer.
        /\ (evidence # "stale" => phase = "blocked" /\ documents = {})  \* Without even early proof, no sibling may commit.
        /\ recorded = {}  \* The node must allow a retry in either case.
        /\ head = "original"  \* Even a committed sibling cannot justify a new tip.

\* A document missing a required field is never applied before a successful retry.
INV_NoIncompleteDocument == ~Applied /\ phase # "done" => "linked" \notin documents  \* Wait for its field.

\* A complete sibling survives the walk, including a failed head recheck.
INV_KeepCompleteSibling == phase \notin {"visit", "merge", "blocked", "refused"}  \* The sibling has had its turn,
                           \/ (phase = "blocked" /\ evidence = "stale") =>  \* even if the later check failed.
    "complete" \in documents  \* Keep its commit.

\* An unfinished ancestor cannot be marked complete or become the head.
INV_NoEarlyAncestorRecord == ~Applied /\ phase # "done" =>  \* Before the missing field has been merged,
    /\ "ancestor" \notin recorded  \* keep the ancestor retryable
    /\ head # "ancestor"  \* and out of the live tip.

\* A complete root advances despite incomplete history and remains ahead after retry.
INV_RootRemainsHead == frame = "ancestor" /\ phase \notin {"visit", "refused", "root"} =>  \* Once the root has had its turn,
    /\ "current" \in documents  \* its own document is present,
    /\ "root" \in recorded  \* it is marked finished,
    /\ head = "root"  \* and the old block cannot displace it.

\* Once the walk ends, even the initially partial ancestor is complete.
INV_RetryCompletesAncestor == frame = "ancestor" /\ phase = "done" =>  \* At completion,
    /\ "linked" \in documents  \* the required document is present
    /\ "ancestor" \in recorded  \* and the ancestor is marked finished.

\* Once the field and redelivery arrive, the worker eventually finishes the retry.
LIVE_FinishReadyRetry == (phase = "retry") ~> (phase = "done")  \* No deadline is imposed on either arrival.
=============================================================================
