-- A reader can still score each document while the index is being rebuilt.
-- The rebuild moves the scoring rule to a separate list, never the search path.
-- Rust: crates/database/db/src/collection/mod.rs query_schema_of
-- Rust: crates/engine/query/src/planner/vector_routing.rs scoring_metric
namespace VectorReindexMetric

-- Each entry pairs a field with its metric, in index declaration order.
abbrev Entries := List (String × Nat)

-- Find the first index on this field, ignoring indexes on other fields.
def first (field : String) (entries : Entries) : Option Nat :=
  -- Keep just the metric of that entry, if one exists.
  (entries.find? (fun e => e.1 == field)).map Prod.snd

-- A reader can search the built indexes only after the rebuild finishes.
def routes (owed : Bool) (built : Entries) : Entries :=
  -- The empty list leaves no index to search.
  if owed then [] else built

-- Only the reader who cannot search needs the separate scoring rules.
def hidden (owed : Bool) (built : Entries) : Entries :=
  -- Copy the rules in the same order.
  if owed then built else []

-- A named metric wins. Otherwise try the live index, then its hidden rule.
def score (field : String) (named : Option Nat) (owed : Bool) (built : Entries) : Nat :=
  -- Zero stands for the default, cosine, when no rule matches this field.
  named.getD ((first field (routes owed built)).getD ((first field (hidden owed built)).getD 0))

-- No index can supply candidates while the rebuild is owed.
theorem no_route (built : Entries) : routes true built = [] := by
  -- This is the rebuilding branch of routes.
  rfl

-- The score always follows the same rule, even with several indexes per field.
theorem stable (field : String) (named : Option Nat) (owed : Bool) (built : Entries) :
    -- The reference reader always knows the field's first built metric.
    score field named owed built = named.getD ((first field built).getD 0) := by
  -- On each side of settlement one list is empty and the other is the original.
  cases owed <;> rfl

-- End of the model.
end VectorReindexMetric
