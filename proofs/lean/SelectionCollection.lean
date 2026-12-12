/-!
Each effective parent owns its own fragment cache. A repeated spread cannot
construct the body twice, but a different child or alias must still collect it.
Semantic field deduplication keeps the first occurrence, before checking width.
Rust: query_parse/selection_collection.rs SelectionCollector::collect and
parse_selection_set; query_parse/parser.rs push_unique.
-/
namespace SelectionCollection
-- A scope and a body together identify one expansion.
def remember (scope body : Nat) (seen : List (Nat × Nat)) : List (Nat × Nat) :=
  -- Hits do no work, while misses remember one expansion.
  if (scope, body) ∈ seen then seen else (scope, body) :: seen
-- A body can be remembered at most once under the same effective parent.
theorem same_parent_idempotent (scope body : Nat) (seen : List (Nat × Nat)) :
    remember scope body (remember scope body seen) = remember scope body seen := by
  -- A miss becomes a hit, and a hit stays a hit.
  by_cases present : (scope, body) ∈ seen <;> simp [remember, present]
-- Expanding a body under one parent does not mark it seen under another.
theorem other_parent_stays_fresh (first second body : Nat)
    (different : second ≠ first) : (second, body) ∉ remember first body [] := by
  -- The pair keys differ in their scope component.
  simp [remember, different]
-- Fields are deduplicated by semantic equality without changing first order.
def addField (fields : List Nat) (field : Nat) : List Nat :=
  -- A semantic duplicate does not create another mapping slot.
  if field ∈ fields then fields else fields ++ [field]
-- A repeated parsed field leaves both width and mapping order unchanged.
theorem duplicate_field_unchanged (fields : List Nat) (field : Nat)
    (present : field ∈ fields) : addField fields field = fields := by
  -- Use the duplicate branch rather than counting another source occurrence.
  simp [addField, present]
-- Zero disables width; positive limits count the already collected fields.
def widthAllowed (limit : Nat) (fields : List Nat) : Prop :=
  limit = 0 ∨ fields.length ≤ limit
-- Unlimited collection cannot fail width, whatever the collected fields.
theorem zero_unlimited (fields : List Nat) : widthAllowed 0 fields := by
  -- Zero satisfies the unlimited alternative directly.
  exact Or.inl rfl
-- A semantic duplicate cannot turn a passing positive width into a refusal.
theorem duplicate_preserves_width (limit field : Nat) (fields : List Nat)
    (present : field ∈ fields) :
    widthAllowed limit (addField fields field) ↔ widthAllowed limit fields := by
  -- The collected list, not just its length, stays identical.
  rw [duplicate_field_unchanged fields field present]
-- A left-to-right walk returns its first error before looking at later ones.
def firstError (earlier later : Option Nat) : Option Nat := earlier.or later
-- A later fragment's error cannot replace an earlier field's error.
theorem earlier_error_wins (error : Nat) (later : Option Nat) :
    firstError (some error) later = some error := by
  -- The first successful error lookup already determines the answer.
  rfl
end SelectionCollection
