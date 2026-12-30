/-!
A native reader or writer inspects the index format stamp before opening.
It must never expose or rewrite a store with a damaged stamp. Valid current
and legacy widths keep their routes; an absent stamp must still be probed.

Rust: crates/engine/storage/src/backends/regolith/rewrite/mod.rs
`inspect`, `check_read_only`, `settle`
-/
namespace IndexStampWidth -- A native reader or writer inspects the index format stamp before opening.

inductive Route where -- An open chooses one route before exposing records.
  | probe | current | legacy | refuse -- Missing, plain, wrapped and unknown shapes.

def route : Option Nat → Route -- Read the stamp's presence and byte length only.
  | none => .probe -- No stamp leaves the record probe responsible.
  | some n => if n = 4 then .current else if n = 32 then .legacy else .refuse -- No other width identifies a layout.

-- Every unknown width is rejected before the caller can see any records.
theorem unknown (n : Nat) (plain : n ≠ 4) (old : n ≠ 32) : route (some n) = .refuse := by -- Cover every other natural length.
  simp [route, plain, old] -- Neither supported branch can be selected.

-- A missing stamp is not the same as a malformed one.
theorem absent : route none = .probe := rfl -- Keep the original fallback.

-- Both documented widths retain their routes.
theorem supported : route (some 4) = .current ∧ route (some 32) = .legacy := ⟨rfl, rfl⟩ -- Inspect the two present shapes.

end IndexStampWidth -- Reject unsupported widths before serving or rewriting records.
