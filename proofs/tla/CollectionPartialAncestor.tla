--------------------- MODULE CollectionPartialAncestor ---------------------
\* A collection frame links a complete sibling and a composite missing one
\* field. The frame can be the delivered root or a historical ancestor of a
\* complete root. Only the ancestor may keep the sibling and continue the
\* walk when the missing field is required. Its retry must not replace the root.
\* Rust: merge/merge_handler/collection.rs judge_linked_priorities judges the
\* frame before process_collection_delta_body or process_collection_delta_in_txn_body
\* merges any document. process_collection_delta_in_txn walks the root;
\* append_merged_collection_head honors existing supersession.

CONSTANT Mode

\* Fixed inputs. Neither an owner mapping nor another applied version of
\* the same document proves this CID was applied. A handled replacement is
\* not publication. Committed, staged and recovered publications all refer
\* to the exact CID and priority in the frame's writing transaction.
VARIABLES frame, evidence, reserved
inputs == <<frame, evidence, reserved>>
Applied == evidence \in {"committed", "batch", "published"}
InitialDocuments == IF Applied THEN {"linked"} ELSE {}

\* BlockPriority.INV_Check partitions every readable, decoded block into
\* admitted or reserved. The linked composite has a readable field in
\* addition to the absent or unreadable one. Decode failures are out of scope.
Readable == {"composite", "field", "sibling", "siblingField"}
Judged == IF Applied /\ Mode = "SkipAppliedPriority"
          THEN Readable \ {"field"} ELSE Readable
Satisfied == (Applied /\ Mode # "RequireAppliedField")
             \/ (evidence \in {"mapping", "otherCID", "handled"} /\ Mode = "TrustOther")

VARIABLES phase, documents, recorded, head
vars == <<inputs, phase, documents, recorded, head>>

Init == /\ frame \in {"ancestor", "root"}
        /\ evidence \in {"none", "mapping", "otherCID", "handled", "committed", "batch", "published"}
        /\ reserved \in SUBSET Readable
        /\ phase = "visit"
        /\ documents = InitialDocuments
        /\ recorded = {}
        /\ head = "none"

\* Refusal precedes even the retryable skip. A satisfied link needs no
\* second application; the complete sibling still merges and the frame records.
VisitFrame ==
    /\ phase = "visit"
    /\ UNCHANGED inputs
    /\ IF reserved \cap Judged # {}
       THEN /\ phase' = "refused"
            /\ UNCHANGED <<documents, recorded, head>>
       ELSE IF frame = "root" /\ ~Satisfied
       THEN /\ phase' = "blocked"
            /\ UNCHANGED <<documents, recorded, head>>
       ELSE /\ phase' = IF frame = "ancestor" THEN "root" ELSE "done"
            /\ documents' = documents
                    \cup (IF Mode = "DropSibling" THEN {} ELSE {"complete"})
                    \cup (IF Mode = "ApplyMissing" THEN {"linked"} ELSE {})
            /\ IF Satisfied \/ Mode = "MarkIncomplete"
               THEN /\ recorded' = {frame}
                    /\ head' = frame
               ELSE UNCHANGED <<recorded, head>>

\* After a historical frame, the complete root supersedes that ancestor
\* even if it is not yet recorded. Only an unfinished ancestor needs retry.
VisitRoot ==
    /\ phase = "root"
    /\ UNCHANGED inputs
    /\ phase' = IF "ancestor" \in recorded THEN "done" ELSE "await-field"
    /\ IF Mode = "StopAtAncestor"
       THEN UNCHANGED <<documents, recorded, head>>
       ELSE /\ documents' = documents \cup {"current"}
            /\ recorded' = recorded \cup {"root"}
            /\ head' = "root"

\* Field arrival makes the remaining document readable but does not itself
\* invoke the merge. Receiving the ancestor again makes the retry ready.
ArriveField ==
    /\ phase = "await-field"
    /\ phase' = "await-redelivery"
    /\ UNCHANGED <<inputs, documents, recorded, head>>

RedeliverAncestor ==
    /\ phase = "await-redelivery"
    /\ phase' = "retry"
    /\ UNCHANGED <<inputs, documents, recorded, head>>

RetryAncestor ==
    /\ phase = "retry"
    /\ phase' = "done"
    /\ UNCHANGED inputs
    /\ IF Mode = "DropRetry"
       THEN UNCHANGED <<documents, recorded, head>>
       ELSE /\ documents' = documents \cup {"linked"}
            /\ recorded' = recorded \cup {"ancestor"}
            /\ head' = IF Mode = "PromoteAncestor" THEN "ancestor" ELSE head

\* Asynchronous delivery may stall, but the worker processes a ready frame.
Next == VisitFrame \/ VisitRoot \/ ArriveField \/ RedeliverAncestor \/ RetryAncestor
Spec == Init /\ [][Next]_vars /\ WF_vars(VisitRoot) /\ WF_vars(RetryAncestor)

INV_JudgeReadable == phase # "visit" /\ reserved # {} =>
    /\ phase = "refused"
    /\ documents = InitialDocuments
    /\ recorded = {}
    /\ head = "none"

INV_AppliedSatisfiesFrame == phase # "visit" /\ reserved = {} /\ Applied =>
    /\ frame \in recorded
    /\ "linked" \in documents
    /\ head = (IF phase = "root" THEN "ancestor" ELSE "root")

INV_IncompleteRootWaits ==
    frame = "root" /\ phase # "visit" /\ reserved = {} /\ ~Applied =>
        /\ phase = "blocked"
        /\ documents = {}
        /\ recorded = {}
        /\ head = "none"

INV_NoIncompleteDocument == ~Applied /\ phase # "done" => "linked" \notin documents

INV_KeepCompleteSibling == phase \notin {"visit", "blocked", "refused"} =>
    "complete" \in documents

INV_NoEarlyAncestorRecord == ~Applied /\ phase # "done" =>
    /\ "ancestor" \notin recorded
    /\ head # "ancestor"

INV_RootRemainsHead == frame = "ancestor" /\ phase \notin {"visit", "refused", "root"} =>
    /\ "current" \in documents
    /\ "root" \in recorded
    /\ head = "root"

INV_RetryCompletesAncestor == frame = "ancestor" /\ phase = "done" =>
    /\ "linked" \in documents
    /\ "ancestor" \in recorded

\* This progress guarantee starts at redelivery, not at the first merge.
LIVE_FinishReadyRetry == (phase = "retry") ~> (phase = "done")
=============================================================================
