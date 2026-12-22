---- MODULE LocalBlockLifecycle ----
\* A document owns a signed block. Removing the document may keep history.
\* Another document can adopt it before the final sweep commits. Regolith's
\* validated ownership read must preserve that adoption. A kept parent needs
\* its signature. A deleted local signature leaves only a permanent deny marker,
\* never its bytes or an authorization. Empty collection deletion clears heads.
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
          seenOwner, phase, denied, merged, attributed, served, deleted
\* Idle steps preserve every fact.
vars == <<scopeMatches, local, doc, owner, parent, signature, head, revision, seen,
          seenOwner, phase, denied, merged, attributed, served, deleted>>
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
\* A filtered truncate removes ownership but retains the collection history.
RemoveDoc ==
  /\ doc /\ phase = "idle" \* Remove one document once.
  /\ doc' = FALSE /\ owner' = FALSE \* No stale DocRef owner remains.
  /\ signature' = (Bug # "kept_signature") \* Kept parents retain signatures.
  /\ denied' = (denied \/ (local /\ Bug # "local_marker")) \* Establish denial before removing ownership.
  /\ revision' = revision + 1 \* The ownership set changed.
  /\ UNCHANGED <<scopeMatches, local, parent, head, seen, seenOwner, phase,
                  merged, attributed, served, deleted>>
\* The final sweep reads ownership inside its own transaction.
ReadSweep ==
  /\ ~doc /\ phase = "idle" \* Chunks completed before metadata cleanup.
  /\ seen' = revision /\ seenOwner' = owner \* Remember the validated range.
  /\ phase' = "read" \* A concurrent adopter may now win.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, parent, signature, head, revision,
                  denied, merged, attributed, served, deleted>>
\* A different document adopts the block between cleanup phases.
Adopt ==
  /\ ~doc /\ ~owner /\ ~deleted \* One adoption is enough to expose the race.
  /\ owner' = TRUE /\ revision' = revision + 1 \* Its owner row commits first.
  /\ UNCHANGED <<scopeMatches, local, doc, parent, signature, head, seen, seenOwner,
                  phase, denied, merged, attributed, served, deleted>>
\* An unchanged ownership scan permits deletion; a changed one aborts it.
CommitSweep ==
  /\ phase = "read" \* Commit only the transaction that read the range.
  /\ (seen = revision \/ Bug = "unsafe_sweep") \* Regolith validates adoption.
  /\ parent' = seenOwner /\ signature' = seenOwner \* Owned DAGs stay intact.
  /\ head' = seenOwner \* No head may name a removed block.
  /\ denied' = (denied /\ ~(~seenOwner /\ Bug = "signature_marker")) \* Keep local deny-only residue.
  /\ deleted' = ~seenOwner /\ phase' = "done" \* One durable outcome.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, revision, seen, seenOwner,
                  merged, attributed, served>>
\* Collection deletion refuses existing documents and clears the heads. Like
\* delete_unowned_dag, it keeps a block another document still owns, and like
\* deny_dag in clear_local_history it marks the local history denied.
DeleteCollection ==
  /\ phase = "idle" /\ (~doc \/ Bug = "nonempty_delete") \* Documents are checked in the same transaction.
  /\ parent' = owner /\ signature' = owner \* Only unowned history is removed.
  /\ head' = (Bug = "deleted_heads") \* Re-creation must inherit no dead head.
  /\ denied' = ((denied \/ local) /\ Bug # "signature_marker") \* Mark local history, never grant or blacklist shared CIDs.
  /\ deleted' = TRUE /\ phase' = "done" \* The definition is now gone.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, revision, seen, seenOwner,
                  merged, attributed, served>>
\* A real collection merge has an empty document ID but an owning version.
MergeCollection ==
  /\ ~merged \* Attribute the detached signature once.
  /\ merged' = TRUE /\ attributed' = (Bug # "collection_attribution" /\ (scopeMatches \/ Bug # "foreign_scope"))
  /\ UNCHANGED <<scopeMatches, local, doc, owner, parent, signature, head, revision,
                  seen, seenOwner, phase, denied, served, deleted>>
\* Known owners either resolve to a scope or cause a hard refusal.
OwnerClassified == owner /\ (scopeMatches \/ Bug # "unknown_owner_scope")
\* Replayed bytes cannot turn a permanent deny marker into permission.
Serve ==
  /\ ~served \* Observe the open-mode boundary once a leak is possible.
  /\ ((local /\ ~OwnerClassified /\ ~denied) \/ (denied /\ Bug = "ignore_marker")) \* Unknown owned scope never grants serving.
  /\ served' = TRUE \* This is precisely the forbidden observation.
  /\ UNCHANGED <<scopeMatches, local, doc, owner, parent, signature, head, revision,
                  seen, seenOwner, phase, denied, merged, attributed, deleted>>
\* Every ordering of removal, adoption, serving and collection deletion.
Next == RemoveDoc \/ ReadSweep \/ Adopt \/ CommitSweep \/ DeleteCollection \/ MergeCollection \/ Serve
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
====
