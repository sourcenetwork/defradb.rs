/-!
A reader asks for an aggregate over a live or cached view. A new source row
can arrive between refreshes. The planner must use the requested projection,
filter and refresh boundary, never an empty ordinary storage scan.

Rust owner: crates/engine/query/src/runner/query/select.rs
`execute_select_attempt`.

Rust owner: crates/engine/query/src/runner/query/aggregate.rs
`execute_top_level_aggregate_with_planner`.

Rust owner: crates/engine/query/src/planner/builder/mod.rs
`plan_with_index_info`.

Rust owner: crates/engine/query/src/planner/view_builder.rs
`build_view_plan`.

Rust owner: crates/engine/query/src/planner/cached_view_builder.rs
`build_cached_view_plan`.
-/
namespace ViewAggregateRows

-- A view has no ordinary stored documents. Read either its projected source
-- or its last refreshed rows, then apply the caller's predicate and measure.
def visible (cached : Bool) (source cache : List Nat) := -- Pick the ordinary reader.
  if cached then cache else source -- Do not read ahead of a refresh.

def stats (rows : List Nat) : Nat × Nat := -- Two reductions of the same rows.
  (rows.length, rows.sum) -- One count and one price per selected row.

-- Adding a source row cannot change any filtered total in a frozen cache.
theorem frozen (xs ys : List Nat) (p : Nat → Bool) : -- Any two generations.
    stats ((visible true ys xs).filter p) = stats (xs.filter p) := by -- Same predicate.
  rfl -- The source is not consulted.

-- Once refreshed, a cached view and a live view agree for every predicate.
theorem refreshed (xs : List Nat) (p : Nat → Bool) : -- Both read the same rows.
    stats ((visible true xs xs).filter p) = stats ((visible false xs []).filter p) := by -- Equal reductions.
  rfl -- The cache now contains this source generation.

-- Dropping the first price leaves only the larger one in the aggregate.
theorem narrowed : stats ([2, 5].filter (fun n => n > 3)) = (1, 5) := by -- Not (2, 7).
  rfl -- Count and sum both use the filtered input.

end ViewAggregateRows
