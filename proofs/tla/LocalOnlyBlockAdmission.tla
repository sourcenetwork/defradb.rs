---- MODULE LocalOnlyBlockAdmission ----
\* One locally written signature or encryption block is requested in open mode.
\* Its owner must be recorded and consulted before it can be kept off the wire.
\* Separately, a fetched CAR holds a shared root and a local-only block. The
\* root either links to that block or does not. Only a reachable local block
\* can refuse the root; an unrelated local block is omitted without ending
\* recovery of the shared root. Every CID has already been checked by ingest.
\* Rust: crates/database/db/src/write/autocommit/helpers.rs
\* register_block_doc_id_mappings; crates/surfaces/p2p-adapter/src/read_gate.rs
\* DbBlockClassifier::classify; crates/database/p2p/src/sync/coordinator/
\* receive_gate.rs SyncCoordinator::gate_fetched; event_handler/car.rs
\* SyncCoordinator::handle_car_fetch_response.
EXTENDS Naturals

\* "none" preserves every guard; each other value plants one named bug.
CONSTANT Bug

\* A block's collection and role, and the root's immutable link membership.
VARIABLES local, kind, reachable,
          served, serveChecked, rootRefused, rootStored, localStored, carChecked

\* The full state for idle steps.
vars == <<local, kind, reachable, served, serveChecked,
          rootRefused, rootStored, localStored, carChecked>>

\* Both collection kinds, both auxiliary roles and both root shapes are explored.
Init ==
  /\ local \in BOOLEAN \* A collection is local-only or shared.
  /\ kind \in {"signature", "encryption"} \* Neither block carries its collection.
  /\ reachable \in BOOLEAN \* The CAR's local block may be outside the root's DAG.
  /\ served = FALSE \* No requested auxiliary block has been sent.
  /\ serveChecked = FALSE \* Its serving decision is still pending.
  /\ rootRefused = FALSE \* No terminal skip has been recorded.
  /\ rootStored = FALSE \* The shared root has not been imported.
  /\ localStored = FALSE \* No local CAR block has been imported.
  /\ carChecked = FALSE \* The CAR's decision is still pending.

\* Builders report signature CIDs along with fields and encryption CIDs.
OwnerRecorded == kind # "signature" \/ Bug # "missing_signature_owner"
\* An opaque encryption block must consult its recorded ownership too.
OwnerConsulted == kind # "encryption" \/ Bug # "skip_encryption_index"
\* Only the combination lets the classifier identify a local auxiliary block.
ClassifiedLocal == local /\ OwnerRecorded /\ OwnerConsulted

\* Open serving leaves shared blocks alone, but never sends a known local block.
Serve ==
  /\ ~serveChecked \* Decide the auxiliary request once.
  /\ serveChecked' = TRUE \* The request has been judged.
  /\ served' = ~ClassifiedLocal \* Open mode otherwise preserves its prior behavior.
  /\ UNCHANGED <<local, kind, reachable, rootRefused, rootStored, localStored, carChecked>>

\* Root refusal follows links, not the presence of an unrelated CAR member.
RefuseRoot == reachable \/ Bug = "scan_unlinked"
\* A reachable local block refuses the root; otherwise omit the unrelated local
\* member and import the shared root. The storage RED forgets that omission.
Import ==
  /\ ~carChecked \* Decide this fetched CAR once.
  /\ carChecked' = TRUE \* Recovery now has an outcome for this response.
  /\ rootRefused' = RefuseRoot \* Only the root's own graph can settle it as refused.
  /\ rootStored' = ~RefuseRoot \* A shared graph remains eligible for recovery.
  /\ localStored' = (~RefuseRoot /\ Bug = "store_unlinked") \* Plant the omitted filter.
  /\ UNCHANGED <<local, kind, reachable, served, serveChecked>>

\* Serving and recovery may happen in either order.
Next == Serve \/ Import
\* Every ordering, including idle time.
Spec == Init /\ [][Next]_vars

\* Promise: neither auxiliary role leaks from a locally written local document.
INV_LocalAuxiliaryNeverServed == local => ~served
\* Promise: unrelated local bytes cannot terminally cancel a shared root.
INV_UnlinkedRootKept == carChecked /\ ~reachable => ~rootRefused /\ rootStored
\* Promise: filtering the unrelated member keeps local bytes out of storage.
INV_LocalNeverImported == ~localStored
====
