/-!
A client asks for aggregates over one table with no grouping columns.
Even an empty input has one count. Only a true HAVING can keep that row.
Filtering it must not erase column names or types, or turn zero into no group.

Rust: crates/database/pg-compat/src/bridge/dml.rs
`translate_query`
Rust: crates/database/pg-compat/src/bridge/aggregate.rs
`translate_aggregate`, `projection_aggregate`, `translate_having`
Rust: crates/database/pg-compat/src/bridge/mod.rs
`SqlStatement`
Rust: crates/database/pg-compat/src/handler/execute.rs
`execute_sql`
Rust: crates/database/pg-compat/src/handler/query_aggregate.rs
`handle_aggregate`, `encode_aggregate_response`, `HavingValues`, `aggregate_value`, `evaluate_having`
-/
namespace ImplicitHaving -- The result has a header and at most one row.

def reply (columns : List Nat) (count : Nat) (keep : Bool) : List Nat × List Nat := -- Finish one aggregate group.
  (columns, if keep then [count] else []) -- The predicate controls the data, never the header.

-- A rejected group still has exactly the projected columns, in the same order.
theorem header (cols : List Nat) (n : Nat) (keep : Bool) : -- Consider either outcome.
    (reply cols n keep).1 = cols := by -- The description is independent of row visibility.
  rfl -- The first component never changes.

-- A strict comparison must use the final count and exclude equality.
theorem above (cols : List Nat) (n k : Nat) : -- Compare the completed group with a threshold.
    (reply cols n (decide (n > k))).2 = [n] ↔ n > k := by -- There is no second group.
  by_cases h : n > k <;> simp [reply, h] -- Check the count on both sides of the cutoff.

-- Counting no input rows is different from filtering out the result.
theorem empty (cols : List Nat) : -- Use the same columns and count for both questions.
    (reply cols 0 (decide (0 = 0))).2 = [0] ∧ (reply cols 0 (decide (0 > 0))).2 = [] := by -- Equality alone passes.
  exact ⟨rfl, rfl⟩ -- Both tests reduce to their actual Boolean results.

end ImplicitHaving -- Filtering never changes the description.
