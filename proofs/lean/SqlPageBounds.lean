/-!
A SQL client pages through ordered rows with literals or bound parameters.
A null LIMIT removes only the cap and a null OFFSET removes only the skip.
A zero cap must never turn into an unbounded read, and invalid values must still fail.

Rust: crates/database/pg-compat/src/bridge/dml.rs
`translate_query`
Rust: crates/database/pg-compat/src/bridge/catalog/bind.rs
`window_value`, `row_window`
-/
namespace SqlPageBounds -- A SQL client pages through ordered rows with literals or bound parameters.

def page {α : Type} (rows : List α) (cap skip : Option Nat) : List α := -- A present count is always nonnegative.
  let rest := rows.drop (skip.getD 0) -- First skip the requested prefix, if any.
  match cap with -- A null limit has no upper bound.
  | none => rest -- Keep the entire remaining suffix.
  | some n => rest.take n -- A zero limit keeps no rows.

-- A missing limit must not erase an offset.
theorem suffix {α : Type} (xs : List α) (n : Nat) : page xs none (some n) = xs.drop n := rfl -- Only skip is active.

-- A missing offset must not erase a limit.
theorem prefixRows {α : Type} (xs : List α) (n : Nat) : page xs (some n) none = xs.take n := by -- Retain the requested prefix.
  simp [page] -- Dropping zero rows preserves the input.

-- Two null bounds return all the ordered rows.
theorem allRows {α : Type} (xs : List α) : page xs none none = xs := by -- Start at the first row and take every row.
  simp [page] -- There is no prefix to remove.

-- A zero limit is different from no limit for every nonempty suffix.
theorem zeroRows {α : Type} (xs : List α) (skip : Option Nat) : page xs (some 0) skip = [] := by -- Keep the empty prefix.
  simp [page] -- No rows survive a zero cap.

end SqlPageBounds -- Treat each null bound as absent without dropping zero or the opposite bound.
