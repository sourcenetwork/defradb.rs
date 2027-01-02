/-!
A signature or encryption block does not carry its collection. Recording its
owner and looking that owner up lets serving keep a local document's bytes
private. A fetched CAR has a separate question: only the root's reachable
graph decides whether that root is refused. Unrelated local blocks are
filtered from storage, not turned into a reason to stop the shared root.

Rust: `register_block_doc_id_mappings` in
`crates/database/db/src/write/autocommit/helpers.rs`, `DbBlockClassifier::classify`
in `crates/surfaces/p2p-adapter/src/read_gate.rs`, `SyncCoordinator::gate_fetched`
in `crates/database/p2p/src/sync/coordinator/receive_gate.rs`, and
`SyncCoordinator::handle_car_fetch_response` in
`crates/database/p2p/src/sync/coordinator/event_handler/car.rs`.
-/
namespace LocalOnlyBlockAdmission

-- These auxiliary blocks need their recorded document attribution.
inductive Kind where
  -- A detached signature contains no collection version.
  | signature
  -- An encryption descriptor is not a document block either.
  | encryption
  deriving DecidableEq

-- Whether open serving identifies this auxiliary block as local-only.
def classifiedLocal (kind : Kind) (isLocal ownerRecorded consultEncryption : Bool) : Bool :=
  -- Signatures always consult the index; encryption descriptors must do so too.
  isLocal && ownerRecorded && match kind with
    | .signature => true
    | .encryption => consultEncryption

-- Promise: with ownership recorded and consulted, neither auxiliary role leaks.
theorem owned_local_is_classified (kind : Kind) :
    classifiedLocal kind true true true = true := by
  -- Exhaust the two roles; both branches identify the local owner.
  cases kind <;> rfl

-- Promise: the missing-signature-owner bug really loses the local classification.
theorem missing_signature_owner_is_unclassified :
    classifiedLocal .signature true false true = false := by
  -- Without attribution, its signature bytes cannot identify the collection.
  rfl

-- Promise: ignoring the encryption index loses its local classification too.
theorem ignored_encryption_owner_is_unclassified :
    classifiedLocal .encryption true true false = false := by
  -- Recording the owner alone is insufficient if the read path ignores it.
  rfl

-- A CID paired with whether its block belongs to a local-only collection.
abbrev Entry := Nat × Bool

-- Omit local members without changing any shared member or its order.
def shared (car : List Entry) : List Entry :=
  -- The same per-block predicate used before the accepted CAR is stored.
  car.filter fun entry => !entry.2

-- The root walk supplies local flags only for blocks the root reaches.
def refuses (reachable : List Bool) : Bool :=
  -- One reachable local block is enough to refuse the graph.
  reachable.any id

-- The first result decides the root; the second lists what may be imported.
def admit (reachable : List Bool) (car : List Entry) : Bool × List Entry :=
  -- Refused roots import nothing; shared roots retain only shared CAR members.
  (refuses reachable, if refuses reachable then [] else shared car)

-- Promise: a local CAR member outside the root's graph changes neither decision nor imports.
theorem unrelated_local_member_changes_nothing (reachable : List Bool)
    (car : List Entry) (cid : Nat) :
    admit reachable (car ++ [(cid, true)]) = admit reachable car := by
  -- Filtering drops that appended local member and preserves the shared prefix.
  simp [admit, shared, List.filter_append]

-- Promise: a retained block is never local-only.
theorem shared_has_no_local (car : List Entry) (entry : Entry)
    (present : entry ∈ shared car) : entry.2 = false := by
  -- Membership in the filtered list includes the successful non-local predicate.
  simpa [shared, List.mem_filter] using (List.mem_filter.mp present).2

-- Promise: a shared block already in an accepted CAR is retained.
theorem shared_member_is_retained (car : List Entry) (entry : Entry)
    (present : entry ∈ car) (notLocal : entry.2 = false) : entry ∈ shared car := by
  -- Its membership and non-local flag satisfy the filter unchanged.
  simp [shared, List.mem_filter, present, notLocal]

-- Promise: reaching a local block refuses the root regardless of unrelated members.
theorem reachable_local_refuses (rest : List Bool) : refuses (true :: rest) = true := by
  -- The root walk's first local flag is sufficient.
  rfl

end LocalOnlyBlockAdmission
