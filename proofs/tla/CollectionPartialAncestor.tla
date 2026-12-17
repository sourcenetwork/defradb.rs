--------------------- MODULE CollectionPartialAncestor ---------------------
\* A node walks a delivered collection root through its ancestor first. One
\* ancestor document has all its blocks; the other lacks one field block.
\* Keep the complete sibling and continue to the root without marking the
\* ancestor. When the field arrives and the ancestor is delivered again,
\* finish the ancestor without superseding the root it already precedes.
\* Rust: merge/merge_handler/collection.rs judge_linked_priorities_in selects
\* complete documents; process_collection_delta_body and
\* process_collection_delta_in_txn_body leave the partial ancestor unmarked;
\* process_collection_delta_in_txn walks the root; append_merged_collection_head
\* records each completed frame while honoring existing supersession.
\* This models one successful walk and a later retry, not transaction
\* durability or decode failures. All held blocks are otherwise valid.
\* A missing link an installed history checkpoint covers counts as complete,
\* and the head write rechecks that coverage before recording the frame.

\* Each non-default mode plants one bug in the walk or retry.
CONSTANT Mode

\* The phase tracks delivery; documents and records track the worker's
\* effects. The live head is separate from the record that a frame completed.
VARIABLES phase, documents, recorded, head
vars == <<phase, documents, recorded, head>>

\* The root has arrived but the walk starts at its incomplete ancestor.
Init == /\ phase = "ancestor"
        /\ documents = {}
        /\ recorded = {}
        /\ head = "none"

\* Merge the complete sibling, skip the incomplete sibling, and leave the
\* ancestor unmarked. The walk can now move on to the root.
VisitIncompleteAncestor ==
    /\ phase = "ancestor"
    /\ phase' = "root"
    /\ documents' = (IF Mode = "DropSibling" THEN {} ELSE {"complete"})
                    \cup (IF Mode = "ApplyMissing" THEN {"incomplete"} ELSE {})
    /\ recorded' = IF Mode = "MarkIncomplete" THEN {"ancestor"} ELSE recorded
    /\ head' = IF Mode = "MarkIncomplete" THEN "ancestor" ELSE head

\* The root applies its own document, records completion, and becomes the
\* live head. It names the ancestor as superseded even if not yet complete.
VisitRoot ==
    /\ phase = "root"
    /\ phase' = "await-field"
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
    /\ UNCHANGED <<documents, recorded, head>>

RedeliverAncestor ==
    /\ phase = "await-redelivery"
    /\ phase' = "retry"
    /\ UNCHANGED <<documents, recorded, head>>

\* An already-recorded frame would be skipped. Otherwise the retry can now
\* apply the remaining document and record the frame. The root stays live.
RetryAncestor ==
    /\ phase = "retry"
    /\ phase' = "done"
    /\ IF "ancestor" \in recorded \/ Mode = "DropRetry"
       THEN UNCHANGED <<documents, recorded, head>>
       ELSE /\ documents' = documents \cup {"incomplete"}
            /\ recorded' = recorded \cup {"ancestor"}
            /\ head' = IF Mode = "PromoteAncestor" THEN "ancestor" ELSE head

\* Asynchronous delivery may stall, but the worker processes a ready frame.
Next == VisitIncompleteAncestor \/ VisitRoot \/ ArriveField \/ RedeliverAncestor \/ RetryAncestor
Spec == Init /\ [][Next]_vars /\ WF_vars(VisitRoot) /\ WF_vars(RetryAncestor)

\* No document is applied before the field it needs is held.
INV_NoIncompleteDocument == phase \in {"ancestor", "root", "await-field"} =>
    "incomplete" \notin documents

\* An incomplete sibling does not prevent a complete ancestor document from merging.
INV_KeepCompleteSibling == phase # "ancestor" => "complete" \in documents

\* Nothing marks the ancestor as done or makes it a head before it can finish.
INV_NoEarlyAncestorRecord == phase # "done" =>
    /\ "ancestor" \notin recorded
    /\ head # "ancestor"

\* The walk reaches the root and keeps it live even after the ancestor finishes.
INV_RootRemainsHead == phase \notin {"ancestor", "root"} =>
    /\ "current" \in documents
    /\ "root" \in recorded
    /\ head = "root"

\* Retrying with the field held finishes the previously incomplete ancestor.
INV_RetryCompletesAncestor == phase = "done" =>
    /\ "incomplete" \in documents
    /\ "ancestor" \in recorded

\* This progress guarantee starts at redelivery, not at the first merge.
LIVE_FinishReadyRetry == (phase = "retry") ~> (phase = "done")
=============================================================================
