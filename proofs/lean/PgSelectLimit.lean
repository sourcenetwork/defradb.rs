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

-- Once a wrapper requests zero, even a positive inner limit cannot restore rows.
theorem outer_zero (rows : List α) (offset : Nat) (caps : List (Option Nat)) :
    translated rows offset (if emptyPage true caps then some 0 else none) = [] := by
  induction caps with
  | nil => simp [emptyPage, translated, nativePage] -- The empty selection has no rows.
  | cons cap rest ih => simpa [emptyPage] using ih -- The flag remains true.

end PgSelectLimit
