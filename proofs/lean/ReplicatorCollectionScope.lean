-- A receiver compares a replicator grant with the collection being merged.
-- Keep the known collection when a block carries a newer version ID.
-- This proves the exception's decision given the grant context, not whether a
-- transport supplies that context or whether a document merges.
-- Rust: crates/database/p2p/src/sync/coordinator/dag_context.rs
-- DagFetchContext::fill_missing_from_block supplies the scope.
-- crates/foundation/defra-core/src/merge.rs BlockMetadata::allows_explicit_replay_for
-- chooses the ordinary grant or the existing explicit authorization result.
namespace ReplicatorCollectionScope

-- Fill an unknown collection from the block, but keep an already known one.
def fillScope (known blockVersion : Option String) : Option String :=
  -- `or` picks the first present value.
  known.or blockVersion

-- Decide whether the explicit replicator exception applies to this collection.
def allowsException (registered : Bool) (scope : Option String)
    (target : String) (authorizationResult : Option Bool) : Bool :=
  match authorizationResult with
  -- An existing replay authorization keeps its own yes or no decision.
  | some allowed => allowed
  -- Otherwise the ordinary grant must be present and match the stable ID.
  | none => registered && decide (scope = some target)

-- A known collection survives any version change, even if there is no block ID.
theorem known_scope_survives_version (stable : String) (version : Option String) :
    fillScope (some stable) version = some stable := rfl

-- Recovery can still fill an unknown collection from the available block ID.
theorem unknown_scope_uses_block (version : Option String) :
    fillScope none version = version := rfl

-- Without replay authorization, the exception is exactly registration plus a matching scope.
theorem ordinary_grant_iff_match (registered : Bool) (scope : Option String) (target : String) :
    allowsException registered scope target none = true ↔
      registered = true ∧ scope = some target := by
  -- Expand the two Boolean checks into their corresponding facts.
  simp [allowsException]

-- No ordinary grant can allow the exception without a collection scope.
theorem absent_scope_denies (registered : Bool) (target : String) :
    allowsException registered none target none = false := by
  -- An absent value never equals a present collection ID.
  simp [allowsException]

-- An existing authorization result is neither widened nor narrowed by the ordinary grant.
theorem authorization_result_unchanged (registered allowed : Bool)
    (scope : Option String) (target : String) :
    allowsException registered scope target (some allowed) = allowed := rfl

end ReplicatorCollectionScope
