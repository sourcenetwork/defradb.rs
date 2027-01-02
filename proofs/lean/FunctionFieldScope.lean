/-!
A scoped function reader keeps its access decision and selected fields.
Denied or unreferenced reads publish nothing; admitted referenced reads forward
the exact backend answer without evaluating it again.
Rust: crates/engine/query/src/runner/scoped_fetcher.rs ScopedFetcher::computing
and compute_function_fields; runner/prepare.rs prepare_mutations_under.
-/
namespace FunctionFieldScope

-- Access and reference decisions travel independently through the wrapper.
structure Scope where
  allowed : Bool -- Scoping cannot widen the access decision.
  referenced : Bool -- The request selects the computation.

-- Selecting fields changes the reference set, not the guard.
def selecting (before : Scope) (reference : Bool) : Scope :=
  { allowed := before.allowed, referenced := reference } -- Preserve admission.

-- The selected reader has exactly its predecessor's access decision.
theorem guard_preserved (before : Scope) (reference : Bool) :
    (selecting before reference).allowed = before.allowed := by
  rfl -- The original guard is copied unchanged.

-- Only an admitted, referenced field may expose the supplied answer.
def publish (scope : Scope) (answer : Option Nat) : Option Nat :=
  if scope.allowed && scope.referenced then answer else none -- Never recompute.

-- A denied document exposes no computed value.
theorem denied (reference : Bool) (answer : Option Nat) :
    publish ⟨false, reference⟩ answer = none := by
  rfl -- Access is false regardless of the selected fields.

-- A field absent from the request exposes no computed value.
theorem unreferenced (allowed : Bool) (answer : Option Nat) :
    publish ⟨allowed, false⟩ answer = none := by
  cases allowed <;> rfl -- Neither access state supplies the missing reference.

-- The admitted referenced case forwards the exact optional answer.
theorem forwards (answer : Option Nat) : publish ⟨true, true⟩ answer = answer := by
  rfl -- No retry or replacement changes the result.

-- A CID's spelling is not its binary identity; the CID parser owns decoding.
structure CidSpelling where
  identity : Nat -- The decoded content identifier.
  uppercase : Bool -- Two accepted base32 presentations of that identifier.
  deriving DecidableEq

-- Storage and lookup use the one canonical presentation of the decoded CID.
def canonical (cid : CidSpelling) : CidSpelling :=
  ⟨cid.identity, false⟩ -- Encoding preserves identity and fixes the spelling.

-- Accepted case aliases name the same stored function transform.
theorem cid_aliases (identity : Nat) : canonical ⟨identity, true⟩ = canonical ⟨identity, false⟩ := by
  rfl -- The differing presentation is discarded after decoding.

-- Repeated normalization changes neither identity nor canonical spelling.
theorem canonical_idempotent (cid : CidSpelling) : canonical (canonical cid) = canonical cid := by
  rfl -- The fixed spelling remains fixed.

end FunctionFieldScope
