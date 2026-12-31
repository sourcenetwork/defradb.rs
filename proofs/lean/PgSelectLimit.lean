-- The SQL bridge must keep zero distinct from an absent row bound.
-- In crates/database/pg-compat/src/bridge/dml.rs, translate_query emits
-- an empty document selection for zero, preserving the projected fields.
namespace PgSelectLimit

-- A GraphQL window treats zero and omission as unbounded.
def nativePage (rows : List α) (offset : Nat) (cap : Option Nat) : List α :=
  match cap with
  | some (n + 1) => (rows.drop offset).take (n + 1) -- Positive caps trim the page.
  | _ => rows.drop offset -- Otherwise only the offset applies.

-- An empty ID selection removes all candidates without changing the offset.
def translated (rows : List α) (offset : Nat) (cap : Option Nat) : List α :=
  match cap with
  | some 0 => nativePage [] offset none -- No document is eligible.
  | _ => nativePage rows offset cap -- All other pages use ordinary translation.

-- Every translated page contains exactly the SQL rows, in order.
theorem page_eq (rows : List α) (offset : Nat) (cap : Option Nat) :
    translated rows offset cap = match cap with
      | none => rows.drop offset
      | some n => (rows.drop offset).take n := by
  cases cap with
  | none => rfl -- Neither language restricts the number of rows.
  | some n => cases n <;> simp [translated, nativePage] -- Empty or identical positive pages.

-- Each wrapper carries the empty-page flag down to the inner SELECT.
def emptyPage (outer : Bool) (caps : List (Option Nat)) : Bool :=
  match caps with
  | [] => outer -- No wrappers left.
  | cap :: rest => emptyPage (outer || cap == some 0) rest -- Remember every zero.

-- The flag records exactly the zeros already seen or still in the wrapper list.
private theorem detected (outer : Bool) (caps : List (Option Nat)) :
    emptyPage outer caps = true ↔ outer = true ∨ some 0 ∈ caps := by
  induction caps generalizing outer with
  | nil => simp [emptyPage] -- Only the incoming flag can require an empty page.
  | cons cap rest ih =>
    -- The next flag accounts for this cap; the induction accounts for the rest.
    have same : some 0 = cap ↔ cap = some 0 := eq_comm
    simp [emptyPage, ih, or_assoc, same]

-- The bridge starts with false. One zero anywhere among the wrappers overrides
-- the inner SELECT's own limit, even when it would otherwise return rows.
theorem outer_zero (rows : List α) (offset : Nat) (caps : List (Option Nat))
    (inner : Option Nat) (zero : some 0 ∈ caps) :
    translated rows offset (if emptyPage false caps then some 0 else inner) = [] := by
  have empty := (detected false caps).mpr (Or.inr zero)
  simp [empty, translated, nativePage]

end PgSelectLimit
