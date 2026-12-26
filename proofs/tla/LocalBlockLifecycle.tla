---- MODULE LocalBlockLifecycle ----
\* A document owns a signed block. Removing the document may keep history.
\* Another document can adopt it before the final sweep commits. Regolith's
\* validated ownership read must preserve that adoption. A kept parent needs
\* its signature. A deleted local signature leaves only a permanent deny marker,
\* never its bytes or an authorization. Deleting an empty local collection
\* clears its heads and history; a shared collection keeps both. The history
\* may have no deny marker when the collection goes: until then its live local
\* definition refuses it, so the deletion itself must write the marker.
\* Rust: crates/database/db/src/block/cleanup.rs delete_unowned_dag,
\* drop_dag_signature_owners, deny_dag; crates/database/db/src/block/attribution.rs;
\* crates/database/db/src/collection/ops/delete.rs delete_one_collection;
\* crates/database/db/src/collection/ops/version.rs delete_selected_versions;
\* crates/database/db/src/collection/ops/local_history.rs clear_local_history;
\* crates/database/db/src/merge/merge_handler/collection.rs
\* record_collection_signature_ownership;
\* crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify,
\* classify_indexed, indexed_meta_in, unknown_class.
EXTENDS Naturals
\* Each RED configuration removes exactly one required guard.
CONSTANT Bug
\* All durable facts, plus one transaction's snapshot and its result.
VARIABLES scopeMatches, local, doc, owner, parent, signature, head, revision, seen,
          seenOwner, phase, denied, merged, attributed, served, deleted, stripped
\* Idle steps preserve every fact.
vars == <<scopeMatches, local, doc, owner, parent, signature, head, revision, seen,
          seenOwner, phase, denied, merged, attributed, served, deleted, stripped>>
\* Both local and shared histories begin with one real owner.
Init ==
  /\ scopeMatches \in BOOLEAN \* Owner rows may name another collection.
  /\ local \in BOOLEAN \* Confidentiality is independent of access mode.
  /\ doc = TRUE /\ owner = TRUE \* The document and its ownership exist.
  /\ parent = TRUE /\ signature = TRUE /\ head = TRUE \* A complete signed DAG.
  /\ revision = 0 /\ seen = 0 /\ seenOwner = TRUE \* No sweep has read yet.
  /\ phase = "idle" \* The metadata transaction has not begun.
  /\ denied \in (IF local THEN BOOLEAN ELSE {FALSE}) \* Older stores may lack markers.
  /\ merged = FALSE /\ attributed = FALSE \* No incoming collection signature.
  /\ served = FALSE /\ deleted = FALSE \* No observed leak or deletion.
  /\ stripped = FALSE \* Kept history has not lost its marker.
\* A filtered truncate removes ownership but retains the collection history.
RemoveDoc ==
  /\ doc /\ phase = "idle" \* Remove one document once.
  /\ doc' = FALSE /\ owner' = FALSE \* No stale DocRef owner remains.
  /\ signature' = (Bug # "kept_signature") \* Kept parents retain signatures.
  /\ denied' = (denied \/ (local /\ Bug # "local_marker")) \* Establish denial before removing ownership.
  /\ revision' = revision + 1 \* The ownership set changed.
  /\ UNCHANGED <<scopeMatches, local, parent, head, seen, seenOwner, phase,
                  merged, attributed, served, deleted, stripped>>
\* The kept history of an emptied local collection has no marker, as when the
\* lifecycle test removes it. Only the deletion is left to write it.
StripMarker ==
  /\ local /\ ~doc /\ denied \* The last document is already gone.
  /\ phase = "idle" /\ ~stripped \* Once, before anything else is cleaned up.
  /\ denied' = FALSE /\ stripped' = TRUE \* No marker names this history now.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, parent, signature, head, revision,
                  seen, seenOwner, phase, merged, attributed, served, deleted>>
\* The final sweep reads ownership inside its own transaction.
ReadSweep ==
  /\ ~doc /\ phase = "idle" \* Chunks completed before metadata cleanup.
  /\ ~stripped \* A truncate's own chunks have just written the marker.
  /\ seen' = revision /\ seenOwner' = owner \* Remember the validated range.
  /\ phase' = "read" \* A concurrent adopter may now win.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, parent, signature, head, revision,
                  denied, merged, attributed, served, deleted, stripped>>
\* A different document adopts the block between cleanup phases.
Adopt ==
  /\ ~doc /\ ~owner /\ ~deleted \* One adoption is enough to expose the race.
  /\ owner' = TRUE /\ revision' = revision + 1 \* Its owner row commits first.
  /\ UNCHANGED <<scopeMatches, local, doc, parent, signature, head, seen, seenOwner,
                  phase, denied, merged, attributed, served, deleted, stripped>>
\* An unchanged ownership scan permits deletion; a changed one aborts it.
CommitSweep ==
  /\ phase = "read" \* Commit only the transaction that read the range.
  /\ (seen = revision \/ Bug = "unsafe_sweep") \* Regolith validates adoption.
  /\ parent' = seenOwner /\ signature' = seenOwner \* Owned DAGs stay intact.
  /\ head' = seenOwner \* No head may name a removed block.
  /\ denied' = (denied /\ ~(~seenOwner /\ Bug = "signature_marker")) \* Keep local deny-only residue.
  /\ deleted' = ~seenOwner /\ phase' = "done" \* One durable outcome.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, revision, seen, seenOwner,
                  merged, attributed, served, stripped>>
\* Collection deletion refuses existing documents. Only a local collection has
\* its history cleared: like delete_unowned_dag, that keeps a block another
\* document still owns, and like deny_dag in clear_local_history it marks the
\* history denied. A shared collection's history and heads stay as they are.
DeleteCollection ==
  /\ phase = "idle" /\ (~doc \/ Bug = "nonempty_delete") \* Documents are checked in the same transaction.
  /\ LET clears == local \/ Bug = "shared_delete" \* Only local history is cleared.
     IN /\ parent' = (parent /\ (owner \/ ~clears)) \* Only unowned history is removed.
        /\ signature' = (signature /\ (owner \/ ~clears)) \* Its signature goes or stays with it.
        /\ head' = (head /\ (~clears \/ Bug = "deleted_heads")) \* Re-creation must inherit no dead head.
  /\ denied' = (denied \/ (local /\ Bug # "delete_marker")) \* Mark local history, never grant or blacklist shared CIDs.
  /\ deleted' = TRUE /\ phase' = "dropped" \* The definition is now gone.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, revision, seen, seenOwner,
                  merged, attributed, served, stripped>>
\* A real collection merge has an empty document ID but an owning version.
MergeCollection ==
  /\ ~merged \* Attribute the detached signature once.
  /\ merged' = TRUE /\ attributed' = (Bug # "collection_attribution" /\ (scopeMatches \/ Bug # "foreign_scope"))
  /\ UNCHANGED <<scopeMatches, local, doc, owner, parent, signature, head, revision,
                  seen, seenOwner, phase, denied, served, deleted, stripped>>
\* Known owners either resolve to a scope or cause a hard refusal.
OwnerClassified == owner /\ (scopeMatches \/ Bug # "unknown_owner_scope")
\* Kept history without a marker names a version whose local definition still
\* refuses it, until the collection is deleted.
DefinitionRefuses == stripped /\ ~deleted
\* Replayed bytes cannot turn a permanent deny marker into permission.
Serve ==
  /\ ~served \* Observe the open-mode boundary once a leak is possible.
  /\ ((local /\ ~OwnerClassified /\ ~denied /\ ~DefinitionRefuses) \/ (denied /\ Bug = "ignore_marker")) \* Unknown owned scope never grants serving.
  /\ served' = TRUE \* This is precisely the forbidden observation.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, parent, signature, head, revision,
                  seen, seenOwner, phase, denied, merged, attributed, deleted, stripped>>
\* Every ordering of removal, adoption, serving and collection deletion.
Next == RemoveDoc \/ StripMarker \/ ReadSweep \/ Adopt \/ CommitSweep \/ DeleteCollection \/ MergeCollection \/ Serve
\* Include idle time without introducing any new outcome.
Spec == Init /\ [][Next]_vars
\* Neither a local auxiliary CID nor a permanently denied replay is served.
INV_Private == ~served
\* Every retained parent still has the detached signature it links.
INV_LinkComplete == parent => signature
\* A block adopted before cleanup commits remains stored with its owner.
INV_Adopted == owner => parent
\* Deleted local signature bytes leave only the approved permanent denial.
INV_DenyResidue == deleted /\ local => denied
\* Real collection metadata, not a fake document, attributes merged signatures.
INV_CollectionAttribution == merged => attributed
\* Deletion never removes a collection while its document still exists.
INV_DeleteEmpty == deleted => ~doc
\* Every collection head names a stored block, including after deletion.
INV_LiveHeads == head => parent
\* Deleting a shared collection leaves its history and heads in place.
INV_SharedKeepsHistory == phase = "dropped" /\ ~local => head /\ parent /\ signature
====
