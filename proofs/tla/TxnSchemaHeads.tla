---- MODULE TxnSchemaHeads ----
\* A client branches twice from the same collection version. Each new ID
\* depends on the most recent head and its priority, even before commit.
\* The client can also try a patch that rolls back before the second branch.
\* Rust: definition/patch/store.rs store_new_version and txn/mod.rs
\* DbTxn::set_statement_savepoint and DbTxn::rollback_statement_savepoint.
\* A delete and recreation in one transaction remain visible whether deletion
\* publishes before or after creation. The survivor check keeps a current head
\* when another version of its collection is still present.
\* Rust: collection/ops/version.rs delete_collection_version_with_txn and
\* txn/registry/collections.rs delete_collections_in_txn_as, and
\* definition/patch/mod.rs patch_collection_with_txn for a replacement.
\* Deleting an inactive branch restores the surviving head for the next patch.
\* Renaming a definition keeps its registered lookup key before and after commit.
\* Rust: definition/patch/store.rs store_new_version and txn/mod.rs
\* DbTxn::cache_collection_named.
EXTENDS Naturals
\* These switches let the checks simulate reading the wrong head or keeping a failed patch.
CONSTANTS PreferLocal, RestoreHeads, OrderedDeletion, RefreshLocal, RefreshCommitted, RegisteredLookup, KeepSurvivingHead
\* A pair holds the latest head and its priority. Zero is the original head.
NodeHead == <<0, 1>>
\* The first patch creates head 1 at priority 2 in either execution.
FirstHead == <<1, 2>>
\* A failed patch would have created head 2 at priority 3.
FailedHead == <<2, 3>>
\* The state includes the statement's saved heads and the second branch's ID inputs.
VARIABLES step, localHead, savedHead, secondInputs, forbidden, committedHead, lookupKey
vars == <<step, localHead, savedHead, secondInputs, forbidden, committedHead, lookupKey>> \* All state carried between actions.
\* The client starts with no local head. Empty tuples stand for absent values.
Init == /\ step = "start" /\ localHead = <<>>
        /\ savedHead = <<>> /\ secondInputs = <<>> /\ forbidden = FALSE
        /\ committedHead = NodeHead /\ lookupKey = "old"
\* The first patch stages its new head without publishing it to the node.
FirstPatch == /\ step = "start" /\ step' = "first"
              /\ localHead' = FirstHead /\ UNCHANGED <<savedHead, secondInputs, forbidden, committedHead, lookupKey>>
\* A statement saves the current head and then stages a different one.
TryPatch == /\ step = "first" /\ step' = "trying"
            /\ savedHead' = localHead /\ localHead' = FailedHead
            /\ UNCHANGED <<secondInputs, forbidden, committedHead, lookupKey>>
\* Rolling the statement back puts the saved head back.
Rollback == /\ step = "trying" /\ step' = "rolled back"
            /\ localHead' = IF RestoreHeads THEN savedHead ELSE localHead
            /\ savedHead' = <<>> /\ UNCHANGED <<secondInputs, forbidden, committedHead, lookupKey>>
\* The second branch uses the local head if present, otherwise the node's.
\* With the same patch content, equal ID inputs imply equal IDs.
SecondPatch == /\ step \in {"first", "rolled back"} /\ step' = "done"
               /\ secondInputs' = IF PreferLocal /\ localHead # <<>>
                                   THEN <<localHead[1], localHead[2] + 1>>
                                   ELSE <<NodeHead[1], NodeHead[2] + 1>>
               /\ UNCHANGED <<localHead, savedHead, forbidden, committedHead, lookupKey>>
\* Removing the last version and adding a replacement can be two statements
\* or two operations of one patch. Both register their callbacks in that order.
DeleteCollection == /\ step = "start" /\ step' = "deleted"
                    /\ UNCHANGED <<localHead, savedHead, secondInputs, forbidden, committedHead, lookupKey>>
RecreateCollection == /\ step = "deleted" /\ step' = "recreated"
                      /\ UNCHANGED <<localHead, savedHead, secondInputs, forbidden, committedHead, lookupKey>>
\* The deletion callback always forbids the collection ID. When callbacks are
\* ordered, the creation callback that follows clears it again.
PublishDelete == /\ step \in {"recreated", "create published"}
                 /\ step' = IF step = "recreated" THEN "delete published" ELSE "published"
                 /\ forbidden' = TRUE
                 /\ UNCHANGED <<localHead, savedHead, secondInputs, committedHead, lookupKey>>
\* Creation clears the mark. The order guard makes it wait for deletion.
PublishCreate == /\ step = "delete published" \/ (~OrderedDeletion /\ step = "recreated")
                 /\ step' = IF step = "delete published" THEN "published" ELSE "create published"
                 /\ forbidden' = FALSE
                 /\ UNCHANGED <<localHead, savedHead, secondInputs, committedHead, lookupKey>>
\* The first patch can commit before deletion, or stay staged until deletion.
CommitBranch == /\ step = "first" /\ step' = "branch committed"
                /\ committedHead' = FirstHead /\ localHead' = <<>>
                /\ UNCHANGED <<savedHead, secondInputs, forbidden, lookupKey>>
\* The original version survives. Refresh the local or committed head according to grouping.
DeleteBranch == /\ step \in {"first", "branch committed"} /\ step' = "branch deleted"
                /\ localHead' = IF step = "first" /\ RefreshLocal THEN NodeHead ELSE localHead
                /\ committedHead' = IF step = "branch committed" /\ RefreshCommitted
                                     THEN NodeHead ELSE committedHead
                /\ UNCHANGED <<savedHead, secondInputs, forbidden, lookupKey>>
\* Deleting an older branch leaves the newer current head in place when that head survives.
DeleteOlderBranch == /\ step = "first" /\ step' = "older branch deleted"
                     /\ localHead' = IF KeepSurvivingHead THEN <<localHead[1], 1>> ELSE NodeHead
                     /\ UNCHANGED <<savedHead, secondInputs, forbidden, committedHead, lookupKey>>
\* Read the cached head for the execution that performed the deletion.
HeadAfterDelete == IF localHead # <<>> THEN localHead ELSE committedHead
\* A patch after deletion uses the surviving head and increments its height.
PatchAfterDelete == /\ step = "branch deleted" /\ step' = "patched after delete"
                    /\ secondInputs' = <<HeadAfterDelete[1], HeadAfterDelete[2] + 1>>
                    /\ UNCHANGED <<localHead, committedHead, savedHead, forbidden, lookupKey>>
\* A patch after deleting an older branch hashes the surviving newer head.
PatchAfterOlderDelete == /\ step = "older branch deleted" /\ step' = "patched after older delete"
                         /\ secondInputs' = <<localHead[1], localHead[2] + 1>>
                         /\ UNCHANGED <<localHead, committedHead, savedHead, forbidden, lookupKey>>
\* The renamed definition is staged under the registered key.
StageRename == /\ step = "start" /\ step' = "rename staged"
               /\ lookupKey' = IF RegisteredLookup THEN "old" ELSE "new"
               /\ UNCHANGED <<localHead, committedHead, savedHead, secondInputs, forbidden>>
\* Publication always uses the registered key.
PublishRename == /\ step = "rename staged" /\ step' = "rename published"
                 /\ lookupKey' = "old"
                 /\ UNCHANGED <<localHead, committedHead, savedHead, secondInputs, forbidden>>
\* Pick a branch sequence or the delete-and-recreate sequence.
Next == FirstPatch \/ TryPatch \/ Rollback \/ SecondPatch
        \/ DeleteCollection \/ RecreateCollection \/ PublishDelete \/ PublishCreate
        \/ CommitBranch \/ DeleteBranch \/ DeleteOlderBranch \/ PatchAfterDelete
        \/ PatchAfterOlderDelete \/ StageRename \/ PublishRename
\* Start at the original version and allow any of the client steps.
Spec == Init /\ [][Next]_vars
\* A rollback leaves the head and priority from the first patch in place.
INV_RollbackRestoresHead == step = "rolled back" => localHead = FirstHead
\* The second branch uses the same head and next priority as separate commits.
INV_StableBranchId == step = "done" => secondInputs = <<1, 3>>
\* After the commit publishes, a recreated collection can be found.
INV_RecreatedVisible == step = "published" => ~forbidden
\* The cache itself holds the surviving head as soon as deletion is visible.
INV_DeletedBranchHead == step = "branch deleted" => HeadAfterDelete = NodeHead
\* Either grouping hashes the original head at priority two.
INV_DeletedBranchInputs == step = "patched after delete" => secondInputs = <<0, 2>>
\* Deleting an older branch does not replace the newer surviving head.
INV_DeletedOlderBranchHead == step = "older branch deleted" => localHead = <<FirstHead[1], 1>>
\* A patch after that deletion hashes the surviving newer head at its next priority.
INV_DeletedOlderBranchInputs == step = "patched after older delete" => secondInputs = <<1, 2>>
\* Both staged and published lookups use the registered name.
INV_RenameLookup == step \in {"rename staged", "rename published"} => lookupKey = "old"
====
