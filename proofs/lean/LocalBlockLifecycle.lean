/-! Cleanup retains a signed block whenever an owner or a kept parent needs it.
A permanent CID marker denies replay; it stores neither bytes nor a permission.
Collection attribution describes a signature but never grants document access.
Rust: crates/database/db/src/block/cleanup.rs delete_unowned_dag,
drop_dag_signature_owners, deny_dag; crates/database/db/src/block/attribution.rs;
crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify,
classify_indexed, indexed_meta_in, unknown_class. -/
namespace LocalBlockLifecycle
-- Existing owners and retained parents independently keep a signature alive.
def retain (owned parentKept : Bool) : Bool := owned || parentKept
-- The marker is only an additional denial in front of real authorization.
def serve (denied authorized : Bool) : Bool := !denied && authorized
-- A CID marker has no payload or identity-bearing value.
abbrev DenyMarker := Unit
-- A recorded collection signature never borrows a foreign owner's policy.
def scopeAllowed (sameCollection : Bool) : Bool := sameCollection
-- Cleanup records local provenance even when an older store has no marker.
def rememberLocal (isLocal denied : Bool) : Bool := isLocal || denied
-- Removing local ownership always leaves a denial, including in older stores.
theorem cleanup_remembers_local (denied : Bool) : rememberLocal true denied = true := by
  -- Local origin alone establishes the negative fact.
  simp [rememberLocal]
-- Shared cleanup neither invents a denial nor erases an existing one.
theorem shared_cleanup_preserves (denied : Bool) : rememberLocal false denied = denied := by
  -- A shared cleanup adds no new negative fact.
  simp [rememberLocal]
-- Foreign owner rows cannot select a serving policy.
theorem foreign_scope_denied : scopeAllowed false = false := by
  -- The origin check refuses a different collection.
  rfl
-- Valid ownership keeps the same authorization scope.
theorem matching_scope_kept : scopeAllowed true = true := by
  -- The origin check preserves a matching collection.
  rfl
-- An adopted signature is never deleted by cleanup.
theorem owner_retains (parentKept : Bool) : retain true parentKept = true := by
  -- The owner alone is sufficient.
  simp [retain]
-- A retained parent never loses its signature link.
theorem parent_retains (owned : Bool) : retain owned true = true := by
  -- The live reference alone is sufficient.
  simp [retain]
-- A permanent deny marker cannot grant any request.
theorem marker_denies (authorized : Bool) : serve true authorized = false := by
  -- Authorization cannot override the marker.
  simp [serve]
-- An unresolved owned scope is a refusal, never an authorization.
theorem unresolved_scope_denied (authorized : Bool) : serve true authorized = false := by
  -- A hard refusal is independent of any other authorization.
  simp [serve]
-- Missing document authorization cannot be rescued by collection attribution.
theorem attribution_grants_nothing (denied : Bool) : serve denied false = false := by
  -- Attribution is not an authorization input.
  simp [serve]
-- A marker carries neither bytes nor a grant; every marker value is identical.
theorem marker_has_no_payload (left right : DenyMarker) : left = right := by
  -- Unit has exactly one value.
  cases left
  cases right
  rfl
end LocalBlockLifecycle
